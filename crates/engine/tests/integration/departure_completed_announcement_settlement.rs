//! F4 — CR 117.5 + CR 704.3 + CR 603.3b: a concession that empties a live
//! cast/activation target declaration completes the announcement, and the
//! completion owes the same priority boundary an ordinary announcement
//! performs: state-based actions, then the triggered abilities, before the
//! caster receives priority.
//!
//! Mu Yanling, Celestial Wind's "[−3]: Return up to two target creatures to
//! their owners' hands" is the witness: P1 owns the only creature, so P1's
//! concession (CR 104.3a + CR 800.4a) empties the declaration; CR 115.6 lets
//! the ability complete with zero targets, and CR 704.5i must then put the
//! 0-loyalty planeswalker into its owner's graveyard before P0 gets priority.
//! Head state is recorded, not asserted: the departure settlement
//! (`settle_owed_boundary_after_departure`) already exists at this head, so
//! t1/t1b/t1c/t2/t3/t3b are GREEN guards here. The announcement-seat rows
//! appended at the end of this file carry their own observed head state.
//!
//! Every board is three players (P0 active, P1, P2) in P0's precombat main
//! unless a row says otherwise. Observers are non-creature permanents, so they
//! are never legal targets of a "target creature" declaration.
//!
//! Oracle text below is verbatim from `data/card-data.json`.
//!
//! R17b companion guard for construction-time target assignment:
//! `cargo test -p phase-engine --test integration_4 -- luxior_ignited_zero_target_attach`.

use engine::ai_support::legal_actions_full;
use engine::database::card_db::CardDatabase;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, CastingPermission, Effect, EffectKind, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, CopyChoiceMode, CopyTargetSlot, GameState,
    PendingCast, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
    StackEntry, StackEntryKind, TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const P4: PlayerId = PlayerId(4);

const VICTIM: &str = "Grizzly Bears";

fn three_player_game() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..4 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Filler {}-{index}", player.0),
                false,
            );
        }
    }
    scenario
}

/// The same harness as [`three_player_game`], with a fourth seat so that two
/// opponents survive a departure.
fn four_player_game() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, P3] {
        for index in 0..4 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Filler {}-{index}", player.0),
                false,
            );
        }
    }
    scenario
}

fn set_mu_loyalty(runner: &mut GameRunner, mu: ObjectId, loyalty: u32) {
    // Stage a pre-existing Mu at the required loyalty without changing the printed face.
    let mu = runner.state_mut().objects.get_mut(&mu).unwrap();
    mu.set_loyalty(Some(loyalty));
    mu.counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, loyalty);
}

fn activate_mu_minus_three(runner: &mut GameRunner, mu: ObjectId) {
    let ability_index = runner.state().objects[&mu]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -3 })))
        .expect("Mu Yanling's parsed −3 loyalty ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: mu,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mu Yanling's −3");
}

/// Positive reach guard: the live prompt offers exactly the leaver's creature
/// and nothing else, so the concession empties the declaration.
fn assert_sole_legal_target(runner: &GameRunner, expected: ObjectId, expected_player: PlayerId) {
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, expected_player);
    let legal = &target_slots[selection.current_slot].legal_targets;
    assert_eq!(legal.len(), 1, "REACH: exactly one legal target: {legal:?}");
    assert_eq!(legal[0], TargetRef::Object(expected));
}

fn assert_priority(runner: &GameRunner, player: PlayerId) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::Priority { player: holder } if *holder == player
        ),
        "expected Priority for {player:?}, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority until the stack finishes resolving (CR 117.4). The bound turns
/// a softlock into a test failure instead of a hang.
fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty() {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("PassPriority accepted while resolving");
    }
    panic!(
        "the stack did not empty: stack {:?}, wait {:?}",
        runner.state().stack,
        runner.state().waiting_for
    );
}

fn cast_spell(runner: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        })
        .expect("announce the spell");
}

fn assert_stack_entry_has_no_targets(runner: &GameRunner, source: ObjectId) {
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == source)
        .unwrap_or_else(|| panic!("no stack entry sourced by {source:?}"));
    assert!(
        entry
            .ability()
            .expect("the announced spell/ability carries its resolved ability")
            .targets
            .is_empty(),
        "the completed declaration announced no targets"
    );
}

fn triggered_count(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

/// A Land with no Basic supertype, controlled by `player`: a legal target of
/// "target nonbasic land you don't control".
fn nonbasic_land(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_creature(player, name, 0, 0).as_land().id()
}

fn current_announcer(waiting_for: &WaitingFor) -> PlayerId {
    match waiting_for {
        WaitingFor::TargetSelection { player, .. } => *player,
        other => panic!("expected TargetSelection, got {other:?}"),
    }
}

/// T1 (discriminator): the sole target's owner concedes while Mu Yanling's −3
/// is announcing. The completion must settle the priority boundary: Mu Yanling
/// dies to CR 704.5i with its ability on the stack and zero targets, and P0
/// holds priority.
#[test]
fn t1_a_conceding_sole_target_completion_settles_the_priority_boundary() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 3);

    activate_mu_minus_three(&mut runner, mu);
    assert_sole_legal_target(&runner, victim, P0);
    assert_eq!(
        runner.state().objects[&mu].loyalty(Reader::Outside),
        Some(3),
        "REACH: the −3 cost is paid at completion, not at announcement"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the −3's prompt is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P2.0 as usize].is_eliminated);
    assert!(
        runner.state().game_end.is_none(),
        "three seats leave two players in the game"
    );
    assert_ne!(
        runner.state().objects[&victim].zone,
        Zone::Battlefield,
        "CR 800.4a: the target left the game with its owner"
    );
    assert_eq!(
        runner.state().objects[&mu].zone,
        Zone::Graveyard,
        "CR 704.5i: a 0-loyalty planeswalker leaves before any player has priority"
    );
    assert_priority(&runner, P0);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "stack = {stack:?}");
    assert_eq!(stack[0].source_id, mu);
    assert_stack_entry_has_no_targets(&runner, mu);
}

/// T1b (ordinary reference): the same activation completed by declining the
/// optional declaration with no concession. The unmodified tree already runs
/// this boundary, so it pins the reference reading for T1/T1c.
#[test]
fn t1b_the_ordinary_no_target_completion_is_the_reference() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 3);

    activate_mu_minus_three(&mut runner, mu);
    assert_sole_legal_target(&runner, victim, P0);
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("decline the up-to-two declaration");

    assert_eq!(
        runner.state().objects[&mu].zone,
        Zone::Graveyard,
        "CR 704.5i: the ordinary completion also owes the state-based actions"
    );
    assert_priority(&runner, P0);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "stack = {stack:?}");
    assert_eq!(stack[0].source_id, mu);
    assert_stack_entry_has_no_targets(&runner, mu);
}

/// T1c (discriminator): Ajani Unrelenting watches the activation. The
/// completion's own `AbilityActivated` event is the unclaimed suffix, so the
/// boundary must place exactly one Cadet trigger above Mu Yanling's ability.
#[test]
fn t1c_the_completions_activation_event_reaches_the_trigger_collector_once() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let ajani = scenario.add_real_card(P0, "Ajani Unrelenting", Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 3);
    assert!(
        !runner.state().objects[&ajani]
            .trigger_definitions
            .is_empty(),
        "REACH: Ajani's loyalty-activation trigger parsed from its Oracle text"
    );

    activate_mu_minus_three(&mut runner, mu);
    assert_sole_legal_target(&runner, victim, P0);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the −3's prompt is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_eq!(
        runner.state().objects[&mu].zone,
        Zone::Graveyard,
        "CR 704.5i"
    );
    assert_priority(&runner, P0);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "stack = {stack:?}");
    assert_eq!(stack[0].source_id, mu);
    assert_stack_entry_has_no_targets(&runner, mu);
    assert_eq!(
        stack[1].source_id, ajani,
        "CR 603.3b: the trigger is placed above the ability that caused it"
    );
    assert_eq!(
        triggered_count(&runner, ajani),
        1,
        "CR 603.2c: the completion's activation event triggers Ajani exactly once"
    );
}

/// T2: a spell's own completion (Lost in the Spirit World, mana value 3) is
/// observed by Pyrostatic Pillar. The Pillar trigger is above the spell, which
/// sits on the stack with zero targets.
#[test]
fn t2_a_spells_completion_settles_its_cast_observer() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Lost in the Spirit World", Zone::Hand, db);
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&pillar]
            .trigger_definitions
            .is_empty(),
        "REACH: the Pillar's cast trigger parsed from its Oracle text"
    );

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_sole_legal_target(&runner, victim, P0);
    assert_eq!(
        runner.state().objects[&pillar].zone,
        Zone::Battlefield,
        "REACH: Pyrostatic Pillar is a battlefield enchantment, not a legal creature target"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the spell's prompt is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_priority(&runner, P0);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "spell plus one Pillar trigger: {stack:?}");
    assert_stack_entry_has_no_targets(&runner, spell);
    assert_eq!(
        triggered_count(&runner, pillar),
        1,
        "CR 603.2c: the completed cast triggers the Pillar exactly once"
    );
    assert_eq!(
        stack.last().map(|entry| entry.source_id),
        Some(pillar),
        "the cast trigger is placed above the spell"
    );
}

/// T3 (parity): a non-active caster keeps the priority its own cast earned
/// when the boundary places nothing. The ordinary no-concession answer is
/// T3b's reference.
#[test]
fn t3_a_non_active_casters_completion_keeps_its_priority() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");
    assert_priority(&runner, P2);

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_sole_legal_target(&runner, victim, P2);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while P2 announces");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert_eq!(runner.state().active_player, P0);
    assert_priority(&runner, P2);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "stack = {stack:?}");
    assert_stack_entry_has_no_targets(&runner, spell);
}

/// T3b (ordinary reference for T3): the same non-active cast answered by P2
/// without any concession ends with the same wait.
#[test]
fn t3b_the_ordinary_no_target_answer_keeps_the_non_active_casters_priority() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_sole_legal_target(&runner, victim, P2);
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("decline the up-to-two declaration");

    assert_priority(&runner, P2);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "stack = {stack:?}");
    assert_stack_entry_has_no_targets(&runner, spell);
}

/// T4 (CR 601.2c discriminator): Doom Blade requires "target nonblack creature"
/// and P1 owns the only creatures on the battlefield. P1's concession empties that
/// required declaration, so the rebuilt walk cannot exist at all —
/// `build_target_slots_for_announcement` returns `Err`, not a non-empty optional
/// set. The engine-fallback reversal must return the cast: no stack entry, no
/// dead-object prompt, and P0 holds priority. The Pillar is a non-creature
/// observer, so it also proves the reversed announcement triggers nothing
/// (CR 734.1).
///
/// Two legal targets are needed to reach the prompt at all: with exactly one,
/// CR 601.2c auto-selects it and commits the spell without asking. Both remain
/// P1's, so the departure still removes every legal target of the required
/// declaration.
#[test]
fn t4_a_required_targets_departure_cancels_the_announcement() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let swamp_a = scenario.add_basic_land(P0, ManaColor::Black);
    let swamp_b = scenario.add_basic_land(P0, ManaColor::Black);
    let spell = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let victim_a = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let victim_b = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&pillar]
            .trigger_definitions
            .is_empty(),
        "REACH: the Pillar's cast trigger parsed from its Oracle text"
    );
    let mana_before = runner.state().players[P0.0 as usize].mana_pool.total();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Doom Blade's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let slot = &target_slots[selection.current_slot];
    assert!(
        !slot.optional,
        "REACH: Doom Blade's declaration requires a target, so losing it cannot \
         rebuild as an optional empty set"
    );
    let legal = &slot.legal_targets;
    assert_eq!(legal.len(), 2, "REACH: a genuine choice: {legal:?}");
    assert!(legal.contains(&TargetRef::Object(victim_a)));
    assert!(legal.contains(&TargetRef::Object(victim_b)));

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while Doom Blade announces its target");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_ne!(
        runner.state().objects[&victim_a].zone,
        Zone::Battlefield,
        "CR 800.4a: the targets left the game with their owner"
    );
    assert_ne!(
        runner.state().objects[&victim_b].zone,
        Zone::Battlefield,
        "CR 800.4a: the targets left the game with their owner"
    );
    assert_priority(&runner, P0);
    assert!(
        runner.state().stack.is_empty(),
        "CR 734.1: the reversed announcement leaves no stack entry: {:?}",
        runner.state().stack
    );
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Hand,
        "CR 734.1: the card is back in its owner's hand"
    );
    assert!(
        runner.state().pending_cast.is_none(),
        "the announcement is retired"
    );
    assert!(
        runner.state().cancelled_casts.contains(&spell),
        "the engine-fallback reversal is the authority that ran"
    );
    assert!(!runner.state().objects[&swamp_a].tapped);
    assert!(!runner.state().objects[&swamp_b].tapped);
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        mana_before,
        "CR 734.1: no mana was consumed by the reversed announcement"
    );
    assert_eq!(
        triggered_count(&runner, pillar),
        0,
        "CR 734.1: an undone announcement triggers nothing"
    );
}

/// T5 (U2 discriminator, CR 800.4g): P0 elects P1 as the announcing opponent of
/// Volcanic Offering's "of an opponent's choice" land group, and P1 concedes
/// while announcing that slot. The cast must survive with the only remaining
/// opponent (P2) re-elected as its announcer; the generic dead-actor repoint
/// would otherwise replace the prompt with unrelated priority and drop the cast.
#[test]
fn t5_a_departed_announcer_is_re_elected_to_the_surviving_opponent() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    // Volcanic Offering is {4}{R}.
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    // Slot 0 must name a target that survives P1's departure, so P2 owns it.
    // The second land is the live legal target of the opponent-chosen slot
    // after P1's objects leave the game.
    let p2_land_a = nonbasic_land(&mut scenario, P2, "P2 Land A");
    let p2_land_b = nonbasic_land(&mut scenario, P2, "P2 Land B");
    // Legal targets for the two "target creature you don't control" slots, so
    // the spell is offerable and the walk stays coherent after P1 leaves.
    for name in ["P2 Creature A", "P2 Creature B"] {
        let _ = scenario.add_creature(P2, name, 2, 2).id();
    }
    let spell = scenario.add_real_card(P0, "Volcanic Offering", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);

    // CR 601.2c + CR 115.1 (and the card's rulings): the controller chooses
    // each opponent-choice group's announcer as the spell is cast.
    for group in ["land", "creature"] {
        let WaitingFor::ChooseAnnouncingOpponent {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "REACH: expected the {group} announcing-opponent election, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0, "the controller elects ({group})");
        assert!(
            candidates.contains(&P1) && candidates.contains(&P2),
            "REACH: both opponents are choosable ({group}): {candidates:?}"
        );
        runner
            .act(GameAction::ChooseAnnouncingOpponent { opponent: P1 })
            .expect("P0 elects P1 as the announcing opponent");
    }

    assert_eq!(
        current_announcer(&runner.state().waiting_for),
        P0,
        "REACH: slot 0 is the controller's to announce"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p2_land_a)),
        })
        .expect("P0 announces P2's first land");

    assert_eq!(
        current_announcer(&runner.state().waiting_for),
        P1,
        "REACH: slot 1 is the elected opponent's to announce"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while announcing slot 1");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P2.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());

    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "CR 800.4g: the cast must survive with a re-elected announcer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        *player, P2,
        "CR 800.4g: the only remaining opponent announces the departed opponent's slot"
    );
    assert_eq!(
        target_slots[selection.current_slot].chooser,
        Some(P2),
        "the re-election is recorded on the rebuilt slot"
    );
    assert_eq!(
        pending_cast.ability.controller, P0,
        "the pending cast is intact and still P0's"
    );
    assert_eq!(
        selection.current_slot, 1,
        "the decided slot 0 survives P1's departure"
    );
    let legal = &target_slots[selection.current_slot].legal_targets;
    assert!(
        legal.contains(&TargetRef::Object(p2_land_b)),
        "P2's second land is the live legal target: {legal:?}"
    );
}

/// T5b (CR 800.4g): two opponents survive when the elected announcer leaves,
/// so neither is silently handed the declaration. O2 below checks the
/// controller's election and continuation with a still-legal first answer.
#[test]
fn t5b_two_surviving_opponents_are_not_silently_narrowed_to_one_announcer() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = four_player_game();
    // Volcanic Offering is {4}{R}.
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    // Slot 0 must name a target that survives P1's departure, so P2 owns it.
    let p2_land_a = nonbasic_land(&mut scenario, P2, "P2 Land A");
    let _p2_land_b = nonbasic_land(&mut scenario, P2, "P2 Land B");
    // Legal targets for the "target creature you don't control" slots, so the
    // spell is offerable and the walk stays coherent after P1 leaves.
    for name in ["P2 Creature A", "P2 Creature B"] {
        let _ = scenario.add_creature(P2, name, 2, 2).id();
    }
    let spell = scenario.add_real_card(P0, "Volcanic Offering", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);

    for group in ["land", "creature"] {
        let WaitingFor::ChooseAnnouncingOpponent {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "REACH: expected the {group} announcing-opponent election, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0, "the controller elects ({group})");
        assert!(
            candidates.contains(&P1) && candidates.contains(&P2) && candidates.contains(&P3),
            "REACH: three opponents are choosable ({group}): {candidates:?}"
        );
        runner
            .act(GameAction::ChooseAnnouncingOpponent { opponent: P1 })
            .expect("P0 elects P1 as the announcing opponent");
    }

    assert_eq!(
        current_announcer(&runner.state().waiting_for),
        P0,
        "REACH: slot 0 is the controller's to announce"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p2_land_a)),
        })
        .expect("P0 announces P2's first land");

    assert_eq!(
        current_announcer(&runner.state().waiting_for),
        P1,
        "REACH: slot 1 is the elected opponent's to announce"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while announcing slot 1");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P2.0 as usize].is_eliminated);
    assert!(!runner.state().players[P3.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());

    // This row only guards against silent handoff to either survivor.
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. }
                | WaitingFor::TriggerTargetSelection { player, .. }
                if *player == P2 || *player == P3
        ),
        "CR 800.4g: two surviving opponents must not be narrowed silently; \
         got {:?}",
        runner.state().waiting_for
    );
}

struct OfferingAnnouncement<const EXTRA_LANDS: usize = 2> {
    runner: GameRunner,
    spell: ObjectId,
    mountains: [ObjectId; 5],
    first_land: ObjectId,
    lands: [ObjectId; EXTRA_LANDS],
    bears: [ObjectId; 2],
}

impl OfferingAnnouncement {
    fn five_player(announcers: [PlayerId; 2]) -> Self {
        Self::with_first_land_announced(&[P1, P2, P3, P4], P2, [P3, P4], announcers)
    }

    fn with_first_land_announced(
        opponents: &[PlayerId],
        first_land_owner: PlayerId,
        target_owners: [PlayerId; 2],
        [land_announcer, creature_announcer]: [PlayerId; 2],
    ) -> Self {
        let mut cast = Self::at_first_target(
            opponents,
            first_land_owner,
            target_owners,
            [land_announcer, creature_announcer],
        );
        cast.choose(0, P0, cast.first_land);
        cast.assert_target_prefix(land_announcer, cast.lands[0], &[cast.first_land]);
        cast
    }

    fn at_first_target(
        opponents: &[PlayerId],
        first_land_owner: PlayerId,
        target_owners: [PlayerId; 2],
        [land_announcer, creature_announcer]: [PlayerId; 2],
    ) -> Self {
        let scenario = Self::scenario(u8::try_from(opponents.len() + 1).unwrap());
        let mut cast =
            Self::at_initial_election(scenario, first_land_owner, target_owners, target_owners);
        cast.elect(opponents, 1, CoreType::Land, land_announcer);
        cast.elect(opponents, 2, CoreType::Creature, creature_announcer);
        cast
    }

    fn scenario(player_count: u8) -> GameScenario {
        let mut scenario = GameScenario::new_n_player(player_count, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario
    }
}

impl<const EXTRA_LANDS: usize> OfferingAnnouncement<EXTRA_LANDS> {
    fn at_initial_election(
        mut scenario: GameScenario,
        first_land_owner: PlayerId,
        land_owners: [PlayerId; EXTRA_LANDS],
        bear_owners: [PlayerId; 2],
    ) -> Self {
        let db = shared_card_db().expect("printed Volcanic Offering test card database");
        let mountains =
            std::array::from_fn(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
        let first_land =
            scenario.add_real_card(first_land_owner, "Evolving Wilds", Zone::Battlefield, db);
        let lands = land_owners
            .map(|owner| scenario.add_real_card(owner, "Evolving Wilds", Zone::Battlefield, db));
        let bears =
            bear_owners.map(|owner| scenario.add_real_card(owner, VICTIM, Zone::Battlefield, db));
        let spell = scenario.add_real_card(P0, "Volcanic Offering", Zone::Hand, db);
        let mut runner = scenario.build();
        assert_priority(&runner, P0);
        cast_spell(&mut runner, spell, CastPaymentMode::Auto);

        Self {
            runner,
            spell,
            mountains,
            first_land,
            lands,
            bears,
        }
    }

    fn elect(&mut self, expected: &[PlayerId], index: usize, kind: CoreType, opponent: PlayerId) {
        self.assert_election(expected, index, kind);
        let result = self
            .runner
            .act(GameAction::ChooseAnnouncingOpponent { opponent })
            .expect("P0 elects the announcing opponent");
        self.assert_no_announcement_events(&result.events);
    }

    fn assert_election(&self, expected: &[PlayerId], index: usize, kind: CoreType) {
        let WaitingFor::ChooseAnnouncingOpponent {
            player,
            candidates,
            choice_index,
            choice_count,
            target_type,
            pending_cast,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected the {kind:?} announcing-opponent election, got {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(pending_cast.ability.controller, P0);
        assert_eq!(pending_cast.object_id, self.spell);
        assert_eq!((*choice_index, *choice_count), (index, 2));
        assert_eq!(*target_type, Some(kind));
        assert_eq!(candidates.as_slice(), expected);
        self.assert_incomplete_spell();
        self.assert_unpaid();
    }

    fn assert_no_recovery_prefix(&self) {
        assert!(matches!(
            &self.runner.state().waiting_for,
            WaitingFor::ChooseAnnouncingOpponent {
                resume_target_prefix: None,
                ..
            }
        ));
    }

    fn assert_target_prompt(
        &self,
        slot: usize,
        actor: PlayerId,
        legal: ObjectId,
    ) -> (&[TargetSelectionSlot], &TargetSelectionProgress) {
        let waiting_for = &self.runner.state().waiting_for;
        assert_eq!(
            current_announcer(waiting_for),
            actor,
            "announcer for slot {slot}"
        );
        let WaitingFor::TargetSelection {
            pending_cast,
            target_slots,
            selection,
            ..
        } = waiting_for
        else {
            unreachable!("current_announcer already checked the prompt");
        };
        assert_eq!(pending_cast.ability.controller, P0);
        assert_eq!(pending_cast.object_id, self.spell);
        assert_eq!(target_slots.len(), 4);
        assert_eq!(selection.current_slot, slot);
        assert_eq!(selection.selected_slots.len(), slot);
        assert!(
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(legal)),
            "expected {legal:?} to be legal for slot {slot}, got {selection:?}"
        );
        self.assert_incomplete_spell();
        self.assert_unpaid();
        (target_slots, selection)
    }

    fn assert_target_prefix(
        &self,
        actor: PlayerId,
        legal: ObjectId,
        prefix: &[ObjectId],
    ) -> &[TargetSelectionSlot] {
        let (slots, selection) = self.assert_target_prompt(prefix.len(), actor, legal);
        assert_eq!(
            selection.selected_slots,
            prefix
                .iter()
                .map(|&id| Some(TargetRef::Object(id)))
                .collect::<Vec<_>>()
        );
        slots
    }

    fn choose(&mut self, slot: usize, actor: PlayerId, target: ObjectId) {
        self.assert_target_prompt(slot, actor, target);
        answer_target_slot(&mut self.runner, Some(TargetRef::Object(target)));
    }

    fn concede(&mut self, player_id: PlayerId) -> Vec<GameEvent> {
        let result = self
            .runner
            .act(GameAction::Concede { player_id })
            .expect("concede during the Offering announcement");
        assert!(self.runner.state().players[player_id.0 as usize].is_eliminated);
        assert!(self.runner.state().game_end.is_none());
        result.events
    }

    fn assert_incomplete_spell(&self) {
        let state = self.runner.state();
        assert_eq!(state.stack.len(), 1, "the unpaid Offering placeholder");
        let entry = &state.stack[0];
        assert_eq!(entry.id, self.spell);
        assert_eq!(entry.source_id, self.spell);
        assert_eq!(entry.controller, P0);
        assert!(matches!(
            entry.kind,
            StackEntryKind::Spell {
                ability: None,
                actual_mana_spent: 0,
                ..
            }
        ));
    }

    fn assert_no_announcement_events(&self, events: &[GameEvent]) {
        assert!(!events.iter().any(|event| match event {
            GameEvent::BecomesTarget { source_id, .. } => *source_id == self.spell,
            GameEvent::SpellCast { object_id, .. } => *object_id == self.spell,
            _ => false,
        }));
    }

    fn assert_unpaid(&self) {
        assert!(
            self.mountains
                .iter()
                .all(|id| !self.runner.state().objects[id].tapped),
            "the cast must not tap Mountains before all targets are declared"
        );
    }

    fn finish(
        &mut self,
        start: usize,
        [land_announcer, creature_announcer]: [PlayerId; 2],
        picks: [ObjectId; 4],
    ) {
        let mut commits = 0;
        for (slot, (actor, target)) in [P0, land_announcer, P0, creature_announcer]
            .into_iter()
            .zip(picks)
            .enumerate()
            .skip(start)
        {
            self.assert_target_prompt(slot, actor, target);
            let result = self
                .runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .expect("answer Offering's live target declaration");
            commits += result.events.iter().filter(|event| matches!(
                event, GameEvent::SpellCast { object_id, controller: P0, cast_mana_spent: Some(5), .. }
                    if *object_id == self.spell
            )).count();
        }
        assert_eq!(commits, 1, "Offering commits once and P0 pays five mana");

        let stack = &self.runner.state().stack;
        assert_eq!(stack.len(), 1, "exactly one completed Offering");
        let entry = &stack[0];
        assert_eq!(entry.source_id, self.spell);
        assert_eq!(entry.controller, P0);
        assert!(matches!(
            entry.kind,
            StackEntryKind::Spell {
                actual_mana_spent: 5,
                ..
            }
        ));
        let ability = entry.ability().expect("the finalized Offering ability");
        assert_eq!(
            declared_targets_in_chain(ability),
            picks.map(TargetRef::Object)
        );
        assert!(self
            .mountains
            .iter()
            .all(|id| self.runner.state().objects[id].tapped));
        assert_priority(&self.runner, P0);

        resolve_stack(&mut self.runner);
        for id in picks.into_iter().chain([self.spell]) {
            let object = &self.runner.state().objects[&id];
            assert_eq!(object.zone, Zone::Graveyard);
            assert!(self.runner.state().players[object.owner.0 as usize]
                .graveyard
                .contains(&id));
        }
        assert!(self.runner.state().stack.is_empty());
        assert_priority(&self.runner, P0);
    }
}

/// O1: losing the accepted land and both announcers still leaves a feasible cast.
#[test]
fn r28_departed_announcer_and_first_land_restart_offering() {
    let mut cast =
        OfferingAnnouncement::with_first_land_announced(&[P1, P2, P3], P1, [P2, P3], [P1, P1]);
    let [land_p2, land_p3] = cast.lands;
    let [bear_p2, bear_p3] = cast.bears;
    cast.concede(P1);
    assert!(!cast.runner.state().battlefield.contains(&cast.first_land));

    cast.elect(&[P2, P3], 1, CoreType::Land, P3);
    cast.elect(&[P2, P3], 2, CoreType::Creature, P2);
    cast.finish(0, [P3, P2], [land_p2, land_p3, bear_p3, bear_p2]);
}

/// O2: CR 800.4g replaces the chooser, not the first answer. Saving between
/// elections must retain that exact answer and resume with P3 owing slot 1.
#[test]
fn r29_offering_keeps_the_first_answer_across_restored_elections() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    let first_land = cast.first_land;
    let [land_p3, _] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.concede(P1);
    assert!(cast.runner.state().battlefield.contains(&first_land));

    cast.elect(&[P2, P3, P4], 1, CoreType::Land, P3);
    cast.assert_election(&[P2, P3, P4], 2, CoreType::Creature);
    cast.runner = save_and_restore(&cast.runner);
    cast.elect(&[P2, P3, P4], 2, CoreType::Creature, P4);
    cast.assert_target_prefix(P3, land_p3, &[first_land]);
    cast.finish(1, [P3, P4], [first_land, land_p3, bear_p3, bear_p4]);
}

#[test]
fn r29_offering_reopens_the_first_answer_if_its_owner_leaves_after_elections() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    let [land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.concede(P1);
    cast.elect(&[P2, P3, P4], 1, CoreType::Land, P3);
    cast.elect(&[P2, P3, P4], 2, CoreType::Creature, P4);
    cast.assert_target_prefix(P3, land_p3, &[cast.first_land]);

    cast.concede(P2);
    assert!(!cast.runner.state().battlefield.contains(&cast.first_land));
    let (slots, _) = cast.assert_target_prompt(0, P0, land_p4);
    assert_eq!(slots[1].chooser, Some(P3));
    assert_eq!(slots[3].chooser, Some(P4));
    cast.finish(0, [P3, P4], [land_p4, land_p3, bear_p3, bear_p4]);
}

/// A departed candidate is removed from the open ballot, not accepted and re-asked.
#[test]
fn r29_offering_rejects_a_departed_published_land_candidate() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    let [land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.concede(P1);
    cast.assert_election(&[P2, P3, P4], 1, CoreType::Land);
    cast.concede(P2);
    assert!(!cast.runner.state().battlefield.contains(&cast.first_land));

    cast.assert_election(&[P3, P4], 1, CoreType::Land);
    assert!(cast
        .runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: P2 })
        .is_err());
    cast.elect(&[P3, P4], 1, CoreType::Land, P3);
    cast.elect(&[P3, P4], 2, CoreType::Creature, P4);
    cast.assert_target_prefix(P0, land_p4, &[]);
    cast.finish(0, [P3, P4], [land_p4, land_p3, bear_p3, bear_p4]);
}

/// CR 115.3: the two creature occurrences may use the same surviving Bear.
#[test]
fn r29_offering_keeps_the_legal_prefix_before_a_late_target_loss() {
    let mut cast = OfferingAnnouncement::five_player([P3, P1]);
    let first_land = cast.first_land;
    let [land_p3, _] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.choose(1, P3, land_p3);
    cast.choose(2, P0, bear_p4);
    cast.assert_target_prefix(P1, bear_p3, &[first_land, land_p3, bear_p4]);
    cast.concede(P1);
    cast.assert_election(&[P2, P3, P4], 2, CoreType::Creature);
    cast.concede(P4);
    assert!(!cast.runner.state().battlefield.contains(&bear_p4));

    cast.elect(&[P2, P3], 2, CoreType::Creature, P3);
    let slots = cast.assert_target_prefix(P0, bear_p3, &[first_land, land_p3]);
    assert_eq!(slots[1].chooser, Some(P3));
    cast.finish(2, [P3, P3], [first_land, land_p3, bear_p3, bear_p3]);
}

#[test]
fn r29_offering_replaces_an_announcer_who_leaves_between_votes() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    let first_land = cast.first_land;
    let [_, land_p4] = cast.lands;
    let [_, bear_p4] = cast.bears;
    cast.concede(P1);
    cast.elect(&[P2, P3, P4], 1, CoreType::Land, P3);
    cast.assert_election(&[P2, P3, P4], 2, CoreType::Creature);
    cast.concede(P3);

    cast.elect(&[P2, P4], 2, CoreType::Creature, P4);
    cast.elect(&[P2, P4], 1, CoreType::Land, P2);
    cast.assert_target_prefix(P2, land_p4, &[first_land]);
    cast.finish(1, [P2, P4], [first_land, land_p4, bear_p4, bear_p4]);
}

/// CR 800.4g: an election reopened before any targets were announced must
/// still replace a chooser who subsequently leaves between votes.
#[test]
fn r29_offering_replaces_a_departed_replacement_with_no_answers_parked() {
    let mut cast = OfferingAnnouncement::at_first_target(&[P1, P2, P3, P4], P2, [P3, P4], [P1, P1]);
    let first_land = cast.first_land;
    let [_, land_p4] = cast.lands;
    let [_, bear_p4] = cast.bears;
    let slots = cast.assert_target_prefix(P0, first_land, &[]);
    assert_eq!(slots[1].chooser, Some(P1));
    assert_eq!(slots[3].chooser, Some(P1));

    cast.concede(P1);
    cast.elect(&[P2, P3, P4], 1, CoreType::Land, P3);
    cast.assert_election(&[P2, P3, P4], 2, CoreType::Creature);
    cast.concede(P3);
    cast.elect(&[P2, P4], 2, CoreType::Creature, P4);

    // The repair must precede even slot 0's prompt, though P0 is still alive.
    cast.elect(&[P2, P4], 1, CoreType::Land, P2);
    let slots = cast.assert_target_prefix(P0, first_land, &[]);
    assert_eq!(slots[1].chooser, Some(P2));
    assert_eq!(slots[3].chooser, Some(P4));
    cast.finish(0, [P2, P4], [first_land, land_p4, bear_p4, bear_p4]);
}

/// CR 800.4a: the controller's departure retires the open announcement.
#[test]
fn r29_offering_retires_the_parked_announcement_when_the_caster_leaves() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    cast.concede(P1);
    cast.assert_election(&[P2, P3, P4], 1, CoreType::Land);
    assert!(cast.runner.act(GameAction::CancelCast).is_err());
    cast.assert_election(&[P2, P3, P4], 1, CoreType::Land);
    let before = serde_json::to_value(cast.runner.state()).unwrap();
    assert_eq!(
        before["spell_cast_reversal"]["object_id"],
        serde_json::json!(cast.spell)
    );

    let events = cast.concede(P0);
    assert!(!events.iter().any(|event| match event {
        GameEvent::BecomesTarget { source_id, .. } => *source_id == cast.spell,
        GameEvent::SpellCast { object_id, .. } => *object_id == cast.spell,
        GameEvent::ManaAdded { player_id, .. } => *player_id == P0,
        _ => false,
    }));
    let state = cast.runner.state();
    assert!(state
        .stack
        .iter()
        .all(|entry| entry.source_id != cast.spell));
    assert!(state
        .objects
        .get(&cast.spell)
        .is_none_or(|obj| obj.zone == Zone::Exile));
    assert!(state.waiting_for.pending_cast_ref().is_none());
    assert!(state.pending_cast.is_none());
    assert!(serde_json::to_value(state)
        .unwrap()
        .get("spell_cast_reversal")
        .is_none());
    assert_priority(&cast.runner, P2);
    cast.runner
        .act(GameAction::PassPriority)
        .expect("a surviving player can pass priority");
    assert_priority(&cast.runner, P3);
}

/// CR 800.4g: a departing opponent does not need a replacement for a choice
/// they have already made that remains legal.
#[test]
fn r32_offering_keeps_departed_announcers_completed_land_choice() {
    let opponents = &[P1, P2, P3, P4];
    let mut cast = OfferingAnnouncement::<1>::at_initial_election(
        OfferingAnnouncement::scenario(5),
        P3,
        [P4],
        [P1, P4],
    );
    let first_land = cast.first_land;
    let [land_p4] = cast.lands;
    let [bear_p1, bear_p4] = cast.bears;
    cast.elect(opponents, 1, CoreType::Land, P1);
    cast.elect(opponents, 2, CoreType::Creature, P2);
    cast.choose(0, P0, first_land);
    cast.choose(1, P1, land_p4);
    cast.choose(2, P0, bear_p1);
    cast.assert_target_prefix(P2, bear_p4, &[first_land, land_p4, bear_p1]);

    let events = cast.concede(P1);
    let slots = cast.assert_target_prefix(P0, bear_p4, &[first_land, land_p4]);
    assert_eq!(slots[3].chooser, Some(P2));
    cast.assert_no_announcement_events(&events);
    let battlefield = &cast.runner.state().battlefield;
    assert!(!battlefield.contains(&bear_p1));
    for survivor in [first_land, land_p4, bear_p4] {
        assert!(battlefield.contains(&survivor));
    }

    cast.finish(2, [P1, P2], [first_land, land_p4, bear_p4, bear_p4]);
}

/// CR 601.2c + CR 800.4g: keep the first land while replacing the opponent
/// whose answered land has become illegal and needs a new choice.
#[test]
fn r32_offering_parks_first_land_when_departure_also_loses_second_land() {
    let opponents = &[P1, P2, P3, P4];
    let mut cast = OfferingAnnouncement::at_initial_election(
        OfferingAnnouncement::scenario(5),
        P3,
        [P1, P4],
        [P1, P4],
    );
    let first_land = cast.first_land;
    let [land_p1, land_p4] = cast.lands;
    let [bear_p1, bear_p4] = cast.bears;
    cast.elect(opponents, 1, CoreType::Land, P1);
    cast.elect(opponents, 2, CoreType::Creature, P2);
    cast.choose(0, P0, first_land);
    cast.choose(1, P1, land_p1);
    cast.choose(2, P0, bear_p1);
    cast.assert_target_prefix(P2, bear_p4, &[first_land, land_p1, bear_p1]);

    let events = cast.concede(P1);
    let survivors = &[P2, P3, P4];
    cast.assert_election(survivors, 1, CoreType::Land);
    cast.assert_no_announcement_events(&events);
    let battlefield = &cast.runner.state().battlefield;
    assert!(!battlefield.contains(&land_p1));
    assert!(!battlefield.contains(&bear_p1));
    for survivor in [first_land, land_p4, bear_p4] {
        assert!(battlefield.contains(&survivor));
    }

    cast.elect(survivors, 1, CoreType::Land, P3);
    let slots = cast.assert_target_prefix(P3, land_p4, &[first_land]);
    assert_eq!(slots[3].chooser, Some(P2));
    cast.finish(1, [P3, P2], [first_land, land_p4, bear_p4, bear_p4]);
}

fn r30_five_seat_offering(last_land_owner: PlayerId) -> (OfferingAnnouncement, [ObjectId; 2]) {
    let db = shared_card_db().expect("printed Volcanic Offering test card database");
    let mut scenario = OfferingAnnouncement::scenario(5);
    let basic = scenario.add_real_card(P3, "Mountain", Zone::Battlefield, db);
    let own_wilds = scenario.add_real_card(P0, "Evolving Wilds", Zone::Battlefield, db);
    let cast =
        OfferingAnnouncement::at_initial_election(scenario, P2, [P2, last_land_owner], [P3, P4]);
    (cast, [basic, own_wilds])
}

fn r30_park_first_land<const EXTRA_LANDS: usize>(
    cast: &mut OfferingAnnouncement<EXTRA_LANDS>,
    opponents: &[PlayerId],
) {
    cast.elect(opponents, 1, CoreType::Land, P1);
    cast.elect(opponents, 2, CoreType::Creature, P1);
    cast.choose(0, P0, cast.first_land);
    cast.assert_target_prefix(P1, cast.lands[0], &[cast.first_land]);
    let events = cast.concede(P1);
    cast.assert_election(&opponents[1..], 1, CoreType::Land);
    cast.assert_no_announcement_events(&events);
}

fn r30_assert_owned_reversal(cast: &OfferingAnnouncement) {
    let state = serde_json::to_value(cast.runner.state()).unwrap();
    assert_eq!(
        state["spell_cast_reversal"]["object_id"],
        serde_json::json!(cast.spell)
    );
}

fn r30_assert_reversed(cast: &OfferingAnnouncement, events: &[GameEvent]) {
    let state = cast.runner.state();
    assert_priority(&cast.runner, P0);
    assert_eq!(state.objects[&cast.spell].zone, Zone::Hand);
    assert!(state.players[P0.0 as usize].hand.contains(&cast.spell));
    assert!(state.stack.is_empty());
    assert!(state.waiting_for.pending_cast_ref().is_none());
    assert!(state.pending_cast.is_none());
    assert!(serde_json::to_value(state)
        .unwrap()
        .get("spell_cast_reversal")
        .is_none());
    assert!(state.cancelled_casts.contains(&cast.spell));
    cast.assert_no_announcement_events(events);
    cast.assert_unpaid();
}

#[test]
fn r30_offering_reverses_when_a_replacement_ballot_loses_every_legal_land() {
    let (mut cast, hostile_lands) = r30_five_seat_offering(P2);
    r30_park_first_land(&mut cast, &[P1, P2, P3, P4]);
    r30_assert_owned_reversal(&cast);

    let events = cast.concede(P2);
    r30_assert_reversed(&cast, &events);
    let state = cast.runner.state();
    assert!(state.players[P1.0 as usize].is_eliminated);
    for id in [cast.first_land, cast.lands[0], cast.lands[1]] {
        assert!(!state.battlefield.contains(&id));
    }
    for id in cast.bears.into_iter().chain(hostile_lands) {
        assert!(state.battlefield.contains(&id));
    }
    cast.runner
        .act(GameAction::PassPriority)
        .expect("the caster can pass after reversal");
    assert_priority(&cast.runner, P3);
}

#[test]
fn r30_offering_refreshes_a_replacement_ballot_when_one_legal_land_survives() {
    let (mut cast, _) = r30_five_seat_offering(P4);
    let [lost_land, surviving_land] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    r30_park_first_land(&mut cast, &[P1, P2, P3, P4]);

    let events = cast.concede(P2);
    cast.assert_election(&[P3, P4], 1, CoreType::Land);
    cast.assert_no_announcement_events(&events);
    let battlefield = &cast.runner.state().battlefield;
    assert!(!battlefield.contains(&cast.first_land));
    assert!(!battlefield.contains(&lost_land));
    for id in [surviving_land, bear_p3, bear_p4] {
        assert!(battlefield.contains(&id));
    }
    assert!(cast
        .runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: P2 })
        .is_err());
    cast.elect(&[P3, P4], 1, CoreType::Land, P3);
    cast.elect(&[P3, P4], 2, CoreType::Creature, P4);
    cast.assert_target_prefix(P0, surviving_land, &[]);
    cast.finish(
        0,
        [P3, P4],
        [surviving_land, surviving_land, bear_p3, bear_p4],
    );
}

#[test]
fn r30_offering_reverses_when_the_initial_ballot_loses_every_legal_land() {
    let (mut cast, hostile_lands) = r30_five_seat_offering(P2);
    cast.assert_election(&[P1, P2, P3, P4], 1, CoreType::Land);
    cast.assert_no_recovery_prefix();
    r30_assert_owned_reversal(&cast);

    let events = cast.concede(P2);
    r30_assert_reversed(&cast, &events);
    let battlefield = &cast.runner.state().battlefield;
    for id in [cast.first_land, cast.lands[0], cast.lands[1]] {
        assert!(!battlefield.contains(&id));
    }
    for id in cast.bears.into_iter().chain(hostile_lands) {
        assert!(battlefield.contains(&id));
    }
}

#[test]
fn r30_offering_refreshes_the_initial_creature_ballot_and_reasks_for_land() {
    let (mut cast, _) = r30_five_seat_offering(P4);
    let [_, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.elect(&[P1, P2, P3, P4], 1, CoreType::Land, P1);
    cast.assert_election(&[P1, P2, P3, P4], 2, CoreType::Creature);
    cast.assert_no_recovery_prefix();

    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    cast.elect(&[P2, P3, P4], 2, CoreType::Creature, P4);
    cast.elect(&[P2, P3, P4], 1, CoreType::Land, P3);
    let slots = cast.assert_target_prefix(P0, cast.first_land, &[]);
    assert_eq!(slots[1].chooser, Some(P3));
    assert_eq!(slots[3].chooser, Some(P4));
    cast.finish(0, [P3, P4], [cast.first_land, land_p4, bear_p3, bear_p4]);
}

#[test]
fn r30_offering_resumes_the_parked_prefix_with_the_sole_opponent() {
    let mut cast = OfferingAnnouncement::at_initial_election(
        OfferingAnnouncement::scenario(4),
        P3,
        [P3],
        [P2, P3],
    );
    let [second_land] = cast.lands;
    let [_, bear] = cast.bears;
    r30_park_first_land(&mut cast, &[P1, P2, P3]);

    let events = cast.concede(P2);
    cast.assert_no_announcement_events(&events);
    let (slots, selection) = cast.assert_target_prompt(1, P3, second_land);
    assert_eq!(
        selection.selected_slots,
        [Some(TargetRef::Object(cast.first_land))]
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(cast.first_land)));
    assert_eq!(slots[3].chooser, Some(P3));
    cast.finish(1, [P3, P3], [cast.first_land, second_land, bear, bear]);
}

#[test]
fn r30_offering_repairs_the_initial_land_nomination_with_the_sole_opponent() {
    let mut cast = OfferingAnnouncement::at_initial_election(
        OfferingAnnouncement::scenario(3),
        P2,
        [P2],
        [P2, P2],
    );
    let [second_land] = cast.lands;
    let [bear, _] = cast.bears;
    cast.elect(&[P1, P2], 1, CoreType::Land, P1);
    cast.assert_election(&[P1, P2], 2, CoreType::Creature);
    cast.assert_no_recovery_prefix();

    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    let slots = cast.assert_target_prefix(P0, cast.first_land, &[]);
    assert_eq!(slots[1].chooser, Some(P2));
    assert_eq!(slots[3].chooser, Some(P2));
    cast.finish(0, [P2, P2], [cast.first_land, second_land, bear, bear]);
}

/// O3: a live creature announcer is not reopened by the land election.
#[test]
fn r28_offering_replaces_only_the_departed_land_announcer() {
    let mut cast =
        OfferingAnnouncement::with_first_land_announced(&[P1, P2, P3], P1, [P2, P3], [P1, P3]);
    let [land_p2, land_p3] = cast.lands;
    let [bear_p2, bear_p3] = cast.bears;
    cast.concede(P1);
    assert!(!cast.runner.state().battlefield.contains(&cast.first_land));

    cast.elect(&[P2, P3], 1, CoreType::Land, P2);
    cast.finish(0, [P2, P3], [land_p3, land_p2, bear_p2, bear_p3]);
}

/// O4: while the controller re-answers slot zero, a later announcer leaves.
#[test]
fn r28_offering_target_owner_then_chooser_depart_while_restarting() {
    let mut cast = OfferingAnnouncement::five_player([P1, P1]);
    let [land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.concede(P2);
    assert!(!cast.runner.state().battlefield.contains(&cast.first_land));
    let (slots, _) = cast.assert_target_prompt(0, P0, land_p4);
    assert_eq!(slots[1].chooser, Some(P1));

    cast.concede(P1);
    cast.elect(&[P3, P4], 1, CoreType::Land, P3);
    cast.elect(&[P3, P4], 2, CoreType::Creature, P4);
    cast.finish(0, [P3, P4], [land_p4, land_p3, bear_p3, bear_p4]);
}

/// T6 (hostile/precedence): Bloodbraid Elf cascades into A Good Day to Pie
/// during the cascade resolution. Bloodbraid Elf's mana value is 4, so only
/// the cascade cast (mana value 2) triggers Pyrostatic Pillar. The announcement
/// tail and a resolution tail coincide here; the override must still place
/// exactly one trigger.
#[test]
fn t6_a_cascade_casts_completion_settles_the_observer_exactly_once() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let elf = scenario.add_real_card(P0, "Bloodbraid Elf", Zone::Hand, db);
    let pie = scenario.add_real_card(P0, "A Good Day to Pie", Zone::Library, db);
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&pillar]
            .trigger_definitions
            .is_empty(),
        "REACH: the Pillar's cast trigger parsed from its Oracle text"
    );
    let mut events = Vec::new();
    engine::game::zones::move_to_library_position(runner.state_mut(), pie, true, &mut events);

    cast_spell(&mut runner, elf, CastPaymentMode::Auto);
    for _ in 0..16 {
        if matches!(&runner.state().waiting_for, WaitingFor::CastOffer { .. }) {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the cascade offer");
            }
            other => panic!("unexpected prompt before the cascade offer: {other:?}"),
        }
    }
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Cascade { .. },
                ..
            }
        ),
        "REACH: the cascade offers its hit: {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the cascade hit without paying its mana cost");
    assert_sole_legal_target(&runner, victim, P0);
    assert!(
        runner.state().resolving_stack_entry.is_some(),
        "REACH: the cascade resolution is still live while the hit is announced"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the cascade cast announces its target");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_priority(&runner, P0);
    let stack = &runner.state().stack;
    assert_eq!(
        triggered_count(&runner, pillar),
        1,
        "CR 603.2c: only the mana-value-2 cascade hit triggers the Pillar: {stack:?}"
    );
    assert!(
        !stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { ability, .. }
                if matches!(&ability.effect, Effect::Cascade)
        )),
        "the cascade trigger settled: {stack:?}"
    );
    assert_stack_entry_has_no_targets(&runner, pie);
    assert!(
        runner.state().resolving_stack_entry.is_none(),
        "the cascaded cast's announcement completed"
    );
}

/// Negative (ii): a completion that surfaces an interactive payment prompt
/// keeps that prompt as the wait and owes no boundary yet.
#[test]
fn a_completion_that_surfaces_a_payment_prompt_keeps_its_own_later_pass() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Lost in the Spirit World", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Manual);
    assert_sole_legal_target(&runner, victim, P0);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the spell's prompt is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the manual completion surfaces its payment prompt: {:?}",
        runner.state().waiting_for
    );
    // CR 601.2a: the announcement already put the proposed spell on the stack
    // (`announce_spell_on_stack`); `finalize_cast` has not run yet because the
    // manual payment prompt is still open. The entry is therefore the
    // ability-less proposal, and nothing else has been placed.
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        1,
        "only the proposed spell is on the stack: {stack:?}"
    );
    assert_eq!(stack[0].id, spell);
    assert_eq!(stack[0].source_id, spell);
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { ability: None, .. }),
        "the stack still holds the proposal, not the finalized spell: {:?}",
        stack[0].kind
    );
    assert!(
        !stack
            .iter()
            .any(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })),
        "no observer's boundary has been placed: {stack:?}"
    );
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ManaPayment { player, .. } if *player == P0
        ),
        "the payment prompt is still P0's: {:?}",
        runner.state().waiting_for
    );
}

/// Negative (iii) + (iv): a two-player concession at the prompt ends the game
/// (CR 104.1) and reports each departure event once.
#[test]
fn a_two_player_concession_ends_the_game_and_reports_each_event_once() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 3);

    activate_mu_minus_three(&mut runner, mu);
    assert_sole_legal_target(&runner, victim, P0);
    let result = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the −3's prompt is open");

    assert!(
        runner.state().game_end.is_some(),
        "CR 104.1: the game ended"
    );
    assert!(
        matches!(
            &result.waiting_for,
            WaitingFor::GameOver {
                winner: Some(winner)
            } if *winner == P0
        ),
        "P0 is the last player in the game: {:?}",
        result.waiting_for
    );
    let lost = result
        .events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P1),
        )
        .count();
    let eliminated = result
        .events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::PlayerEliminated { player_id } if *player_id == P1),
        )
        .count();
    assert_eq!(lost, 1, "one PlayerLost for the conceding seat");
    assert_eq!(eliminated, 1, "one PlayerEliminated for the conceding seat");
}

/// Negative (v): a non-announcing concession leaves an unrelated live spell's
/// priority untouched. Producer A must not fire off the announcement route.
#[test]
fn a_non_announcing_concession_leaves_priority_untouched() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    scenario.add_basic_land(P0, ManaColor::Black);
    let spell = scenario.add_real_card(P0, "Dark Ritual", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_priority(&runner, P0);
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell),
        "REACH: P0's spell is on the stack"
    );
    let passes = runner.state().priority_passes.clone();

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while P0 holds priority over the spell");

    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_priority(&runner, P0);
    assert_eq!(
        runner.state().priority_passes,
        passes,
        "the off-route concession must not touch priority passes"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell),
        "the live spell remains on the stack"
    );
}

/// F4 board: P0 holds Shatterskull Smashing and three red lands to pay
/// {X}{R}{R} at X = 1; P1 and P2 each control one creature, so the printed "up
/// to two target creatures and/or planeswalkers" has two legal targets after
/// P3 leaves. P3 owns nothing relevant to the announcement.
fn shatterskull_board(db: &'static CardDatabase) -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    let mut scenario = four_player_game();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let spell = scenario.add_real_card(P0, "Shatterskull Smashing", Zone::Hand, db);
    let p1_creature = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let p2_creature = scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db);
    (scenario, spell, p1_creature, p2_creature)
}

/// Announce the cast and `x` through the real cast pipeline. CR 107.3a: X is
/// announced as part of casting, before the pool-bounded target count resolves.
fn cast_shatterskull_with_x(runner: &mut GameRunner, spell: ObjectId, x: u32) {
    cast_spell(runner, spell, CastPaymentMode::Auto);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "REACH: X is announced as part of casting, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X");
}

/// The live prompt's slot count and the legal targets for its current slot.
fn live_target_slots(runner: &GameRunner) -> (usize, Vec<TargetRef>) {
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a live target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    (
        target_slots.len(),
        target_slots[selection.current_slot].legal_targets.clone(),
    )
}

/// R1 (F4 discriminator, CR 601.2d): Shatterskull Smashing at X = 1 divides a
/// single damage, so the announcement offers one target slot and the departure
/// rebuild must keep it at one. With the rebuild uncapped the printed "up to
/// two" shape returns and the prompt offers one slot more than the pool can
/// feed.
#[test]
fn f4_a_concession_keeps_the_x1_divided_cast_to_one_target_slot() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (scenario, spell, p1_creature, p2_creature) = shatterskull_board(db);
    let mut runner = scenario.build();

    cast_shatterskull_with_x(&mut runner, spell, 1);

    // REACH: the announcement itself offers exactly one slot, and both survivor
    // creatures are legal in it, so a one-slot rebuild is the cap and not a
    // shortage of targets.
    let (slot_count, legal) = live_target_slots(&runner);
    assert_eq!(slot_count, 1, "REACH: X=1 offers one slot at announcement");
    assert!(
        legal.contains(&TargetRef::Object(p1_creature))
            && legal.contains(&TargetRef::Object(p2_creature)),
        "REACH: both survivor creatures are legal: {legal:?}"
    );

    runner
        .act(GameAction::Concede { player_id: P3 })
        .expect("P3 concedes while the divided cast announces");

    assert!(runner.state().players[P3.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P2.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());

    // CR 601.2d + CR 800.4a: the rebuild re-resolves the same pool over the
    // surviving board, so the slot count stays at one.
    let (slot_count, legal) = live_target_slots(&runner);
    assert_eq!(
        slot_count, 1,
        "CR 601.2d: one damage can be divided among at most one target"
    );
    assert!(
        legal.contains(&TargetRef::Object(p1_creature))
            && legal.contains(&TargetRef::Object(p2_creature)),
        "the surviving board keeps both creatures legal: {legal:?}"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p1_creature)),
        })
        .expect("announce the single target");
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "no second target slot is offered: {:?}",
        runner.state().waiting_for
    );
    if let WaitingFor::DistributeAmong { .. } = &runner.state().waiting_for {
        runner
            .act(GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Object(p1_creature), 1)],
            })
            .expect("the single target receives the whole pool");
    }
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == spell)
        .expect("the completed cast is on the stack");
    assert_eq!(
        entry
            .ability()
            .expect("the stack entry carries its resolved ability")
            .targets,
        vec![TargetRef::Object(p1_creature)],
        "the cast announced exactly one target"
    );
}

/// R2 (F4 discriminator, CR 601.2d): after P3's concession the capped rebuild
/// publishes one slot, so the first target answer completes the walk and the
/// engine never asks for a second target. With the rebuild uncapped the walk
/// keeps a second slot and this completion assertion fails.
#[test]
fn f4_the_capped_rebuild_rejects_a_second_target() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (scenario, spell, p1_creature, _p2_creature) = shatterskull_board(db);
    let mut runner = scenario.build();

    cast_shatterskull_with_x(&mut runner, spell, 1);
    runner
        .act(GameAction::Concede { player_id: P3 })
        .expect("P3 concedes while the divided cast announces");

    let (slot_count, _) = live_target_slots(&runner);
    assert_eq!(slot_count, 1, "CR 601.2d: one slot after the concession");

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p1_creature)),
        })
        .expect("answer the one offered slot");
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the walk completed instead of offering a second target: {:?}",
        runner.state().waiting_for
    );
    if let WaitingFor::DistributeAmong { .. } = &runner.state().waiting_for {
        runner
            .act(GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Object(p1_creature), 1)],
            })
            .expect("the single target receives the whole pool");
    }
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell),
        "reach: the completed cast is on the stack: {:?}",
        runner.state().stack
    );
}

/// R-F4 (F4 discriminator, CR 601.2c + CR 800.4a): Mu Yanling's −3 announces
/// two creatures. P0 answers slot 0 with their own Bear, which survives P1's
/// departure; the contraction leaves exactly the slot that Bear fills. The
/// announced prefix must complete the activation — no second prompt — and the
/// ability must carry that Bear as its sole target.
#[test]
fn f4_an_announced_target_survives_a_departure_that_contracts_the_slot_list() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let own_bear = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let leaver_bear = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 4);

    activate_mu_minus_three(&mut runner, mu);
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Mu Yanling's −3 prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 2, "REACH: up to two offers two slots");
    assert_eq!(selection.current_slot, 0);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(own_bear)));
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(leaver_bear)));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(own_bear)),
        })
        .expect("P0 announces their own Bear at slot 0");
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected slot 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 2);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(
        selection.selected_slots,
        vec![Some(TargetRef::Object(own_bear))]
    );
    assert_eq!(
        target_slots[1].legal_targets.len(),
        2,
        "REACH: the second slot still offers both candidates"
    );
    assert!(
        target_slots[1]
            .legal_targets
            .contains(&TargetRef::Object(leaver_bear)),
        "REACH: the leaver's Bear is the intended second target: {:?}",
        target_slots[1].legal_targets
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while slot 1 is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_ne!(
        runner.state().objects[&leaver_bear].zone,
        Zone::Battlefield,
        "CR 800.4a: the other candidate left the game with its owner"
    );
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "the announced prefix fills the contracted walk; no second prompt: {:?}",
        runner.state().waiting_for
    );
    assert_priority(&runner, P0);
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == mu)
        .expect("the completed activation is on the stack");
    assert_eq!(
        entry
            .ability()
            .expect("the stack entry carries its resolved ability")
            .targets,
        vec![TargetRef::Object(own_bear)],
        "CR 601.2c: the announced Bear is the ability's sole target"
    );

    resolve_stack(&mut runner);
    assert_eq!(
        runner.state().objects[&own_bear].zone,
        Zone::Hand,
        "the announced Bear is returned to its owner's hand"
    );
    assert_eq!(runner.state().objects[&mu].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&mu].loyalty(Reader::Outside),
        Some(1),
        "the −3 cost was paid when the activation completed"
    );
}

/// R-F4n (negative sibling of R-F4): the announced slot 0 names the Bear that
/// leaves with its owner. The replayed prefix is stale, so the rebuild restarts
/// at slot 0 with an empty selection; the departed Bear is never a target and
/// the survivor is still announceable.
#[test]
fn f4n_a_departed_announced_target_restarts_the_walk() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let survivor = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let leaver_bear = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 4);

    activate_mu_minus_three(&mut runner, mu);
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Mu Yanling's −3 prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 2);
    assert_eq!(selection.current_slot, 0);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(leaver_bear)),
        })
        .expect("P0 announces the leaver's Bear at slot 0");
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected slot 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(selection.current_slot, 1);
    assert_eq!(
        selection.selected_slots,
        vec![Some(TargetRef::Object(leaver_bear))]
    );
    assert_eq!(
        target_slots[1].legal_targets.len(),
        2,
        "REACH: the second slot still offers both candidates"
    );
    assert!(
        target_slots[1]
            .legal_targets
            .contains(&TargetRef::Object(survivor)),
        "REACH: the survivor is the intended second target: {:?}",
        target_slots[1].legal_targets
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while slot 1 is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the stale prefix must restart instead of completing: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1, "CR 800.4a: one candidate survived");
    assert_eq!(selection.current_slot, 0, "the walk restarted at slot 0");
    assert!(
        selection.selected_slots.is_empty(),
        "the departed announced target is discarded: {:?}",
        selection.selected_slots
    );
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(survivor)),
        "the survivor is still announceable: {:?}",
        selection.current_legal_targets
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(survivor)),
        })
        .expect("answer the restarted walk");
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "the restarted walk completes: {:?}",
        runner.state().waiting_for
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == mu)
        .expect("the completed activation is on the stack");
    assert_eq!(
        entry
            .ability()
            .expect("the stack entry carries its resolved ability")
            .targets,
        vec![TargetRef::Object(survivor)],
        "the departed Bear is never a target"
    );
}

/// R-F6 (F4 discriminator, spell route): A Good Day to Pie's "tap up to two
/// target creatures" announces P0's Bear first. P1's concession removes the
/// other candidate and contracts the list to the announced Bear, so the cast
/// completes with no second prompt and carries exactly that target.
#[test]
fn f6_an_announced_target_survives_a_departure_on_the_spell_route() {
    let db = shared_card_db().expect("printed A Good Day to Pie test card database");
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let own_bear = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let leaver_bear = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Pie's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 2, "REACH: up to two offers two slots");
    assert_eq!(selection.current_slot, 0);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(own_bear)),
        })
        .expect("P0 announces their own Bear at slot 0");
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected slot 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(selection.current_slot, 1);
    assert_eq!(
        selection.selected_slots,
        vec![Some(TargetRef::Object(own_bear))]
    );
    assert_eq!(
        target_slots[1].legal_targets.len(),
        2,
        "REACH: the second slot still offers both candidates"
    );
    assert!(
        target_slots[1]
            .legal_targets
            .contains(&TargetRef::Object(leaver_bear)),
        "REACH: the leaver's Bear is the intended second target: {:?}",
        target_slots[1].legal_targets
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while slot 1 is open");

    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "the announced prefix fills the contracted walk; no second prompt: {:?}",
        runner.state().waiting_for
    );
    assert_priority(&runner, P0);
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == spell)
        .expect("the completed cast is on the stack");
    assert_eq!(
        entry
            .ability()
            .expect("the stack entry carries its resolved ability")
            .targets,
        vec![TargetRef::Object(own_bear)],
        "CR 601.2c: the announced Bear is the spell's sole target"
    );

    resolve_stack(&mut runner);
    assert!(
        runner.state().objects[&own_bear].tapped,
        "the announced Bear is tapped when the spell resolves"
    );
    assert_priority(&runner, P0);
}

/// R-F5 (F4 discriminator, divided damage at X = 2): the announcement offers
/// two slots over P1's and P2's creatures. P0 answers slot 0 with P1's Bear;
/// P2's concession contracts the list to that announced target. The cast
/// completes without a second target prompt, and the division records the whole
/// pool on the surviving target.
#[test]
fn f5_x2_an_announced_target_survives_a_departure_that_contracts_the_slot_list() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut scenario, spell, p1_creature, p2_creature) = shatterskull_board(db);
    // {X}{R}{R} at X = 2 needs four red mana; the board helper builds three.
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();

    cast_shatterskull_with_x(&mut runner, spell, 2);
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Shatterskull's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        target_slots.len(),
        2,
        "CR 601.2d: X = 2 divides among up to two targets"
    );
    assert_eq!(selection.current_slot, 0);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(p1_creature)));
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(p2_creature)));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p1_creature)),
        })
        .expect("P0 announces P1's Bear at slot 0");
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected slot 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(selection.current_slot, 1);
    assert_eq!(
        selection.selected_slots,
        vec![Some(TargetRef::Object(p1_creature))]
    );
    assert_eq!(
        target_slots[1].legal_targets.len(),
        2,
        "REACH: the second slot still offers both candidates"
    );
    assert!(
        target_slots[1]
            .legal_targets
            .contains(&TargetRef::Object(p2_creature)),
        "REACH: P2's Bear is the intended second target: {:?}",
        target_slots[1].legal_targets
    );

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while slot 1 is open");

    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert!(runner.state().game_end.is_none());
    assert_ne!(
        runner.state().objects[&p2_creature].zone,
        Zone::Battlefield,
        "CR 800.4a: the other candidate left the game with its owner"
    );
    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "the announced prefix fills the contracted walk; no second prompt: {:?}",
        runner.state().waiting_for
    );
    if let WaitingFor::DistributeAmong { total, targets, .. } = runner.state().waiting_for.clone() {
        assert_eq!(total, 2, "the division pool is X = 2");
        assert_eq!(targets, vec![TargetRef::Object(p1_creature)]);
        runner
            .act(GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Object(p1_creature), 2)],
            })
            .expect("the single target receives the whole pool");
    } else {
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected wait after the completion: {:?}",
            runner.state().waiting_for
        );
    }

    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == spell)
        .expect("the completed cast is on the stack");
    let ability = entry
        .ability()
        .expect("the stack entry carries its resolved ability");
    assert_eq!(
        ability.targets,
        vec![TargetRef::Object(p1_creature)],
        "CR 601.2c: the announced Bear is the spell's sole target"
    );
    let distribution = ability
        .distribution
        .as_ref()
        .expect("CR 601.2d: the announced division is recorded on the ability");
    assert_eq!(
        distribution,
        &vec![(TargetRef::Object(p1_creature), 2)],
        "the entire X = 2 pool is divided to the sole target"
    );
    assert_eq!(
        distribution.iter().map(|(_, amount)| *amount).sum::<u32>(),
        2,
        "the division accounts for the whole pool"
    );
}

// ---------------------------------------------------------------------------
// One announcement-completion settlement (CR 117.3c + CR 117.5 + CR 704.3 +
// CR 603.3b). The rows below drive an announcement that completes while an
// opponent-controlled observer watches it. The observer's trigger is the
// placement seam; the durable trigger-construction recipient is where the
// announcer's owed seat is carried.
//
// The rows below record how each route settles that seat:
//   R2 / R2n / O2 / H3 / F2a / OT2 : the completion-side drain or the inline
//     order prompt installs no recipient for the announcer, so the final seat
//     is the active player because the placed trigger's growth exit overwrites
//     the completion's Priority.
//   R2b / OT / MA / SR : the pre-existing completion/departure path already
//     returns the desired seat; these rows are regression guards.
// ---------------------------------------------------------------------------

/// Synthetic cast observer for rows that need a non-targetable watcher: Kaervek's
/// printed trigger shape, with a fictional name and "this creature" as the
/// subject so no real card is given text or keywords it does not have.
///
/// Census (`data/card-data.json`, run 2026-11-30 at HEAD c151f24): no printed
/// card combines hexproof with an "Whenever an opponent casts a spell, ... deals
/// damage equal to that spell's mana value to any target" observer. Kaervek the
/// Merciless is the only card whose trigger is both an opponent-cast spell
/// trigger and that mana-value damage to any target; it has no hexproof and is
/// a legal target of the declaration, which is why the row needs a hexproof
/// carrier. (Witchstalker is the only hexproof card with any opponent-cast
/// trigger at all, and its trigger is an untargeted, color-restricted +1/+1
/// counter, so it cannot stand in either.)
const FICTIONAL_CAST_OBSERVER_ORACLE: &str = "Whenever an opponent casts a spell, this creature deals damage equal to that spell's mana value to any target.";
const BURNING_EARTH_ORACLE: &str = "Whenever a player taps a nonbasic land for mana, this enchantment deals 1 damage to that player.";

fn add_burning_earth(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(controller, "Burning Earth", BURNING_EARTH_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 3,
        })
        .id()
}

/// CR 117.3c + CR 603.3b: the durable trigger-construction recipient the engine
/// persists across a placement prompt. The field is crate-private, so it is
/// read through the authoritative state's serialized form.
fn construction_recipient(runner: &GameRunner) -> Option<PlayerId> {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_trigger_construction_priority_recipient")
        .and_then(serde_json::Value::as_u64)
        .map(|seat| PlayerId(seat as u8))
}

fn assert_construction_recipient(runner: &GameRunner, expected: PlayerId, context: &str) {
    assert_eq!(
        construction_recipient(runner),
        Some(expected),
        "CR 117.3c + CR 603.3b: {context}; wait {:?}",
        runner.state().waiting_for
    );
}

fn add_kaervek(scenario: &mut GameScenario, player: PlayerId, db: &CardDatabase) -> ObjectId {
    // CR 105.2 + CR 202.2c: the printed Kaervek ({5}{B}{R}) is black and red.
    // Loading the printed card keeps it a nonblack-target exclusion for Snuff
    // Out (o3), so no target prompt precedes the alternative-cost choice.
    scenario.add_real_card(player, KAERVEK, Zone::Battlefield, db)
}

fn stack_has_trigger_from(runner: &GameRunner, source: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| {
        entry.source_id == source && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
    })
}

/// The live wait is a target prompt owned by `player` (a spell's declaration or
/// a placed trigger's target choice).
fn assert_target_prompt_for(runner: &GameRunner, player: PlayerId) {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { player: holder, .. }
        | WaitingFor::TriggerTargetSelection { player: holder, .. }
            if *holder == player => {}
        other => panic!("expected a target prompt for {player:?}, got {other:?}"),
    }
}

/// CR 117.4: pass priority in turn order until `player` holds it.
fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if matches!(
            &runner.state().waiting_for,
            WaitingFor::Priority { player: holder } if *holder == player
        ) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("PassPriority accepted while passing toward the caster"),
            other => panic!("cannot pass priority from {other:?}"),
        };
    }
    panic!(
        "priority never reached {player:?}; wait {:?}",
        runner.state().waiting_for
    );
}

/// Tap `land` through the engine-authored `TapLandForMana` action.
fn tap_land_for_mana(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, grouped) = legal_actions_full(runner.state());
    let selection = grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "REACH: the engine authors a TapLandForMana for {land:?}; wait {:?}",
                runner.state().waiting_for
            )
        });
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the engine-authored land tap is accepted");
}

/// Round-trip the authoritative state through the persisted save pipeline.
fn save_and_restore(runner: &GameRunner) -> GameRunner {
    GameRunner::from_state(
        restore_announcement_snapshot(runner.state().clone())
            .expect("the mid-announcement state finalizes"),
    )
}

fn restore_announcement_snapshot(state: GameState) -> Result<GameState, PersistedRestoreError> {
    let json = serde_json::to_string(&PersistedGameState::capture(state))
        .expect("the mid-announcement state serializes");
    let persisted: PersistedGameState =
        serde_json::from_str(&json).expect("the mid-announcement state deserializes");
    persisted
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|_| Ok(()))
}

fn assert_stale_announcement_repair_rejected(snapshot: GameState) {
    assert_eq!(
        restore_announcement_snapshot(snapshot).err(),
        Some(PersistedRestoreError::RehydrationFailed(
            "ordinary target repair no longer matches its announcement".into(),
        )),
    );
}

/// R2 (departure-completed spell, non-active caster): P2 casts A Good Day to
/// Pie, whose only legal target leaves with P1; the completed cast triggers
/// P0's synthetic cast observer (Kaervek's printed trigger text on a fictional,
/// hexproof creature so it cannot itself be a Pie target). Head: RED on the
/// recipient (the completion drain opens the observer's prompt with none
/// installed), and the answer's growth exit hands priority to active P0.
#[test]
fn r2_a_departure_completed_spell_owes_the_non_active_caster_the_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    // Synthetic observer: a clearly fictional name carrying Kaervek's printed
    // trigger shape, plus hexproof so it is never a legal target of the
    // declaration (otherwise P1's concession cannot empty the walk). No real
    // card is given text or keywords it does not have. No printed card supplies
    // this combination: a census of `data/card-data.json` (2026-11-30, this
    // head) finds no card with hexproof and this mana-value-damage observer;
    // Kaervek the Merciless has the trigger shape but no hexproof (so it is a
    // legal declaration target), and the only hexproof opponent-cast watcher,
    // Witchstalker, has an untargeted +1/+1-counter trigger.
    let kaervek = scenario
        .add_creature_from_oracle(
            P0,
            "Warden of Cast Perils",
            5,
            4,
            FICTIONAL_CAST_OBSERVER_ORACLE,
        )
        .hexproof()
        .id();
    let spell = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_sole_legal_target(&runner, victim, P2);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while P2's declaration is open");
    assert!(runner.state().game_end.is_none());
    assert_trigger_prompt_placeholder(&runner, kaervek);
    assert_construction_recipient(&runner, P2, "R2 keeps the caster across Kaervek's prompt");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P0 answers Kaervek's damage target");
    assert_priority(&runner, P2);
}

/// R2n (active caster + opponent-controlled trigger): P0 casts A Good Day to
/// Pie and declines its second slot; P1's Kaervek watches the completed cast.
/// Head: RED on the recipient (head installs none); the final active seat P0 is
/// green either way.
#[test]
fn r2n_an_active_casters_multi_step_completion_keeps_the_caster_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let victim = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let kaervek = add_kaervek(&mut scenario, P1, db);
    let spell = scenario.add_real_card(P0, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert_eq!(
        current_announcer(&runner.state().waiting_for),
        P0,
        "REACH: the active player announces Pie's first slot"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("P0 announces the first target slot");
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("P0 declines the second slot");

    assert_trigger_prompt_placeholder(&runner, kaervek);
    assert_construction_recipient(&runner, P0, "R2n keeps the active caster");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 answers Kaervek's damage target");
    assert_priority(&runner, P0);
}

/// R2b (cancel fallback): Doom Blade requires a target; destroying the whole
/// declaration leaves nothing to rebuild, so the cast is reversed. Head: GREEN
/// guard (no stack entry, no prompt, priority to the caster).
#[test]
fn r2b_a_reversed_departure_completion_returns_priority_to_the_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::Black);
    }
    let spell = scenario.add_real_card(P2, "Doom Blade", Zone::Hand, db);
    let _victim_a = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let _victim_b = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let WaitingFor::TargetSelection { player, .. } = &runner.state().waiting_for else {
        panic!(
            "REACH: Doom Blade asks for its required target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P2);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while Doom Blade announces");
    assert!(runner.state().stack.is_empty(), "CR 734.1: no stack entry");
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no live declaration survives: {:?}",
        runner.state().waiting_for
    );
    assert_priority(&runner, P2);
}

/// O2 (ordinary multi-step cast, non-active): P2 answers the first of Pie's up
/// to two target slots, declines the second, and the completed cast triggers
/// P0's Kaervek. Head: RED on the recipient.
#[test]
fn o2_an_ordinary_multi_step_completion_owes_the_non_active_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let first = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let second = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let kaervek = add_kaervek(&mut scenario, P0, db);
    let spell = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(first)),
        })
        .expect("P2 announces the first target slot");
    let WaitingFor::TargetSelection { player, .. } = &runner.state().waiting_for else {
        panic!(
            "REACH: the second slot is open, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P2);
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::TargetSelection { target_slots, selection, .. }
            if target_slots[selection.current_slot]
                .legal_targets
                .contains(&TargetRef::Object(second))
    ));
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("P2 declines the second slot");

    assert_trigger_prompt_placeholder(&runner, kaervek);
    assert_construction_recipient(&runner, P2, "O2 keeps the caster");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P0 answers Kaervek's damage target");
    assert_priority(&runner, P2);
}

/// O3 (departed owed seat, CR 117.5 + CR 800.4a): four players, P2 at 4 life
/// casts Snuff Out paying 4 life. The completing player leaves before its owed
/// seat settles, so the seat re-points to the next living player after P2.
/// Head: RED on the final seat (P0, the active seat). The elimination is
/// asserted after Kaervek's target answer so the row still reaches the seat
/// assertion whether the head runs SBAs before or after the placement prompt.
#[test]
fn o3_the_completed_alternate_cost_seat_re_points_past_the_departed_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = four_player_game();
    scenario.with_life(P2, 4);
    scenario.add_basic_land(P2, ManaColor::Black);
    let target = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let kaervek = add_kaervek(&mut scenario, P0, db);
    let spell = scenario.add_real_card(P2, "Snuff Out", Zone::Hand, db);
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "REACH: Snuff Out offers its pay-4-life alternative, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P2 pays 4 life rather than the mana cost");

    assert_eq!(runner.state().players[P2.0 as usize].life, 0);
    assert_trigger_prompt_placeholder(&runner, kaervek);
    // Reach guard: Kaervek's placed trigger proves the completion's `SpellCast`
    // event happened. Kaervek is placed above the spell; once the 0-life caster
    // has left (CR 704.5a), CR 800.4a takes that caster's own Snuff Out with
    // them, so the spell is present only while the caster is still in the game.
    let stack = &runner.state().stack;
    let spell_index = stack.iter().position(|entry| entry.id == spell);
    let Some(trigger_index) = stack.iter().position(|entry| {
        entry.source_id == kaervek && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
    }) else {
        panic!("REACH: the completion's cast event reached Kaervek: {stack:?}");
    };
    match spell_index {
        Some(spell_index) => assert!(
            spell_index < trigger_index,
            "CR 603.3b: Kaervek's trigger is placed above the completed Snuff Out: {stack:?}"
        ),
        None => assert!(
            runner.state().players[P2.0 as usize].is_eliminated,
            "CR 800.4a: the caster's spell leaves the game only with that caster: {stack:?}"
        ),
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("P0 answers Kaervek's damage target");

    assert!(
        runner.state().players[P2.0 as usize].is_eliminated,
        "CR 704.5a: the completing player left before the seat settles"
    );
    assert!(runner.state().game_end.is_none());
    assert_priority(&runner, P3);
}

/// H3 (sacrifice-cost multi-step cast, non-active): P1 casts Village Rites,
/// sacrifices a creature, and P0's Blood Artist triggers. Head: RED on the
/// recipient (Blood Artist's targeted trigger opens with none).
#[test]
fn h3_a_sacrifice_cost_completion_owes_the_non_active_caster() {
    let db = shared_card_db().expect("printed Blood Artist fixture");
    let mut scenario = three_player_game();
    scenario.add_basic_land(P1, ManaColor::Black);
    let fodder = scenario.add_creature(P1, "Rites Fodder", 1, 1).id();
    let artist = scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Village Rites",
            true,
            "As an additional cost to cast this spell, sacrifice a creature.\nDraw two cards.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&artist]
            .trigger_definitions
            .is_empty(),
        "REACH: Blood Artist's dies trigger parsed from its Oracle text"
    );

    pass_to(&mut runner, P1);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P1 sacrifices the fodder to Village Rites");

    assert_trigger_prompt_placeholder(&runner, artist);
    assert_construction_recipient(&runner, P1, "H3 keeps the caster");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(&runner, P1);
}

/// F2a (replacement-answered cast): P0 (non-active) casts Bone Splinters,
/// sacrificing Grizzly Bears into P1's Rest in Peace + Leyline of the Void.
/// Head: RED on the recipient (Kaervek's prompt opens with none).
#[test]
fn f2a_a_replacement_answered_cast_still_owes_the_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    scenario.add_basic_land(P0, ManaColor::Black);
    // Bone Splinters is a sorcery; P0 casts it during P1's main phase through
    // the printed flash permission.
    scenario.add_real_card(P0, "Vedalken Orrery", Zone::Battlefield, db);
    let fodder = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let victim = scenario.add_creature(P1, "Splinters Victim", 2, 2).id();
    let kaervek = add_kaervek(&mut scenario, P1, db);
    scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Bone Splinters", Zone::Hand, db);
    let mut runner = scenario.build();

    // P0 is the caster but not the active player.
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("P0 announces Bone Splinters' destroy target");
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P0 sacrifices the Grizzly Bears");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "REACH: the sacrifice's graveyard destination meets the exile replacements, got {:?}",
        runner.state().waiting_for
    );
    for _ in 0..4 {
        if !matches!(
            &runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("P0 answers the replacement ordering");
    }

    assert_trigger_prompt_placeholder(&runner, kaervek);
    assert_construction_recipient(&runner, P0, "F2a keeps the caster");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P1 answers Kaervek's damage target");
    assert_priority(&runner, P0);
}

/// MA (mana-ability completion, non-active): P1 uses Lotus Petal to cast Opt;
/// P0's Pyrostatic Pillar watches. Head: GREEN guard (the drain places the
/// targetless observer before the pass).
#[test]
fn ma_a_mana_ability_completion_keeps_the_non_active_casters_seat() {
    let db = shared_card_db().expect("printed Pyrostatic Pillar fixture");
    let mut scenario = three_player_game();
    let petal = scenario
        .add_artifact_from_oracle(
            P1,
            "Lotus Petal",
            "{T}, Sacrifice this artifact: Add one mana of any color.",
        )
        .id();
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Opt",
            true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&pillar]
            .trigger_definitions
            .is_empty(),
        "REACH: Pyrostatic Pillar's cast trigger parsed from its Oracle text"
    );

    pass_to(&mut runner, P1);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseManaColor { .. } => {
                runner
                    .act(GameAction::ChooseManaColor {
                        choice: engine::types::game_state::ManaChoice::SingleColor(
                            engine::types::mana::ManaType::Blue,
                        ),
                        count: 1,
                    })
                    .expect("P1 answers the Petal's colour choice");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected wait during the Petal payment: {other:?}"),
        }
    }
    assert_ne!(
        runner.state().objects[&petal].zone,
        Zone::Battlefield,
        "the Petal was sacrificed to pay for the cast"
    );
    assert_priority(&runner, P1);
    assert!(
        stack_has_trigger_from(&runner, pillar),
        "the cast observer is placed: {:?}",
        runner.state().stack
    );
}

/// OT (order prompt at the cast's completion): P2 taps a nonbasic land and an
/// Island for Opt's manual payment, then confirms it. The completion boundary
/// drains the taps' deferred Manabarbs + Burning Earth triggers into one
/// ordering prompt. Head: GREEN guard (the completion's default Priority{P2}
/// survives the ordering answer).
#[test]
fn ot_an_order_prompt_mid_payment_does_not_lose_the_caster() {
    let db = shared_card_db().expect("printed Manabarbs fixture");
    let mut scenario = three_player_game();
    let barbs = scenario.add_real_card(P2, "Manabarbs", Zone::Battlefield, db);
    let earth = add_burning_earth(&mut scenario, P2);
    let nonbasic = scenario
        .add_land_from_oracle(P2, "P2 Nonbasic Wastes", "{T}: Add {C}.")
        .id();
    let island = scenario.add_basic_land(P2, ManaColor::Blue);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Opt",
            true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    for (label, id) in [("Manabarbs", barbs), ("Burning Earth", earth)] {
        assert!(
            !runner.state().objects[&id].trigger_definitions.is_empty(),
            "REACH: {label}'s tap trigger parsed from its Oracle text"
        );
    }

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Manual);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the manual cast reaches its payment window, got {:?}",
        runner.state().waiting_for
    );
    tap_land_for_mana(&mut runner, nonbasic);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the first tap stays in the manual payment window, got {:?}",
        runner.state().waiting_for
    );
    tap_land_for_mana(&mut runner, island);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the second tap stays in the manual payment window, got {:?}",
        runner.state().waiting_for
    );

    // CR 601.2h: PassPriority confirms the manual payment. The completion
    // boundary drains the taps' deferred observers into one ordering prompt.
    runner
        .act(GameAction::PassPriority)
        .expect("P2 confirms the manual payment");
    let WaitingFor::OrderTriggers { triggers, player } = runner.state().waiting_for.clone() else {
        panic!(
            "REACH: the completion opens the two observers' ordering prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P2, "the observers belong to the caster");
    for (label, id) in [("Manabarbs", barbs), ("Burning Earth", earth)] {
        assert!(
            triggers.iter().any(|summary| summary.source_id == id),
            "the ordering prompt names {label}: {triggers:?}"
        );
    }
    let order: Vec<usize> = (0..triggers.len()).collect();
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("P2 orders the observers");
    assert_priority(&runner, P2);
}

/// OT variant (departure at the completion's ordering prompt): the same
/// completion-boundary order prompt, answered by P2's concession instead.
/// CR 800.4a: priority passes to the next living player in turn order after the
/// departed resolver. Head: GREEN guard.
#[test]
fn ot_variant_a_conceding_order_resolver_passes_to_the_next_living_player() {
    let db = shared_card_db().expect("printed Manabarbs fixture");
    let mut scenario = three_player_game();
    scenario.add_real_card(P2, "Manabarbs", Zone::Battlefield, db);
    add_burning_earth(&mut scenario, P2);
    let nonbasic = scenario
        .add_land_from_oracle(P2, "P2 Nonbasic Wastes", "{T}: Add {C}.")
        .id();
    let island = scenario.add_basic_land(P2, ManaColor::Blue);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Opt",
            true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Manual);
    tap_land_for_mana(&mut runner, nonbasic);
    tap_land_for_mana(&mut runner, island);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the taps stay in the manual payment window, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P2 confirms the manual payment and completes the cast");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OrderTriggers { player, .. } if *player == P2
        ),
        "REACH: the completion opens the tap observers' ordering prompt for P2, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes at the ordering prompt");
    assert!(runner.state().game_end.is_none());
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert_priority(&runner, P0);
}

/// OT2 (H1: the ordering prompt is opened by the same action that completes the
/// cast): P0's Manabarbs + Burning Earth + Pyrostatic Pillar; P2's only mana is
/// one nonbasic land producing {U}, so tapping it and confirming the manual
/// payment with PassPriority completes Opt. That completion action drains the
/// tap observers into the ordering prompt. Reach guards: the cast is on the
/// stack, the ordering prompt names both tap observers, and the announcer is
/// the construction recipient. Head: RED on the recipient.
#[test]
fn ot2_the_completion_that_opens_an_inline_order_prompt_keeps_the_caster() {
    let db = shared_card_db().expect("printed Manabarbs and Pyrostatic Pillar fixtures");
    let mut scenario = three_player_game();
    let barbs = scenario.add_real_card(P0, "Manabarbs", Zone::Battlefield, db);
    let earth = add_burning_earth(&mut scenario, P0);
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let land = scenario
        .add_land_from_oracle(P2, "P2 Nonbasic Blue Land", "{T}: Add {U}.")
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Opt",
            true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    for (label, id) in [
        ("Manabarbs", barbs),
        ("Burning Earth", earth),
        ("Pyrostatic Pillar", pillar),
    ] {
        assert!(
            !runner.state().objects[&id].trigger_definitions.is_empty(),
            "REACH: {label}'s trigger parsed from its Oracle text"
        );
    }

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Manual);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the manual cast reaches its payment window, got {:?}",
        runner.state().waiting_for
    );
    tap_land_for_mana(&mut runner, land);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the tap stays in the manual payment window, got {:?}",
        runner.state().waiting_for
    );
    // CR 601.2h: PassPriority is the action that completes the cast; the
    // completion boundary drains the tap observers in it.
    runner
        .act(GameAction::PassPriority)
        .expect("P2 confirms the manual payment");

    let WaitingFor::OrderTriggers { triggers, player } = runner.state().waiting_for.clone() else {
        panic!(
            "REACH: the completion opens the tap observers' ordering prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the observers belong to the active player");
    for (label, id) in [("Manabarbs", barbs), ("Burning Earth", earth)] {
        assert!(
            triggers.iter().any(|summary| summary.source_id == id),
            "REACH: the ordering prompt names {label}: {triggers:?}"
        );
    }
    assert_construction_recipient(&runner, P2, "OT2 keeps the caster across the order prompt");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell),
        "REACH: the completing cast is on the stack: {:?}",
        runner.state().stack
    );

    let order: Vec<usize> = (0..triggers.len()).collect();
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("P0 answers the ordering prompt");
    assert_priority(&runner, P2);
    assert!(
        stack_has_trigger_from(&runner, pillar),
        "Pyrostatic Pillar's cast trigger is on the stack: {:?}",
        runner.state().stack
    );
}

/// SR (save/restore guard): the O2 mid-multi-step prompt round-trips through
/// the persisted save pipeline and the restored state still completes to the
/// caster's seat. Head: GREEN (no new field).
#[test]
fn sr_a_mid_announcement_save_round_trips_to_the_casters_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_game();
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let first = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let second = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let kaervek = add_kaervek(&mut scenario, P0, db);
    let spell = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    pass_to(&mut runner, P2);
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(first)),
        })
        .expect("P2 announces the first target slot");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::TargetSelection { player, .. } if *player == P2
    ));
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::TargetSelection { target_slots, selection, .. }
            if target_slots[selection.current_slot]
                .legal_targets
                .contains(&TargetRef::Object(second))
    ));

    let mut runner = save_and_restore(&runner);
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::TargetSelection { player, .. } if *player == P2
    ));
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("P2 declines the second slot after the restore");
    assert_trigger_prompt_placeholder(&runner, kaervek);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P0 answers Kaervek's damage target");
    assert_priority(&runner, P2);
}

/// The observer's targeted prompt is live and owned by the observer's
/// controller; the trigger's placement is the completion seam under test.
fn assert_trigger_prompt_placeholder(runner: &GameRunner, observer: ObjectId) {
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == observer
                && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
        }) || matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
        ),
        "REACH: the observer's placed trigger/prompt is live: stack {:?}, wait {:?}",
        runner.state().stack,
        runner.state().waiting_for
    );
    if matches!(
        &runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
    ) {
        let controller = runner.state().objects[&observer].controller;
        assert_target_prompt_for(runner, controller);
    }
}

// ---------------------------------------------------------------------------
// R16c: the owed seat across the settlement's own state-based-action pause.
//
// CR 117.5 runs state-based actions before an announcement's triggers are
// placed, and CR 903.9a's commander return is a state-based action the owner
// may take, so the settlement pauses on a `CommanderZoneChoice` (or a
// `ChooseLegend`/`ReplacementChoice`) while the non-active caster still owes
// the priority CR 117.3c hands back to them.
// ---------------------------------------------------------------------------

const VILLAGE_RITES: &str = "Village Rites";
const YARGLE: &str = "Yargle, Glutton of Urborg";
const BLOOD_ARTIST: &str = "Blood Artist";
const KAERVEK: &str = "Kaervek the Merciless";

/// Three-player Commander game in P0's precombat main (the commander zone
/// return of CR 903.9a exists only in a command-zone format).
fn three_player_commander_game() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..4 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Filler {}-{index}", player.0),
                false,
            );
        }
    }
    scenario
}

/// Mark a battlefield card as its owner's commander in place (CR 903.3).
fn mark_commander(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("the commander object exists")
        .is_commander = true;
}

/// Seat `player` as the priority holder without running a pass (so no
/// state-based-action check precedes the cast under test).
fn seed_priority(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

struct RitesBoard {
    runner: GameRunner,
    spell: ObjectId,
    yargle: ObjectId,
    artist: ObjectId,
}

/// P1 (non-active) holds a commander Yargle on the battlefield and the real
/// Village Rites; P0 controls Blood Artist.
fn rites_board(db: &'static CardDatabase, with_artist: bool, with_kaervek: bool) -> RitesBoard {
    let mut scenario = three_player_commander_game();
    scenario.add_basic_land(P1, ManaColor::Black);
    let yargle = scenario.add_real_card(P1, YARGLE, Zone::Battlefield, db);
    let artist = if with_artist {
        scenario.add_real_card(P0, BLOOD_ARTIST, Zone::Battlefield, db)
    } else {
        ObjectId(0)
    };
    if with_kaervek {
        scenario.add_real_card(P0, KAERVEK, Zone::Battlefield, db);
    }
    let spell = scenario.add_real_card(P1, VILLAGE_RITES, Zone::Hand, db);
    let mut runner = scenario.build();
    mark_commander(&mut runner, yargle);
    seed_priority(&mut runner, P1);
    RitesBoard {
        runner,
        spell,
        yargle,
        artist,
    }
}

fn cast_rites_sacrificing(board: &mut RitesBoard, sacrifice: ObjectId) {
    let spell = board.spell;
    cast_spell(&mut board.runner, spell, CastPaymentMode::Auto);
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![sacrifice],
        })
        .expect("P1 sacrifices to Village Rites");
}

fn assert_commander_zone_choice(runner: &GameRunner, owner: PlayerId, commander: ObjectId) {
    match &runner.state().waiting_for {
        WaitingFor::CommanderZoneChoice {
            player,
            commander_id,
            ..
        } => {
            assert_eq!(*player, owner);
            assert_eq!(*commander_id, commander);
        }
        other => panic!("REACH: expected the CR 903.9a commander choice, got {other:?}"),
    }
}

/// H3c (CR 117.3c + CR 117.5 + CR 704.3 + CR 903.9a + CR 603.3b): P1 pays
/// Village Rites' additional cost with their commander, so the settlement
/// pauses on the commander-zone choice before Blood Artist's trigger is
/// placed. P1 still owes the priority after both choices.
#[test]
fn h3c_a_commander_sacrifice_pause_keeps_the_non_active_casters_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);
    assert_construction_recipient(runner, P1, "the pause keeps the owed seat");

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns the commander to the command zone");
    assert_trigger_prompt_placeholder(runner, board.artist);
    assert_construction_recipient(runner, P1, "the placed trigger keeps the owed seat");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);
}

/// Answer every trigger-placement prompt the settlement surfaces (ordering and
/// target choices), aiming each at `target`, until a non-prompt wait appears.
fn answer_placement_prompts(runner: &mut GameRunner, target: PlayerId) {
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(target)),
                }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => return,
        };
        runner
            .act(action)
            .expect("the placement prompt answer is accepted");
    }
    panic!(
        "the placement prompts did not settle; wait {:?}",
        runner.state().waiting_for
    );
}

/// H3d (CR 903.9a decline path): declining the commander return still hands
/// the caster the priority they owed, after Blood Artist's trigger is placed.
#[test]
fn h3d_a_declined_commander_return_still_owes_the_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);
    assert_construction_recipient(runner, P1, "the pause keeps the owed seat");

    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P1 declines the commander return");
    assert_eq!(runner.state().objects[&yargle].zone, Zone::Graveyard);
    assert!(runner
        .state()
        .commander_declined_zone_return
        .contains(&yargle));
    assert_trigger_prompt_placeholder(runner, board.artist);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);
}

/// H3e (hostile fixture, save/restore): the owed seat is part of the saved
/// authoritative state, so a restore at the pause still hands P1 priority.
#[test]
fn h3e_a_saved_commander_pause_still_owes_the_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    assert_commander_zone_choice(&board.runner, P1, yargle);

    let mut restored = save_and_restore(&board.runner);
    assert_commander_zone_choice(&restored, P1, yargle);
    assert_construction_recipient(&restored, P1, "the saved pause keeps the owed seat");
    restored
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns the commander after the restore");
    assert_trigger_prompt_placeholder(&restored, board.artist);
    restored
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(&restored, P1);
    assert_eq!(construction_recipient(&restored), None);
}

/// H3g (CR 800.4a + CR 117.3c): the owed caster concedes at the pause. Their
/// objects leave, the parked Blood Artist batch is placed, and the engine's
/// CR 117.3c continuation hands the next living player in turn order the seat.
#[test]
fn h3g_the_owed_caster_conceding_at_the_pause_hands_the_seat_on() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the commander choice");
    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert_target_prompt_for(runner, P0);
    assert_construction_recipient(runner, P2, "the seat re-points past the departed caster");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(runner, P2);
    assert_eq!(construction_recipient(runner), None);
}

/// H3g2: the trigger's controller concedes at its target prompt. The trigger
/// leaves with them (CR 800.4a) and the owed caster still receives priority.
#[test]
fn h3g2_the_trigger_controller_conceding_leaves_the_caster_their_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns the commander to the command zone");
    assert_target_prompt_for(runner, P0);
    assert_construction_recipient(runner, P1, "the placed trigger keeps the owed seat");

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes at Blood Artist's target prompt");
    assert!(runner.state().players[P0.0 as usize].is_eliminated);
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);
}

/// H3h: with no batch behind the pause, the owed caster conceding hands the
/// re-pointed seat back immediately and leaves no carrier behind.
#[test]
fn h3h_a_concession_with_no_batch_behind_the_pause_leaves_no_seat_carrier() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, false, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);
    assert_construction_recipient(runner, P1, "the pause keeps the owed seat");

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the commander choice");
    assert_priority(runner, P2);
    assert_eq!(construction_recipient(runner), None);
    assert!(runner.state().deferred_triggers.is_empty());
}

/// H3i (hostile fixture, bystander): a player who owes nothing concedes while
/// the pause is live. The pause and the owed seat are untouched and the answer
/// still hands P1 priority.
#[test]
fn h3i_a_bystander_conceding_at_the_pause_keeps_the_owed_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, false);
    let yargle = board.yargle;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("the bystander concedes at the commander choice");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert_commander_zone_choice(runner, P1, yargle);
    assert_construction_recipient(runner, P1, "a bystander's concession keeps the seat");

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns the commander");
    assert_trigger_prompt_placeholder(runner, board.artist);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Blood Artist's target player");
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);
}

/// Expect a `ReplacementChoice` and answer it with the first candidate.
fn answer_replacement_choice(runner: &mut GameRunner, context: &str) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "REACH: {context}: expected a replacement ordering prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the replacement ordering is accepted");
}

/// Answer the legend-rule prompt keeping the first candidate.
fn answer_legend_rule(runner: &mut GameRunner, chooser: PlayerId) -> ObjectId {
    let keep = match &runner.state().waiting_for {
        WaitingFor::ChooseLegend {
            player, candidates, ..
        } => {
            assert_eq!(*player, chooser, "the legend rule's chooser");
            candidates[0]
        }
        other => panic!("REACH: expected the CR 704.5j legend choice, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseLegend { keep })
        .expect("the legend choice is accepted");
    keep
}

fn add_fodder_and_swamp(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_basic_land(P1, ManaColor::Black);
    scenario.add_creature(P1, "Rites Fodder", 1, 1).id()
}

/// Two copies of the printed Yargle under `controller`: a legend-rule pair.
fn add_legend_pair(
    scenario: &mut GameScenario,
    db: &'static CardDatabase,
    controller: PlayerId,
) -> [ObjectId; 2] {
    [
        scenario.add_real_card(controller, YARGLE, Zone::Battlefield, db),
        scenario.add_real_card(controller, YARGLE, Zone::Battlefield, db),
    ]
}

/// H3f (CR 616.1 + CR 704.5j + CR 117.3c): the sacrifice meets two exile
/// replacements (answered inside the cost), then the settlement's own legend
/// rule pauses, and its loser's move meets the two replacements again. The
/// caster's seat survives all three pauses.
#[test]
fn h3f_a_legend_rule_pause_after_a_replacement_answered_cost_keeps_the_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_commander_game();
    let fodder = add_fodder_and_swamp(&mut scenario);
    let [first, second] = add_legend_pair(&mut scenario, db, P1);
    scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P1, VILLAGE_RITES, Zone::Hand, db);
    let mut runner = scenario.build();
    seed_priority(&mut runner, P1);

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P1 sacrifices the fodder to Village Rites");
    // The sacrificed card is P1's, so it meets Rest in Peace and P0's Leyline.
    answer_replacement_choice(&mut runner, "the cost's graveyard move");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        answer_replacement_choice(&mut runner, "the cost's second redirect");
    }

    answer_legend_rule_pause(&mut runner, first, second);
}

/// Shared tail of H3f: the legend pause keeps the seat; the loser's move meets
/// the redirects; priority ends with P1 and no carrier.
fn answer_legend_rule_pause(runner: &mut GameRunner, first: ObjectId, second: ObjectId) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseLegend { player, .. } if *player == P1
        ),
        "REACH: the settlement's legend rule pauses for P1, got {:?}",
        runner.state().waiting_for
    );
    assert_construction_recipient(runner, P1, "the legend pause keeps the owed seat");
    let kept = answer_legend_rule(runner, P1);
    let loser = if kept == first { second } else { first };
    assert_construction_recipient(runner, P1, "the loser's replacement pause keeps the seat");
    answer_replacement_choice(runner, "the legend loser's graveyard move");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        answer_replacement_choice(runner, "the legend loser's second redirect");
    }
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);
    assert_eq!(
        runner.state().objects[&loser].zone,
        Zone::Exile,
        "the legend rule's loser met the exile redirect"
    );
}

/// H3f2 (hostile fixture, chooser differs from the owed seat): the legend
/// pair belongs to P2, so P2 chooses while P1 is still owed the priority.
#[test]
fn h3f2_a_legend_pause_for_another_player_keeps_the_casters_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_commander_game();
    let fodder = add_fodder_and_swamp(&mut scenario);
    add_legend_pair(&mut scenario, db, P2);
    scenario.add_real_card(P0, BLOOD_ARTIST, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P1, VILLAGE_RITES, Zone::Hand, db);
    let mut runner = scenario.build();
    seed_priority(&mut runner, P1);

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P1 sacrifices the fodder to Village Rites");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseLegend { player, .. } if *player == P2
        ),
        "REACH: P2 chooses the legend while P1 is owed the seat, got {:?}",
        runner.state().waiting_for
    );
    assert_construction_recipient(&runner, P1, "another player's pause keeps the owed seat");
    answer_legend_rule(&mut runner, P2);
    answer_placement_prompts(&mut runner, P2);
    assert_priority(&runner, P1);
    assert_eq!(construction_recipient(&runner), None);
}

/// H3j (hostile fixture, the owed seat leaves while another player chooses):
/// P1 concedes at P0's legend choice. The pause is untouched, the seat is
/// re-pointed to P2, and the answer hands P2 the priority.
#[test]
fn h3j_the_owed_caster_conceding_at_another_players_pause_re_points_the_seat() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_player_commander_game();
    let fodder = add_fodder_and_swamp(&mut scenario);
    add_legend_pair(&mut scenario, db, P0);
    scenario.add_real_card(P0, BLOOD_ARTIST, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P1, VILLAGE_RITES, Zone::Hand, db);
    let mut runner = scenario.build();
    seed_priority(&mut runner, P1);

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P1 sacrifices the fodder to Village Rites");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseLegend { player, .. } if *player == P0
        ),
        "REACH: P0 chooses the legend, got {:?}",
        runner.state().waiting_for
    );
    assert_construction_recipient(&runner, P1, "the pause keeps the owed seat");

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while P0 chooses the legend");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseLegend { player, .. } if *player == P0
        ),
        "the live pause survives the concession, got {:?}",
        runner.state().waiting_for
    );
    assert_construction_recipient(&runner, P2, "the seat re-points past the departed caster");
    answer_legend_rule(&mut runner, P0);
    answer_placement_prompts(&mut runner, P2);
    assert_priority(&runner, P2);
    assert_eq!(construction_recipient(&runner), None);
}

/// Whether the serialized authoritative state still queues the `SpellCast`
/// context of `spell` unplaced (CR 117.5: the batch is not placed behind the
/// pause). The queue is crate-private, so it is read from the serialized state.
fn parked_cast_context_for(runner: &GameRunner, spell: ObjectId) -> bool {
    let state = serde_json::to_value(runner.state()).expect("the authoritative state serializes");
    state
        .get("deferred_triggers")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|queue| {
            queue.iter().any(|context| {
                context
                    .get("trigger_events")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|events| {
                        events.iter().any(|event| {
                            event.get("type").and_then(serde_json::Value::as_str)
                                == Some("SpellCast")
                                && event
                                    .get("data")
                                    .and_then(|data| data.get("object_id"))
                                    .and_then(serde_json::Value::as_u64)
                                    == Some(spell.0)
                        })
                    })
            })
        })
}

/// H3k (CR 603.3b + CR 117.5 + CR 117.3c): Kaervek's cast trigger and Blood
/// Artist's dies trigger both triggered while P1 announced Village Rites, so
/// both are P0's and are placed together above the spell once the commander
/// pause is answered; then P1, who owes the priority, receives it.
///
/// Drain-policy measurement (Excludes vs Admits): both policies match this
/// derived board; the executor's probe (c) ran all 12 h3 rows green under
/// Admits, so the rows do not select between them. The reach guard reads only
/// the queued `SpellCast` context.
#[test]
fn h3k_a_cast_trigger_parked_behind_the_pause_is_placed_above_the_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rites_board(db, true, true);
    let yargle = board.yargle;
    let spell = board.spell;
    let artist = board.artist;
    let kaervek = board
        .runner
        .state()
        .objects
        .values()
        .find(|object| object.name == KAERVEK)
        .expect("Kaervek is on the battlefield")
        .id;
    cast_rites_sacrificing(&mut board, yargle);
    let runner = &mut board.runner;
    assert_commander_zone_choice(runner, P1, yargle);
    assert_construction_recipient(runner, P1, "the pause keeps the owed seat");

    // REACH: the cast trigger is parked behind the pause, not merely placed
    // later; nothing of Kaervek's is on the stack yet (CR 117.5).
    assert!(
        !stack_has_trigger_from(runner, kaervek) && !stack_has_trigger_from(runner, artist),
        "no trigger is placed while the state-based-action pause is live"
    );
    assert!(
        parked_cast_context_for(runner, spell),
        "REACH: the spell's cast context is queued unplaced behind the pause"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns the commander");
    answer_placement_prompts(runner, P2);
    assert_priority(runner, P1);
    assert_eq!(construction_recipient(runner), None);

    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        3,
        "spell plus the two placed triggers: {stack:?}"
    );
    assert_eq!(stack[0].id, spell, "Village Rites is at the bottom");
    for observer in [kaervek, artist] {
        assert!(
            stack.iter().skip(1).any(|entry| entry.source_id == observer
                && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })),
            "the observer's trigger sits above the spell"
        );
    }
}

fn pass_until_prompt(runner: &mut GameRunner, is_expected: impl Fn(&WaitingFor) -> bool) {
    for _ in 0..8 {
        let waiting = &runner.state().waiting_for;
        if is_expected(waiting) {
            return;
        }
        assert!(
            matches!(waiting, WaitingFor::Priority { .. }),
            "REACH: unexpected wait before the prompt: {waiting:?}"
        );
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority toward the prompt");
    }
    panic!(
        "REACH: prompt not reached: {:?}",
        runner.state().waiting_for
    );
}

fn assert_p1_departed(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.players[P1.0 as usize].is_eliminated);
    assert_eq!(state.players.iter().filter(|p| !p.is_eliminated).count(), 2);
    assert!(state.game_end.is_none());
}

fn deathmark_board(db: &CardDatabase) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    scenario.add_real_card(P0, "Ivory Mask", Zone::Battlefield, db);
    let deathmark = scenario.add_real_card(P0, "Necron Deathmark", Zone::Hand, db);
    (scenario, deathmark)
}

fn assert_deathmark_first_slot(
    runner: &GameRunner,
    deathmark: ObjectId,
    mill_targets: &[TargetRef],
) -> ObjectId {
    let state = runner.state();
    assert_eq!(state.objects[&deathmark].zone, Zone::Battlefield);
    let WaitingFor::TriggerTargetSelection {
        player,
        source_id,
        target_slots,
        selection,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "REACH: expected Deathmark's trigger prompt: {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, Some(deathmark));
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_eq!(target_slots.len(), 2);
    assert!(target_slots[0].optional);
    assert_eq!(
        selection.current_legal_targets,
        [TargetRef::Object(deathmark)]
    );
    assert!(!target_slots[1].optional);
    let legal = &target_slots[1].legal_targets;
    assert_eq!(legal.len(), mill_targets.len());
    assert!(mill_targets.iter().all(|target| legal.contains(target)));

    let pending = state
        .pending_trigger
        .as_ref()
        .expect("live Deathmark trigger");
    assert_eq!(pending.source_id, deathmark);
    assert_eq!(pending.controller, P0);
    assert!(matches!(
        &pending.trigger_event,
        Some(GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. })
            if *object_id == deathmark
    ));
    let entry = state
        .stack
        .back()
        .expect("in-construction trigger on stack");
    assert_eq!(state.pending_trigger_entry, Some(entry.id));
    assert_eq!(entry.source_id, pending.source_id);
    assert_eq!(entry.controller, pending.controller);
    assert!(matches!(
        &entry.kind,
        StackEntryKind::TriggeredAbility { trigger_event, .. }
            if trigger_event == &pending.trigger_event
    ));
    entry.id
}

fn cast_until_deathmark_prompt(
    runner: &mut GameRunner,
    deathmark: ObjectId,
    mill_targets: &[TargetRef],
) -> ObjectId {
    assert_priority(runner, P0);
    cast_spell(runner, deathmark, CastPaymentMode::Auto);
    pass_until_prompt(runner, |waiting| {
        matches!(waiting, WaitingFor::TriggerTargetSelection { .. })
    });
    assert_deathmark_first_slot(runner, deathmark, mill_targets)
}

/// D1 (base-red discriminator): CR 702.18a + CR 702.11c exclude the two
/// surviving players. CR 601.2c + CR 603.3d remove the trigger despite its
/// optional creature slot.
#[test]
fn deathmark_loses_its_required_player_target_after_departure() {
    let db = shared_card_db().expect("printed Deathmark fixtures");
    let (mut scenario, deathmark) = deathmark_board(db);
    scenario.add_real_card(P2, "Leyline of Sanctity", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let entry = cast_until_deathmark_prompt(&mut runner, deathmark, &[TargetRef::Player(P1)]);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes before either target declaration");

    assert_p1_departed(&runner);
    let state = runner.state();
    assert!(
        state.stack.iter().all(|candidate| candidate.id != entry),
        "CR 603.3d: remove Deathmark's unfinished entry when its required player slot has no legal target"
    );
    assert!(state.pending_trigger_entry.is_none());
    assert!(state.pending_trigger.is_none());
    assert_priority(&runner, P0);
    for player in [P0, P2] {
        assert_eq!(state.library_of(player).len(), 4);
        assert!(state.players[player.0 as usize].graveyard.is_empty());
    }
}

fn decline_creature_and_mill(
    runner: &mut GameRunner,
    entry_id: ObjectId,
    deathmark: ObjectId,
    mill_target: PlayerId,
) {
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("decline Deathmark's optional creature declaration");
    let WaitingFor::TriggerTargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!("REACH: declining the creature must leave the required player prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(selection.selected_slots, [None]);
    assert_eq!(
        selection.current_legal_targets,
        [TargetRef::Player(mill_target)]
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(mill_target)),
        })
        .expect("announce the required mill target");

    let entry = runner
        .state()
        .stack
        .back()
        .expect("completed Deathmark trigger");
    assert_eq!(entry.id, entry_id);
    let ability = entry.ability().expect("Deathmark's on-stack ability");
    assert!(ability.targets.is_empty(), "no creature was declared");
    let mill = ability
        .sub_ability
        .as_ref()
        .expect("the mandatory mill clause");
    assert_eq!(mill.targets, [TargetRef::Player(mill_target)]);
    assert_priority(runner, P0);
    resolve_stack(runner);
    assert_priority(runner, P0);
    // CR 701.17a: the named player mills three and the unchosen creature survives.
    let state = runner.state();
    assert_eq!(state.library_of(mill_target).len(), 1);
    assert_eq!(state.players[mill_target.0 as usize].graveyard.len(), 3);
    assert_eq!(state.objects[&deathmark].zone, Zone::Battlefield);
}

/// D1+ (base-green over-fix guard): CR 601.2c + CR 603.3d + CR 800.4a require
/// the same entry to remain under construction if a legal player still exists.
/// The rebuilt cursor is at slot 0 with both slots present; declining the
/// creature must expose slot 1, where P0 explicitly chooses the remaining player.
#[test]
fn deathmark_rebuilds_its_required_player_slot_after_departure() {
    let db = shared_card_db().expect("printed Deathmark fixtures");
    let (scenario, deathmark) = deathmark_board(db);
    let mut runner = scenario.build();
    let entry = cast_until_deathmark_prompt(
        &mut runner,
        deathmark,
        &[TargetRef::Player(P1), TargetRef::Player(P2)],
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while P2 is still a legal mill target");
    assert_p1_departed(&runner);
    assert_eq!(
        assert_deathmark_first_slot(&runner, deathmark, &[TargetRef::Player(P2)]),
        entry
    );
    decline_creature_and_mill(&mut runner, entry, deathmark, P2);

    // Intact reference: the protected players remain ineligible, so P1 mills.
    let (mut scenario, deathmark) = deathmark_board(db);
    scenario.add_real_card(P2, "Leyline of Sanctity", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let entry = cast_until_deathmark_prompt(&mut runner, deathmark, &[TargetRef::Player(P1)]);
    decline_creature_and_mill(&mut runner, entry, deathmark, P1);
}

fn pillar_board(db: &CardDatabase) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let pillar = scenario.add_real_card(P0, "Pyrostatic Pillar", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    (scenario, pillar, bears)
}

fn assert_pie_target_prompt(runner: &GameRunner, pie: ObjectId, bears: ObjectId) -> &PendingCast {
    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "REACH: expected Pie's target prompt: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P2);
    assert_eq!(pending_cast.object_id, pie);
    assert_eq!(pending_cast.ability.controller, P2);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0].optional);
    assert_eq!(selection.current_legal_targets, [TargetRef::Object(bears)]);
    pending_cast
}

fn assert_p2_spell_entry(entry: &StackEntry, spell: ObjectId) {
    assert_eq!(entry.id, spell);
    assert_eq!(entry.controller, P2);
    assert!(matches!(&entry.kind, StackEntryKind::Spell { .. }));
}

fn assert_pillar_entry(entry: &StackEntry, pillar: ObjectId, spell: ObjectId) {
    assert_eq!(entry.source_id, pillar);
    assert_eq!(entry.controller, P0);
    assert!(
        matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility {
                source_id,
                trigger_event: Some(GameEvent::SpellCast { object_id, controller: P2, .. }),
                ..
            } if *source_id == pillar && *object_id == spell
        ),
        "Pillar entry must be caused by {spell:?}: {entry:?}"
    );
}

/// A1: CR 101.4 + CR 603.3b put P0's Pillar trigger below P2's cascade. When
/// concession completes the hit's cast, CR 608.2g resumes cascade rather than
/// granting P2 priority. CR 117.5 places the new observer before P0 gets the
/// seat under CR 117.3b.
#[test]
fn concession_finishing_a_cascaded_cast_does_not_hand_the_caster_priority() {
    let db = shared_card_db().expect("printed cascade and Pillar fixtures");
    let (mut scenario, pillar, bears) = pillar_board(db);
    for color in [ManaColor::Red, ManaColor::Red, ManaColor::Green] {
        scenario.add_basic_land(P2, color);
    }
    let outburst = scenario.add_real_card(P2, "Violent Outburst", Zone::Hand, db);
    let pie = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Library, db);
    let mut runner = scenario.build();

    assert_priority(&runner, P0);
    pass_to(&mut runner, P2);
    cast_spell(&mut runner, outburst, CastPaymentMode::Auto);
    pass_until_prompt(&mut runner, |waiting| {
        matches!(waiting, WaitingFor::CastOffer { .. })
    });
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P2,
                kind: CastOfferKind::Cascade { hit_card, source_id, .. },
            } if *hit_card == pie && *source_id == outburst
        ),
        "REACH: P2's Outburst offers Pie through cascade"
    );
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        2,
        "REACH: cascade resolved above the first Pillar trigger"
    );
    assert_p2_spell_entry(&stack[0], outburst);
    assert_pillar_entry(&stack[1], pillar, outburst);
    let first_pillar = stack[1].id;

    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the cascade hit without paying its mana cost");
    let pending = assert_pie_target_prompt(&runner, pie, bears);
    assert_eq!(pending.origin_zone, Zone::Exile);
    let permission = pending
        .casting_permission_index
        .expect("Pie retains its elected permission");
    assert!(
        matches!(
            runner.state().objects[&pie].casting_permissions.get(permission.0),
            Some(CastingPermission::ExileWithAltCost {
                granted_to: Some(P2),
                resolution_cleanup: Some(cleanup),
                ..
            }) if cleanup.source_id == outburst && cleanup.exiled_misses.is_empty()
        ),
        "REACH: Pie's elected cast permission still carries Outburst's cascade cleanup"
    );
    assert!(runner.state().resolving_stack_entry.is_some());

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the cascaded cast announces targets");

    assert_p1_departed(&runner);
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        4,
        "Outburst, its observer, Pie, and Pie's observer"
    );
    assert_p2_spell_entry(&stack[0], outburst);
    assert_eq!(stack[1].id, first_pillar);
    assert_pillar_entry(&stack[1], pillar, outburst);
    assert_p2_spell_entry(&stack[2], pie);
    assert_stack_entry_has_no_targets(&runner, pie);
    assert_ne!(stack[3].id, first_pillar);
    assert_pillar_entry(&stack[3], pillar, pie);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert_priority(&runner, P0);
}

/// A2 (ordinary-cast control): CR 117.3c + CR 117.5 hand P2 the seat after
/// placing the one cast observer, because the cast began from P2's priority.
#[test]
fn concession_finishing_an_ordinary_cast_returns_the_caster_priority() {
    let db = shared_card_db().expect("printed Pie and Pillar fixtures");
    let (mut scenario, pillar, bears) = pillar_board(db);
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::White);
    }
    let pie = scenario.add_real_card(P2, "A Good Day to Pie", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_priority(&runner, P0);
    pass_to(&mut runner, P2);
    cast_spell(&mut runner, pie, CastPaymentMode::Auto);
    let pending = assert_pie_target_prompt(&runner, pie, bears);
    assert_eq!(pending.origin_zone, Zone::Hand);
    assert!(pending.casting_permission_index.is_none());
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during the ordinary target declaration");

    assert_p1_departed(&runner);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "Pie and one Pillar cast observer");
    assert_p2_spell_entry(&stack[0], pie);
    assert_stack_entry_has_no_targets(&runner, pie);
    assert_pillar_entry(&stack[1], pillar, pie);
    assert_priority(&runner, P2);
}

fn assert_live_choices(selection: &TargetSelectionProgress, expected: &[TargetRef]) {
    let actual = &selection.current_legal_targets;
    assert_eq!(
        actual.len(),
        expected.len(),
        "wrong legal choices: {actual:?}"
    );
    assert!(
        expected.iter().all(|target| actual.contains(target)),
        "wrong legal choices: {actual:?}"
    );
}

fn announcing_targets(
    runner: &GameRunner,
    source: ObjectId,
    activation: Option<usize>,
) -> (&[TargetSelectionSlot], &TargetSelectionProgress) {
    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected live target announcement for {source:?}, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(pending_cast.object_id, source);
    assert_eq!(pending_cast.ability.controller, P0);
    assert_eq!(pending_cast.activation_ability_index, activation);
    (target_slots, selection)
}

fn answer_target_slot(runner: &mut GameRunner, target: Option<TargetRef>) {
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("answer the live target declaration");
}

fn assert_bulk_targets_refused_unchanged(runner: &mut GameRunner, targets: Vec<TargetRef>) {
    assert_target_action_refused_unchanged(runner, GameAction::SelectTargets { targets });
}

fn assert_target_action_refused_unchanged(runner: &mut GameRunner, action: GameAction) {
    // The action boundary clears the per-action library-knowledge ledger even
    // on refusal. Compare the prompt (including held answers) and affected
    // stack and zone lists, not the whole state.
    let state = runner.state();
    let waiting_for = serde_json::to_value(&state.waiting_for).unwrap();
    let stack = serde_json::to_value(&state.stack).unwrap();
    let battlefield = state.battlefield.clone();
    let graveyards: Vec<_> = state
        .players
        .iter()
        .map(|player| player.graveyard.clone())
        .collect();

    let result = runner.act(action);
    assert!(
        matches!(result, Err(EngineError::InvalidAction(_))),
        "{result:?}"
    );
    let state = runner.state();
    assert_eq!(
        serde_json::to_value(&state.waiting_for).unwrap(),
        waiting_for
    );
    assert_eq!(serde_json::to_value(&state.stack).unwrap(), stack);
    assert_eq!(state.battlefield, battlefield);
    assert!(
        state
            .players
            .iter()
            .map(|player| &player.graveyard)
            .eq(&graveyards),
        "graveyard lists changed"
    );
}

fn concede_p1(runner: &mut GameRunner) {
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during the target announcement");
    assert_p1_departed(runner);
}

fn assert_single_announced_target(
    runner: &GameRunner,
    source: ObjectId,
    target: TargetRef,
) -> &StackEntry {
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "exactly one completed announcement");
    let entry = &stack[0];
    assert_eq!(entry.source_id, source);
    assert_eq!(entry.controller, P0);
    let ability = entry.ability().expect("the completed ability");
    assert_eq!(declared_targets_in_chain(ability), [target]);
    entry
}

fn donatello_player_prompt() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let db = shared_card_db().expect("printed Donatello test card database");
    let mut scenario = three_player_game();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Donatello's Science Lesson", Zone::Hand, db);
    let bears = std::array::from_fn(|_| scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db));
    let mut runner = scenario.build();
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(slots.len(), 4);
    assert!(slots.iter().all(|slot| slot.optional));
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &bears.map(TargetRef::Object));

    answer_target_slot(&mut runner, None);
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(selection.current_slot, 2);
    assert_eq!(selection.selected_slots, [None, None]);
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));
    (runner, spell, bears)
}

fn assert_donatello_draws_only_for_p2(runner: &mut GameRunner, spell: ObjectId) {
    let entry = assert_single_announced_target(runner, spell, TargetRef::Player(P2));
    assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));
    assert_priority(runner, P0);
    let p0_hand = runner.state().players[P0.0 as usize].hand.clone();
    let p2_hand_count = runner.state().players[P2.0 as usize].hand.len();
    let top = *runner
        .state()
        .library_of(P2)
        .front()
        .expect("P2 has a card to draw");

    resolve_stack(runner);
    assert_eq!(runner.state().players[P0.0 as usize].hand, p0_hand);
    assert_eq!(
        runner.state().players[P2.0 as usize].hand.len(),
        p2_hand_count + 1
    );
    assert!(runner.state().players[P2.0 as usize].hand.contains(&top));
    assert_eq!(runner.state().objects[&top].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_priority(runner, P0);
}

/// CR 115.3 + CR 115.6: declining the creature declaration cannot decline
/// the independent player declaration, even when their slot counts coincide.
#[test]
fn n1_donatello_departure_does_not_answer_the_player_declaration() {
    let (mut runner, spell, bears) = donatello_player_prompt();
    concede_p1(&mut runner);
    assert!(bears
        .iter()
        .all(|bear| !runner.state().battlefield.contains(bear)));
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(slots.len(), 2);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &[P0, P2].map(TargetRef::Player));

    answer_target_slot(&mut runner, Some(TargetRef::Player(P2)));
    answer_target_slot(&mut runner, None);
    assert_donatello_draws_only_for_p2(&mut runner, spell);
}

/// CR 601.2c: a player already announced for the second declaration stays
/// announced when both slots of the first declaration disappear.
#[test]
fn n1_donatello_departure_keeps_an_announced_player() {
    let (mut runner, spell, bears) = donatello_player_prompt();
    answer_target_slot(&mut runner, Some(TargetRef::Player(P2)));
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(selection.current_slot, 3);
    assert_eq!(
        selection.selected_slots,
        [None, None, Some(TargetRef::Player(P2))]
    );

    concede_p1(&mut runner);
    assert!(bears
        .iter()
        .all(|bear| !runner.state().battlefield.contains(bear)));
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(slots.len(), 2);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(selection.selected_slots, [Some(TargetRef::Player(P2))]);
    assert_live_choices(selection, &[TargetRef::Player(P0)]);

    answer_target_slot(&mut runner, None);
    assert_donatello_draws_only_for_p2(&mut runner, spell);
}

/// CR 601.2c + CR 800.4a: when P1's Auras leave, the creature declaration
/// gains slots, not targets. P0 owes only the remaining player answer.
#[test]
fn r36_donatello_departure_keeps_the_zero_slot_creature_declaration_closed() {
    let db = shared_card_db().expect("printed Donatello test card database");
    // The shared board supplies synthetic library filler for turn and spell draws.
    let mut scenario = three_player_game();
    for (player, count) in [(P0, 3), (P1, 6)] {
        for _ in 0..count {
            scenario.add_real_card(player, "Island", Zone::Battlefield, db);
        }
    }
    let spell = scenario.add_real_card(P0, "Donatello's Science Lesson", Zone::Hand, db);
    let bears = [(); 2].map(|_| scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db));
    let moons =
        [(); 2].map(|_| scenario.add_real_card(P1, "Imprisoned in the Moon", Zone::Hand, db));
    let mut runner = scenario.build();
    {
        // Start the board setup on P1's main phase so the Auras are cast normally.
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    for (moon, bear) in moons.into_iter().zip(bears) {
        cast_spell(&mut runner, moon, CastPaymentMode::Auto);
        answer_target_slot(&mut runner, Some(TargetRef::Object(bear)));
        resolve_stack(&mut runner);
        assert_eq!(
            runner.state().objects[&moon].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(bear))
        );
    }
    for _ in 0..96 {
        if runner.state().active_player == P0 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]),
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(&[]),
            other => panic!("unexpected prompt before P0's main phase: {other:?}"),
        }
        .expect("advance to P0's main phase");
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_priority(&runner, P0);

    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!((slots.len(), selection.current_slot), (2, 0));
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));
    answer_target_slot(&mut runner, Some(TargetRef::Player(P2)));
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(selection.selected_slots, [Some(TargetRef::Player(P2))]);

    concede_p1(&mut runner);
    assert!(moons
        .iter()
        .all(|moon| !runner.state().battlefield.contains(moon)));
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!((slots.len(), selection.current_slot), (4, 3));
    assert_eq!(
        selection.selected_slots,
        [None, None, Some(TargetRef::Player(P2))]
    );
    for (slot, bear) in slots.iter().take(2).zip(bears) {
        assert!(slot.legal_targets.contains(&TargetRef::Object(bear)));
    }
    assert_live_choices(selection, &[TargetRef::Player(P0)]);
    answer_target_slot(&mut runner, None);
    assert_donatello_draws_only_for_p2(&mut runner, spell);
    assert!(bears
        .iter()
        .all(|bear| !runner.state().objects[bear].tapped));
}

fn donatello_regrowth_prompt(
    creature_owner: PlayerId,
) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let db = shared_card_db().expect("printed Donatello test card database");
    let mut scenario = three_player_game();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Donatello's Science Lesson", Zone::Hand, db);
    let creature = scenario.add_real_card(creature_owner, VICTIM, Zone::Battlefield, db);
    let p2_bears: [ObjectId; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db));
    let moons: [ObjectId; 2] = std::array::from_fn(|_| {
        scenario.add_real_card(P1, "Imprisoned in the Moon", Zone::Hand, db)
    });
    let mut runner = scenario.build();
    {
        // Printed Auras put onto the battlefield attached to legal hosts, as
        // their resolution would leave them.
        let state = runner.state_mut();
        let mut events = Vec::new();
        for (moon, host) in moons.iter().zip(p2_bears) {
            engine::game::zones::move_to_zone(state, *moon, Zone::Battlefield, &mut events);
            engine::game::effects::attach::attach_to(state, *moon, host);
        }
        state.layers_dirty.mark_full();
    }
    cast_spell(&mut runner, spell, CastPaymentMode::Auto);
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(slots.len(), 3, "one creature slot, two player slots");
    assert_live_choices(selection, &[TargetRef::Object(creature)]);
    (runner, spell, creature, p2_bears)
}

fn finish_regrown_donatello_announcement(
    runner: &mut GameRunner,
    spell: ObjectId,
    p2_bears: [ObjectId; 2],
) {
    let (slots, selection) = announcing_targets(runner, spell, None);
    assert_eq!(slots.len(), 4, "two creature slots, two player slots");
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &p2_bears.map(TargetRef::Object));

    answer_target_slot(runner, Some(TargetRef::Object(p2_bears[0])));
    answer_target_slot(runner, None);
    let (_, selection) = announcing_targets(runner, spell, None);
    assert_eq!(
        selection.current_slot, 2,
        "P0 still owes the player choices"
    );
    assert_live_choices(selection, &[P0, P2].map(TargetRef::Player));
    answer_target_slot(runner, Some(TargetRef::Player(P2)));
    answer_target_slot(runner, None);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "the original cast completed");
    assert_eq!(stack[0].source_id, spell);
    assert_priority(runner, P0);
    let p2_hand_count = runner.state().players[P2.0 as usize].hand.len();
    resolve_stack(runner);
    assert!(runner.state().objects[&p2_bears[0]].tapped);
    assert!(!runner.state().objects[&p2_bears[1]].tapped);
    assert_eq!(
        runner.state().players[P2.0 as usize].hand.len(),
        p2_hand_count + 1
    );
    assert_priority(runner, P0);
}

/// CR 800.4a + CR 601.2c: P1's Imprisoned in the Moon Auras make
/// P2's two Grizzly Bears noncreature lands, so only P1's creature is legal.
/// P0 chooses it, then P1's departure makes the Bears creatures again.
/// The creature declaration reopens and P0 can finish the original cast.
#[test]
fn n1_donatello_departure_that_regrows_the_creature_declaration_stays_answerable() {
    let (mut runner, spell, p1_creature, p2_bears) = donatello_regrowth_prompt(P1);
    answer_target_slot(&mut runner, Some(TargetRef::Object(p1_creature)));
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));

    concede_p1(&mut runner);
    assert!(!runner.state().battlefield.contains(&p1_creature));
    finish_regrown_donatello_announcement(&mut runner, spell, p2_bears);
}

fn finish_regrown_donatello_player_declaration(
    runner: &mut GameRunner,
    spell: ObjectId,
    creature: Option<ObjectId>,
) {
    let (slots, selection) = announcing_targets(runner, spell, None);
    assert_eq!(slots.len(), 4, "two creature slots, two player slots");
    assert_eq!(
        selection.current_slot, 2,
        "only the player declaration is owed"
    );
    assert_eq!(
        selection.selected_slots,
        [creature.map(TargetRef::Object), None]
    );
    assert_live_choices(selection, &[P0, P2].map(TargetRef::Player));
    answer_target_slot(runner, Some(TargetRef::Player(P2)));
    answer_target_slot(runner, None);
}

/// CR 601.2c + CR 800.4a: newly eligible creatures do not change the
/// announced count of zero for the creature declaration.
#[test]
fn n1_donatello_departure_keeps_a_declined_creature_declaration_that_regrows() {
    let (mut runner, spell, _, p2_bears) = donatello_regrowth_prompt(P1);
    answer_target_slot(&mut runner, None);
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(selection.selected_slots, [None]);
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));

    concede_p1(&mut runner);
    finish_regrown_donatello_player_declaration(&mut runner, spell, None);
    assert_donatello_draws_only_for_p2(&mut runner, spell);
    assert!(p2_bears
        .iter()
        .all(|bear| !runner.state().objects[bear].tapped));
}

/// CR 601.2c + CR 800.4a: a legal announced creature stays chosen, and the
/// creature declaration does not gain a second target when P1's Auras leave.
#[test]
fn n1_donatello_departure_keeps_a_legal_creature_declaration_that_regrows() {
    let (mut runner, spell, creature, p2_bears) = donatello_regrowth_prompt(P0);
    assert!(!runner.state().objects[&creature].tapped);
    answer_target_slot(&mut runner, Some(TargetRef::Object(creature)));
    let (_, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(
        selection.selected_slots,
        [Some(TargetRef::Object(creature))]
    );
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));

    concede_p1(&mut runner);
    finish_regrown_donatello_player_declaration(&mut runner, spell, Some(creature));
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "the original cast completed");
    assert_eq!(stack[0].source_id, spell);
    assert_eq!(
        declared_targets_in_chain(stack[0].ability().expect("the completed spell")),
        [TargetRef::Object(creature), TargetRef::Player(P2)]
    );
    assert_priority(&runner, P0);

    resolve_stack(&mut runner);
    assert!(runner.state().objects[&creature].tapped);
    assert!(p2_bears
        .iter()
        .all(|bear| !runner.state().objects[bear].tapped));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_priority(&runner, P0);
}

/// CR 601.2c + CR 800.4a: reopening the creature declaration also drops answers
/// from any later declaration that was only partially answered.
#[test]
fn n1_donatello_departure_that_regrows_creature_slots_reasks_a_partial_player_declaration() {
    let (mut runner, spell, p1_creature, p2_bears) = donatello_regrowth_prompt(P1);
    let creature = TargetRef::Object(p1_creature);
    answer_target_slot(&mut runner, Some(creature.clone()));
    answer_target_slot(&mut runner, Some(TargetRef::Player(P2)));
    let (slots, selection) = announcing_targets(&runner, spell, None);
    assert_eq!(slots.len(), 3);
    assert_eq!(selection.current_slot, 2);
    assert_eq!(
        selection.selected_slots,
        [Some(creature), Some(TargetRef::Player(P2))]
    );

    concede_p1(&mut runner);
    finish_regrown_donatello_announcement(&mut runner, spell, p2_bears);
}

#[test]
fn n1_mu_departure_without_capture_keeps_the_live_prefix() {
    let db = shared_card_db().expect("printed Grizzly Bears test card database");
    let mut scenario = three_player_game();
    let mu = scenario.add_real_card(P0, "Mu Yanling, Celestial Wind", Zone::Battlefield, db);
    let own = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let other = scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_mu_loyalty(&mut runner, mu, 4);
    let index = runner.state().objects[&mu]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -3 })))
        .expect("Mu's −3");
    activate_mu_minus_three(&mut runner, mu);
    answer_target_slot(&mut runner, Some(TargetRef::Object(own)));
    let (slots, selection) = announcing_targets(&runner, mu, Some(index));
    assert_eq!(slots[0].legal_targets.len(), 2);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(selection.selected_slots, [Some(TargetRef::Object(own))]);
    assert_live_choices(selection, &[TargetRef::Object(other)]);

    // No-proof control: only the stored list is stale; the live cursor and
    // second-slot options can still be answered.
    let WaitingFor::TargetSelection { target_slots, .. } = &mut runner.state_mut().waiting_for
    else {
        panic!("expected Mu's live target prompt");
    };
    target_slots[0].legal_targets.reverse();
    let (slots, selection) = announcing_targets(&runner, mu, Some(index));
    let kept = (slots.to_vec(), selection.clone());

    concede_p1(&mut runner);
    assert!(runner.state().battlefield.contains(&own));
    assert!(runner.state().battlefield.contains(&other));
    assert_eq!(
        announcing_targets(&runner, mu, Some(index)),
        (kept.0.as_slice(), &kept.1)
    );
    answer_target_slot(&mut runner, None);
    let entry = assert_single_announced_target(&runner, mu, TargetRef::Object(own));
    assert!(matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. }
    ));
    assert_priority(&runner, P0);

    resolve_stack(&mut runner);
    assert_eq!(runner.state().objects[&own].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&other].zone, Zone::Battlefield);
    assert_priority(&runner, P0);
}

fn arsonist_targets(
    runner: &GameRunner,
    arsonist: ObjectId,
) -> (ObjectId, &[TargetSelectionSlot], &TargetSelectionProgress) {
    let state = runner.state();
    let WaitingFor::TriggerTargetSelection {
        player,
        source_id,
        target_slots,
        selection,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected Arsonist's attack trigger prompt, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, Some(arsonist));
    let entry = state
        .stack
        .back()
        .expect("Arsonist trigger under construction");
    assert_eq!(entry.source_id, arsonist);
    assert_eq!(state.pending_trigger_entry, Some(entry.id));
    assert!(target_slots.iter().all(|slot| slot.optional));
    (entry.id, target_slots, selection)
}

/// CR 603.3d + CR 115.6: Arsonist can decline its creature separately from
/// its player, even when a departure leaves just the player declaration.
#[test]
fn n1_volatile_arsonist_departure_does_not_answer_the_trigger_player() {
    let db = shared_card_db().expect("printed Arsonist and Greaves test card database");
    let mut scenario = three_player_game();
    let arsonist = scenario.add_real_card(P0, "Volatile Arsonist", Zone::Battlefield, db);
    let greaves = scenario.add_real_card(P0, "Lightning Greaves", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: greaves,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Equip with Arsonist as the sole legal host");
    assert_single_announced_target(&runner, greaves, TargetRef::Object(arsonist));
    resolve_stack(&mut runner);
    assert_eq!(
        runner.state().objects[&greaves].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(arsonist))
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(arsonist, AttackTarget::Player(P2))])
        .expect("Arsonist attacks P2");
    let (entry, slots, selection) = arsonist_targets(&runner, arsonist);
    assert_eq!(slots.len(), 2);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &[TargetRef::Object(bear)]);
    answer_target_slot(&mut runner, None);
    let (same_entry, _, selection) = arsonist_targets(&runner, arsonist);
    assert_eq!(same_entry, entry);
    assert_eq!(selection.current_slot, 1);
    assert_eq!(selection.selected_slots, [None]);
    assert_live_choices(selection, &[P0, P1, P2].map(TargetRef::Player));

    concede_p1(&mut runner);
    assert!(!runner.state().battlefield.contains(&bear));
    let (same_entry, slots, selection) = arsonist_targets(&runner, arsonist);
    assert_eq!(same_entry, entry);
    assert_eq!(slots.len(), 1);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &[P0, P2].map(TargetRef::Player));

    let (p0_life, p2_life) = (runner.life(P0), runner.life(P2));
    answer_target_slot(&mut runner, Some(TargetRef::Player(P2)));
    assert_eq!(runner.state().pending_trigger_entry, None);
    let finalized = assert_single_announced_target(&runner, arsonist, TargetRef::Player(P2));
    assert_eq!(finalized.id, entry);
    assert!(matches!(
        finalized.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_priority(&runner, P0);
    resolve_stack(&mut runner);
    // This row proves announcement behavior only. Arsonist's exact damage with
    // declined slots is a pre-existing resolution fault outside this change.
    assert!(runner.life(P2) < p2_life);
    assert_eq!(runner.life(P0), p0_life);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(runner.state().stack.is_empty());
    assert_priority(&runner, P0);
}

const NISSA_ORACLE: &str = "[+2]: Untap up to two target creatures and up to two target lands.\n[−3]: Target creature gets +5/+5 until end of turn.\n[−10]: Look at the top ten cards of your library. You may put any number of creature and/or land cards from among them onto the battlefield. Put the rest on the bottom of your library in a random order.";

/// CR 602.2b + CR 601.2c: the +2 activation declares creatures and lands
/// separately even though both instructions untap their chosen targets.
#[test]
fn n1_nissa_departure_does_not_answer_the_land_declaration() {
    let db = shared_card_db().expect("printed Grizzly Bears test card database");
    let mut scenario = three_player_game();
    let nissa = scenario
        .add_planeswalker_from_oracle(P0, "Nissa, Genesis Mage", "Nissa", 5, NISSA_ORACLE)
        .as_legendary()
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            generic: 5,
        })
        .id();
    let bears = [0, 1].map(|_| scenario.add_real_card(P1, VICTIM, Zone::Battlefield, db));
    let lands = [P0, P2].map(|player| scenario.add_basic_land(player, ManaColor::Green));
    let mut runner = scenario.build();
    for land in lands {
        runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    }
    let index = runner.state().objects[&nissa]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: 2 })))
        .expect("Nissa's parsed +2");
    runner
        .act(GameAction::ActivateAbility {
            source_id: nissa,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Nissa's +2");
    let (slots, selection) = announcing_targets(&runner, nissa, Some(index));
    assert_eq!(slots.len(), 4);
    assert!(slots.iter().all(|slot| slot.optional));
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &bears.map(TargetRef::Object));

    answer_target_slot(&mut runner, None);
    let (_, selection) = announcing_targets(&runner, nissa, Some(index));
    assert_eq!(selection.current_slot, 2);
    assert_eq!(selection.selected_slots, [None, None]);
    assert_live_choices(selection, &lands.map(TargetRef::Object));

    concede_p1(&mut runner);
    assert!(bears
        .iter()
        .all(|bear| !runner.state().battlefield.contains(bear)));
    let (slots, selection) = announcing_targets(&runner, nissa, Some(index));
    assert_eq!(slots.len(), 2);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    assert_live_choices(selection, &lands.map(TargetRef::Object));
    assert_eq!(
        runner.state().objects[&nissa].loyalty(Reader::Outside),
        Some(5)
    );

    answer_target_slot(&mut runner, Some(TargetRef::Object(lands[1])));
    answer_target_slot(&mut runner, None);
    let entry = assert_single_announced_target(&runner, nissa, TargetRef::Object(lands[1]));
    assert!(matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. }
    ));
    assert_eq!(
        runner.state().objects[&nissa].loyalty(Reader::Outside),
        Some(7)
    );
    assert_priority(&runner, P0);

    resolve_stack(&mut runner);
    assert!(runner.state().objects[&lands[0]].tapped);
    assert!(!runner.state().objects[&lands[1]].tapped);
    assert_eq!(
        runner.state().objects[&nissa].loyalty(Reader::Outside),
        Some(7)
    );
    assert!(runner.state().stack.is_empty());
    assert_priority(&runner, P0);
}

const R31_FIVE_SEATS: [PlayerId; 5] = [P0, P1, P2, P3, P4];

struct R31Trace {
    runner: GameRunner,
    events: Vec<GameEvent>,
}

impl R31Trace {
    fn new(scenario: GameScenario) -> Self {
        Self {
            runner: scenario.build(),
            events: Vec::new(),
        }
    }

    fn act(&mut self, action: GameAction) {
        let result = self
            .runner
            .act(action)
            .expect("the scripted R31 action is legal at this boundary");
        self.events.extend(result.events);
    }

    fn cast(&mut self, object_id: ObjectId) {
        self.act(GameAction::CastSpell {
            object_id,
            card_id: self.runner.state().objects[&object_id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
    }

    fn pass(&mut self, seats: &[PlayerId]) {
        for &seat in seats {
            assert_priority(&self.runner, seat);
            self.act(GameAction::PassPriority);
        }
    }

    fn concede(&mut self, player_id: PlayerId) {
        self.act(GameAction::Concede { player_id });
        assert!(self.runner.state().players[player_id.0 as usize].is_eliminated);
        assert!(self.runner.state().game_end.is_none());
    }

    fn trigger_on_top(&self, source: ObjectId) -> ObjectId {
        let entry = self
            .runner
            .state()
            .stack
            .last()
            .expect("the trigger is stacked");
        assert_eq!(entry.source_id, source);
        assert_eq!(entry.controller, P0);
        assert!(matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_ne!(entry.id, source);
        entry.id
    }

    fn assert_resolving(&self, trigger: ObjectId) {
        let state = self.runner.state();
        assert_eq!(
            state.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(trigger)
        );
        assert!(state.stack.iter().all(|entry| entry.id != trigger));
        assert!(!matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn assert_drained(&self, stack: &[ObjectId], priority: PlayerId) {
        let state = self.runner.state();
        assert!(state
            .stack
            .iter()
            .map(|entry| entry.id)
            .eq(stack.iter().copied()));
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolution_stack.is_empty());
        assert!(state.pending_resolution_completion.is_none());
        assert_priority(&self.runner, priority);
    }

    fn assert_election(
        &self,
        spell: ObjectId,
        candidates: &[PlayerId],
        group: usize,
        target: CoreType,
    ) -> Option<usize> {
        let WaitingFor::ChooseAnnouncingOpponent {
            player,
            candidates: offered,
            choice_index,
            choice_count,
            target_type,
            pending_cast,
            resume_target_prefix,
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected Offering's {target:?} election, got {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(offered.as_slice(), candidates);
        assert_eq!((*choice_index, *choice_count), (group, 2));
        assert_eq!(*target_type, Some(target));
        assert_eq!(pending_cast.object_id, spell);
        assert_eq!(pending_cast.ability.controller, P0);
        resume_target_prefix
            .as_deref()
            .map(|receipt| receipt.answered_count())
    }

    fn elect(&mut self, opponent: PlayerId) {
        self.act(GameAction::ChooseAnnouncingOpponent { opponent });
    }

    fn assert_proposal(&self, hit: ObjectId, source: ObjectId, trigger: ObjectId, origin: Zone) {
        self.assert_resolving(trigger);
        let state = self.runner.state();
        let pending = state
            .waiting_for
            .pending_cast_ref()
            .expect("the Offering proposal is open");
        assert_eq!(pending.object_id, hit);
        assert_eq!(pending.ability.controller, P0);
        assert_eq!(pending.origin_zone, origin);
        let object = &state.objects[&hit];
        assert_eq!(object.card_id, pending.card_id);
        assert_eq!(object.zone, origin);
        let index = pending
            .casting_permission_index
            .expect("the hit has an elected grant");
        assert!(matches!(
            object.casting_permissions.get(index.0),
            Some(CastingPermission::ExileWithAltCost {
                granted_to: Some(P0),
                resolution_cleanup: Some(cleanup),
                ..
            }) if cleanup.source_id == source
        ));
        let placeholder = state.stack.last().expect("the proposed Offering");
        assert_eq!(
            (
                placeholder.id,
                placeholder.source_id,
                placeholder.controller
            ),
            (hit, hit, P0)
        );
        assert!(matches!(
            placeholder.kind,
            StackEntryKind::Spell {
                ability: None,
                actual_mana_spent: 0,
                ..
            }
        ));
    }

    fn assert_retired_proposal(&self, hit: ObjectId) {
        let state = self.runner.state();
        assert!(state.waiting_for.pending_cast_ref().is_none());
        assert!(state.pending_cast.is_none());
        assert!(state.stack.iter().all(|entry| entry.id != hit));
        assert!(state.objects[&hit].casting_permissions.is_empty());
    }

    fn target_prompt(
        &self,
        spell: ObjectId,
        seat: PlayerId,
        prefix: &[ObjectId],
    ) -> (&[TargetSelectionSlot], &TargetSelectionProgress) {
        let WaitingFor::TargetSelection {
            player,
            pending_cast,
            target_slots,
            selection,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected Offering's target slot, got {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*player, seat);
        assert_eq!(pending_cast.object_id, spell);
        assert_eq!(pending_cast.ability.controller, P0);
        assert_eq!(target_slots.len(), 4);
        assert_eq!(selection.current_slot, prefix.len());
        assert_eq!(selection.selected_slots.len(), prefix.len());
        assert!(selection
            .selected_slots
            .iter()
            .zip(prefix)
            .all(|(selected, &id)| selected.as_ref() == Some(&TargetRef::Object(id))));
        (target_slots, selection)
    }

    fn announce(&mut self, spell: ObjectId, seats: [PlayerId; 4], picks: [ObjectId; 4]) {
        for (slot, (seat, pick)) in seats.into_iter().zip(picks).enumerate() {
            let (slots, selection) = self.target_prompt(spell, seat, &picks[..slot]);
            assert_eq!(slots[slot].chooser.unwrap_or(P0), seat);
            assert!(selection
                .current_legal_targets
                .contains(&TargetRef::Object(pick)));
            assert!(!self.events.iter().any(|event| matches!(
                event, GameEvent::SpellCast { object_id, .. } if *object_id == spell
            )));
            self.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pick)),
            });
        }
        assert_eq!(
            declared_targets_in_chain(
                self.runner
                    .state()
                    .stack
                    .iter()
                    .find(|entry| entry.id == spell)
                    .and_then(StackEntry::ability)
                    .expect("finalized Offering")
            ),
            picks.map(TargetRef::Object)
        );
    }

    fn assert_unannounced(&self, spell: ObjectId) {
        assert!(!self.events.iter().any(|event| match event {
            GameEvent::BecomesTarget { source_id, .. } => *source_id == spell,
            GameEvent::SpellCast { object_id, .. } => *object_id == spell,
            _ => false,
        }));
    }

    fn assert_cast(&self, spell: ObjectId, mana_value: u32, paid: u32) {
        let casts: Vec<_> = self
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::SpellCast {
                    object_id,
                    controller,
                    cast_mana_value,
                    cast_mana_spent,
                    ..
                } if *object_id == spell => Some((*controller, *cast_mana_value, *cast_mana_spent)),
                _ => None,
            })
            .collect();
        assert_eq!(casts, [(P0, Some(mana_value), Some(paid))]);
    }

    fn assert_zone_move(&self, object: ObjectId, origin: Zone, destination: Zone) {
        assert_eq!(
            self.events
                .iter()
                .filter(|event| matches!(
                    event, GameEvent::ZoneChanged { object_id, from: Some(from), to, .. }
                        if *object_id == object && *from == origin && *to == destination
                ))
                .count(),
            1
        );
        assert_eq!(self.runner.state().objects[&object].zone, destination);
    }
}

fn r31_targets(
    scenario: &mut GameScenario,
    db: &CardDatabase,
    second_land_owner: PlayerId,
    bear_owners: [PlayerId; 2],
) -> ([ObjectId; 2], [ObjectId; 2]) {
    let lands = [P2, second_land_owner]
        .map(|owner| scenario.add_real_card(owner, "Evolving Wilds", Zone::Battlefield, db));
    let bears =
        bear_owners.map(|owner| scenario.add_real_card(owner, VICTIM, Zone::Battlefield, db));
    (lands, bears)
}

struct R31Cascade<const N: usize = 2> {
    trace: R31Trace,
    wurm: ObjectId,
    hit: ObjectId,
    sentinel: ObjectId,
    trigger: ObjectId,
    lands: [ObjectId; N],
    bears: [ObjectId; 2],
    offer_event: usize,
}

impl R31Cascade {
    fn open(
        seats: &[PlayerId],
        active: PlayerId,
        second_land_owner: PlayerId,
        bear_owners: [PlayerId; 2],
    ) -> Self {
        Self::open_with_land_owners(seats, active, [P2, second_land_owner], bear_owners)
    }
}

impl<const N: usize> R31Cascade<N> {
    fn open_with_land_owners(
        seats: &[PlayerId],
        active: PlayerId,
        land_owners: [PlayerId; N],
        bear_owners: [PlayerId; 2],
    ) -> Self {
        let db = shared_card_db().expect("printed cascade and Offering fixtures");
        let mut scenario = OfferingAnnouncement::scenario(u8::try_from(seats.len()).unwrap());
        for name in ["Forest", "Forest", "Forest", "Plains", "Plains", "Plains"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        if active != P0 {
            scenario.add_real_card(P0, "Vedalken Orrery", Zone::Battlefield, db);
        }
        let lands = land_owners
            .map(|owner| scenario.add_real_card(owner, "Evolving Wilds", Zone::Battlefield, db));
        let bears =
            bear_owners.map(|owner| scenario.add_real_card(owner, VICTIM, Zone::Battlefield, db));
        let wurm = scenario.add_real_card(P0, "Enlisted Wurm", Zone::Hand, db);
        let hit = scenario.add_real_card(P0, "Volcanic Offering", Zone::Library, db);
        let sentinel = scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let mut trace = R31Trace::new(scenario);
        // Start at P0's ordinary priority window, including when P0 is not active.
        trace.runner.state_mut().active_player = active;
        assert_priority(&trace.runner, P0);
        assert!(trace
            .runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .eq([hit, sentinel]));
        trace.cast(wurm);
        trace.assert_cast(wurm, 6, 6);
        assert_priority(&trace.runner, P0);
        let trigger = trace.trigger_on_top(wurm);
        trace.pass(seats);
        assert!(matches!(
            &trace.runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Cascade { hit_card, exiled_misses, source_mv: 6, source_id },
            } if *hit_card == hit && *source_id == wurm && exiled_misses.is_empty()
        ));
        trace.assert_resolving(trigger);
        assert_eq!(trace.runner.state().objects[&hit].zone, Zone::Exile);
        assert_eq!(trace.runner.state().objects[&wurm].zone, Zone::Stack);
        let offer_event = trace
            .events
            .iter()
            .position(|event| {
                matches!(
                    event, GameEvent::EffectResolved { kind: EffectKind::Cascade, source_id, .. }
                        if *source_id == wurm
                )
            })
            .expect("Wurm's cascade produced the offer");
        trace.act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        });
        trace.assert_proposal(hit, wurm, trigger, Zone::Exile);
        assert_eq!(
            trace.assert_election(hit, &seats[1..], 1, CoreType::Land),
            None
        );
        Self {
            trace,
            wurm,
            hit,
            sentinel,
            trigger,
            lands,
            bears,
            offer_event,
        }
    }

    fn reopen_land_election(&mut self) {
        self.trace.elect(P1);
        assert_eq!(
            self.trace
                .assert_election(self.hit, &[P1, P2, P3, P4], 2, CoreType::Creature),
            None
        );
        self.trace.elect(P1);
        let (slots, selection) = self.trace.target_prompt(self.hit, P0, &[]);
        assert_eq!(slots[1].chooser, Some(P1));
        assert_eq!(slots[3].chooser, Some(P1));
        assert_live_choices(selection, &self.lands.map(TargetRef::Object));

        self.trace.concede(P1);
        assert_eq!(
            self.trace
                .assert_election(self.hit, &[P2, P3, P4], 1, CoreType::Land),
            Some(0)
        );
        self.trace
            .assert_proposal(self.hit, self.wurm, self.trigger, Zone::Exile);
        assert!(self
            .lands
            .iter()
            .all(|land| self.trace.runner.state().battlefield.contains(land)));
        self.trace.assert_unannounced(self.hit);
    }

    fn assert_bottomed(&self, active: PlayerId) {
        self.trace.assert_retired_proposal(self.hit);
        self.trace.assert_drained(&[self.wurm], active);
        let state = self.trace.runner.state();
        assert_eq!(state.objects[&self.wurm].zone, Zone::Stack);
        assert!(state
            .library_of(P0)
            .iter()
            .copied()
            .eq([self.sentinel, self.hit]));
        self.trace
            .assert_zone_move(self.hit, Zone::Exile, Zone::Library);
        self.trace.assert_unannounced(self.hit);
        let tail = &self.trace.events[self.offer_event..];
        let disposal = tail
            .iter()
            .position(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id, from: Some(Zone::Exile), to: Zone::Library, ..
                    } if *object_id == self.hit
                )
            })
            .expect("the hit is bottomed after it was offered");
        assert!(!tail[..disposal]
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })));
        assert!(!tail[disposal..].iter().any(|event| matches!(
            event, GameEvent::PriorityPassed { player_id } if *player_id != active
        )));
        assert!(!tail.iter().any(|event| matches!(
            event, GameEvent::ZoneChanged { object_id, to: Zone::Hand | Zone::Stack, .. }
                if *object_id == self.hit
        )));
    }

    fn resolve_wurm(&mut self, seats: &[PlayerId]) {
        self.trace.pass(seats);
        self.trace
            .assert_zone_move(self.wurm, Zone::Stack, Zone::Battlefield);
        self.trace.assert_drained(&[], seats[0]);
        assert_eq!(
            self.trace
                .events
                .iter()
                .filter(|event| matches!(
                    event, GameEvent::EffectResolved { kind: EffectKind::Cascade, source_id, .. }
                        if *source_id == self.wurm
                ))
                .count(),
            1
        );
    }

    fn finish_offering(
        &mut self,
        seats: &[PlayerId],
        announcers: [PlayerId; 4],
        picks: [ObjectId; 4],
    ) {
        self.trace.announce(self.hit, announcers, picks);
        self.trace.assert_cast(self.hit, 5, 0);
        self.trace.assert_drained(&[self.wurm, self.hit], P0);
        assert_eq!(
            self.trace.runner.state().objects[&self.wurm].zone,
            Zone::Stack
        );
        self.trace.pass(seats);
        self.trace
            .assert_zone_move(self.hit, Zone::Stack, Zone::Graveyard);
        for id in picks {
            let state = self.trace.runner.state();
            let object = &state.objects[&id];
            assert_eq!(object.zone, Zone::Graveyard);
            assert!(state.players[object.owner.0 as usize]
                .graveyard
                .contains(&id));
        }
        self.trace.assert_drained(&[self.wurm], P0);
        self.resolve_wurm(seats);
        self.trace.assert_cast(self.hit, 5, 0);
    }
}

#[test]
fn r31_cascade_replacement_loss() {
    let mut cast = R31Cascade::open(&R31_FIVE_SEATS, P0, P2, [P3, P4]);
    cast.reopen_land_election();
    cast.trace.concede(P2);

    cast.assert_bottomed(P0);
    let state = cast.trace.runner.state();
    for seat in [P0, P3, P4] {
        assert!(!state.players[seat.0 as usize].is_eliminated);
    }
    assert!(state.players[P1.0 as usize].is_eliminated);
    assert!(cast
        .lands
        .iter()
        .all(|land| !state.battlefield.contains(land)));
    for bear in cast.bears {
        assert!(state.battlefield.contains(&bear));
        assert_eq!(state.objects[&bear].damage_marked(Reader::Outside), 0);
    }
    cast.resolve_wurm(&[P0, P3, P4]);
}

#[test]
fn r31_cascade_initial_loss_nonactive() {
    let mut cast = R31Cascade::open(&R31_FIVE_SEATS, P4, P2, [P3, P4]);
    cast.trace.concede(P2);

    cast.assert_bottomed(P4);
    let state = cast.trace.runner.state();
    assert_eq!(state.active_player, P4);
    assert!(cast
        .lands
        .iter()
        .all(|land| !state.battlefield.contains(land)));
    for seat in [P0, P1, P3, P4] {
        assert!(!state.players[seat.0 as usize].is_eliminated);
    }
    cast.resolve_wurm(&[P4, P0, P1, P3]);
}

#[test]
fn r31_cascade_survives() {
    let mut cast = R31Cascade::open(&R31_FIVE_SEATS, P0, P4, [P3, P4]);
    cast.reopen_land_election();
    cast.trace.concede(P2);
    cast.trace
        .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
    assert_eq!(
        cast.trace
            .assert_election(cast.hit, &[P3, P4], 1, CoreType::Land),
        Some(0)
    );
    let [lost_land, surviving_land] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    let battlefield = &cast.trace.runner.state().battlefield;
    assert!(!battlefield.contains(&lost_land));
    assert!(battlefield.contains(&surviving_land));
    assert!(cast
        .trace
        .runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: P2 })
        .is_err());
    assert_eq!(
        cast.trace
            .assert_election(cast.hit, &[P3, P4], 1, CoreType::Land),
        Some(0)
    );

    cast.trace.elect(P3);
    assert_eq!(
        cast.trace
            .assert_election(cast.hit, &[P3, P4], 2, CoreType::Creature),
        Some(0)
    );
    cast.trace.elect(P4);
    cast.trace
        .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
    cast.finish_offering(
        &[P0, P3, P4],
        [P0, P3, P0, P4],
        [surviving_land, surviving_land, bear_p3, bear_p4],
    );
}

#[test]
fn r31_cascade_singleton() {
    let mut cast = R31Cascade::open(&[P0, P1, P2], P0, P2, [P2, P2]);
    cast.trace.elect(P1);
    assert_eq!(
        cast.trace
            .assert_election(cast.hit, &[P1, P2], 2, CoreType::Creature),
        None
    );
    cast.trace.concede(P1);

    cast.trace
        .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
    let (slots, selection) = cast.trace.target_prompt(cast.hit, P0, &[]);
    assert_eq!(slots[1].chooser, Some(P2));
    assert_eq!(slots[3].chooser, Some(P2));
    assert_live_choices(selection, &cast.lands.map(TargetRef::Object));
    let [land_a, land_b] = cast.lands;
    let [bear_a, bear_b] = cast.bears;
    cast.finish_offering(
        &[P0, P2],
        [P0, P2, P0, P2],
        [land_a, land_b, bear_a, bear_b],
    );
}

#[test]
fn r31_discover_distinct_disposition() {
    let db = shared_card_db().expect("printed Discover and Offering fixtures");
    let mut scenario = OfferingAnnouncement::scenario(5);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let (lands, _) = r31_targets(&mut scenario, db, P2, [P3, P4]);
    let carnosaur = scenario.add_real_card(P0, "Trumpeting Carnosaur", Zone::Hand, db);
    let hit = scenario.add_real_card(P0, "Volcanic Offering", Zone::Library, db);
    let mut trace = R31Trace::new(scenario);
    trace.cast(carnosaur);
    trace.assert_cast(carnosaur, 6, 6);
    trace.pass(&R31_FIVE_SEATS);
    trace.assert_zone_move(carnosaur, Zone::Stack, Zone::Battlefield);
    let trigger = trace.trigger_on_top(carnosaur);
    trace.pass(&R31_FIVE_SEATS);
    assert!(matches!(
        &trace.runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Discover { hit_card, exiled_misses, discover_value: 5, source_id },
        } if *hit_card == hit && *source_id == carnosaur && exiled_misses.is_empty()
    ));
    trace.assert_resolving(trigger);
    assert_eq!(trace.runner.state().objects[&hit].zone, Zone::Exile);
    trace.act(GameAction::DiscoverChoice {
        choice: CastChoice::Cast,
    });
    assert_eq!(
        trace.assert_election(hit, &[P1, P2, P3, P4], 1, CoreType::Land),
        None
    );
    trace.assert_proposal(hit, carnosaur, trigger, Zone::Exile);
    trace.concede(P2);

    trace.assert_retired_proposal(hit);
    trace.assert_drained(&[], P0);
    trace.assert_zone_move(hit, Zone::Exile, Zone::Hand);
    trace.assert_unannounced(hit);
    let state = trace.runner.state();
    assert!(state.players[P0.0 as usize].hand.contains(&hit));
    assert!(!state.library_of(P0).contains(&hit));
    assert!(state.battlefield.contains(&carnosaur));
    assert!(lands.iter().all(|land| !state.battlefield.contains(land)));
    trace.pass(&[P0]);
    assert_priority(&trace.runner, P1);
}

#[test]
fn r31_ripple_pause() {
    let db = shared_card_db().expect("printed Ripple and Offering fixtures");
    let mut scenario = OfferingAnnouncement::scenario(5);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Thrumming Stone", Zone::Battlefield, db);
    let ([land_a, land_b], [bear_p3, bear_p4]) = r31_targets(&mut scenario, db, P2, [P3, P4]);
    let original = scenario.add_real_card(P0, "Volcanic Offering", Zone::Hand, db);
    let hit = scenario.add_real_card(P0, "Volcanic Offering", Zone::Library, db);
    let misses = ["Forest", "Plains", "Mountain"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db));
    let sentinel = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut trace = R31Trace::new(scenario);
    trace.cast(original);
    assert_eq!(
        trace.assert_election(original, &[P1, P2, P3, P4], 1, CoreType::Land),
        None
    );
    trace.elect(P1);
    assert_eq!(
        trace.assert_election(original, &[P1, P2, P3, P4], 2, CoreType::Creature),
        None
    );
    trace.elect(P4);
    trace.announce(
        original,
        [P0, P1, P0, P4],
        [land_a, land_b, bear_p3, bear_p4],
    );
    trace.assert_cast(original, 5, 5);
    let trigger = trace.trigger_on_top(original);
    trace.pass(&R31_FIVE_SEATS);
    assert!(matches!(
        trace.runner.state().waiting_for,
        WaitingFor::RippleRevealChoice { player: P0, source_id, count: 4 } if source_id == original
    ));
    trace.assert_resolving(trigger);
    trace.act(GameAction::RippleChoice {
        choice: CastChoice::Cast,
    });
    assert!(matches!(
        &trace.runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Ripple { hit_card, remaining_hits, revealed_misses, source_id },
        } if *hit_card == hit && *source_id == original && remaining_hits.is_empty()
            && revealed_misses.as_slice() == misses
    ));
    trace.act(GameAction::RippleChoice {
        choice: CastChoice::Cast,
    });
    assert_eq!(
        trace.assert_election(hit, &[P1, P2, P3, P4], 1, CoreType::Land),
        None
    );
    trace.assert_proposal(hit, original, trigger, Zone::Library);
    trace.concede(P2);

    let WaitingFor::RippleBottomOrder {
        player,
        source_id,
        cards,
        final_cast,
    } = &trace.runner.state().waiting_for
    else {
        panic!(
            "the reversed Ripple cast must leave its bottom-order prompt: {:?}",
            trace.runner.state().waiting_for
        );
    };
    assert_eq!((*player, *source_id, *final_cast), (P0, original, None));
    let [miss_a, miss_b, miss_c] = misses;
    assert_eq!(cards.as_slice(), [miss_a, miss_b, miss_c, hit]);
    trace.assert_resolving(trigger);
    trace.assert_retired_proposal(hit);
    trace.assert_unannounced(hit);
    assert_eq!(trace.runner.state().stack.len(), 1);
    assert_eq!(trace.runner.state().stack[0].id, original);
    assert_eq!(trace.runner.state().objects[&original].zone, Zone::Stack);

    let order = [miss_b, hit, miss_c, miss_a];
    trace.act(GameAction::SelectCards {
        cards: order.to_vec(),
    });
    trace.assert_drained(&[original], P0);
    assert!(trace
        .runner
        .state()
        .library_of(P0)
        .iter()
        .copied()
        .eq([sentinel].into_iter().chain(order)));
    let survivors = [P0, P1, P3, P4];
    trace.pass(&survivors);
    trace.assert_drained(&[], P0);
    trace.assert_cast(original, 5, 5);
    trace.assert_zone_move(original, Zone::Stack, Zone::Graveyard);
    trace.assert_unannounced(hit);
    for bear in [bear_p3, bear_p4] {
        assert!(trace.events.iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt {
                source_id, target: TargetRef::Object(target), amount: 7, ..
            } if *source_id == original && *target == bear
        )));
        trace.assert_zone_move(bear, Zone::Battlefield, Zone::Graveyard);
    }
    for land in [land_a, land_b] {
        assert!(!trace.runner.state().battlefield.contains(&land));
        assert!(!trace.events.iter().any(|event| matches!(
            event, GameEvent::ZoneChanged { object_id, to: Zone::Graveyard, .. } if *object_id == land
        )));
    }
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| matches!(
                event, GameEvent::EffectResolved { kind: EffectKind::Ripple, source_id, .. }
                    if *source_id == original
            ))
            .count(),
        1
    );
}

fn r33_offering_with_lands_answered(
    scenario: GameScenario,
    creature_announcer: PlayerId,
) -> OfferingAnnouncement {
    let mut cast = OfferingAnnouncement::at_initial_election(scenario, P1, [P3, P4], [P3, P4]);
    let [_, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    let opponents = &[P1, P2, P3, P4];
    cast.elect(opponents, 1, CoreType::Land, P1);
    cast.elect(opponents, 2, CoreType::Creature, creature_announcer);
    cast.choose(0, P0, cast.first_land);
    cast.choose(1, P1, land_p4);
    let (slots, selection) = cast.assert_target_prompt(2, P0, bear_p3);
    assert_eq!(
        selection.selected_slots,
        [cast.first_land, land_p4].map(|id| Some(TargetRef::Object(id)))
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(bear_p4)));
    assert_eq!(slots[3].chooser, Some(creature_announcer));
    r30_assert_owned_reversal(&cast);
    cast
}

fn r33_assert_offering_nominees<const N: usize>(
    cast: &OfferingAnnouncement<N>,
    expected: [Option<PlayerId>; 2],
) {
    let pending = cast.runner.state().waiting_for.pending_cast_ref().unwrap();
    let mut next = Some(pending.ability.as_ref());
    let mut nominees = Vec::new();
    while let Some(ability) = next {
        if matches!(
            ability.target_chooser,
            Some(engine::types::ability::TargetFilter::Opponent)
        ) {
            nominees.push(ability.context.announcing_opponent);
        }
        next = ability.sub_ability.as_deref();
    }
    assert_eq!(nominees, expected);
}

fn r33_concede_with_live_land_repair() -> OfferingAnnouncement {
    let mut cast = r33_offering_with_lands_answered(OfferingAnnouncement::scenario(5), P2);
    let [land_p3, land_p4] = cast.lands;
    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    let (slots, selection) = cast.assert_target_prompt(0, P0, land_p3);
    assert_live_choices(selection, &cast.lands.map(TargetRef::Object));
    assert_eq!(slots[3].chooser, Some(P2));
    let [held] = selection
        .repair
        .as_deref()
        .expect("the completed land declaration is held")
    else {
        panic!("only the second land is held");
    };
    assert_eq!(held.position, 1);
    assert_eq!(held.target, Some(TargetRef::Object(land_p4)));
    let battlefield = &cast.runner.state().battlefield;
    assert!(!battlefield.contains(&cast.first_land));
    assert!(cast
        .lands
        .into_iter()
        .chain(cast.bears)
        .all(|id| battlefield.contains(&id)));
    r30_assert_owned_reversal(&cast);
    cast
}

#[test]
fn r33_offering_repairs_first_land_without_replacing_completed_announcer() {
    let mut cast = r33_concede_with_live_land_repair();
    let [land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    let mut invalid = cast.runner.state().clone();
    let WaitingFor::TargetSelection { selection, .. } = &mut invalid.waiting_for else {
        unreachable!("the public actions reached a live target repair");
    };
    selection.repair.as_mut().unwrap()[0].position = selection.current_slot;
    assert!(matches!(
        restore_announcement_snapshot(invalid),
        Err(PersistedRestoreError::RehydrationFailed(_))
    ));

    let mut snapshot = cast.runner.state().clone();
    let WaitingFor::TargetSelection { selection, .. } = &mut snapshot.waiting_for else {
        unreachable!("the public actions reached a live target repair");
    };
    selection.current_legal_targets.clear();
    cast.runner = GameRunner::from_state(
        restore_announcement_snapshot(snapshot).expect("restore re-derives the live offer"),
    );
    cast.choose(0, P0, land_p3);
    cast.assert_target_prefix(P0, bear_p3, &[land_p3, land_p4]);
    cast.finish(2, [P1, P2], [land_p3, land_p4, bear_p3, bear_p4]);
}

#[test]
fn r33_offering_rebuilds_a_live_cursor_zero_repair_on_second_departure() {
    for leaver in [P3, P4] {
        let mut cast = r33_concede_with_live_land_repair();
        let [land_p3, land_p4] = cast.lands;
        let [bear_p3, bear_p4] = cast.bears;
        let events = cast.concede(leaver);
        cast.assert_no_announcement_events(&events);
        let battlefield = &cast.runner.state().battlefield;
        if leaver == P3 {
            assert!(!battlefield.contains(&land_p3) && !battlefield.contains(&bear_p3));
            assert!(battlefield.contains(&land_p4) && battlefield.contains(&bear_p4));
            let (_, selection) = cast.assert_target_prompt(0, P0, land_p4);
            assert_live_choices(selection, &[TargetRef::Object(land_p4)]);
            cast.choose(0, P0, land_p4);
            cast.assert_target_prefix(P0, bear_p4, &[land_p4, land_p4]);
            cast.finish(2, [P1, P2], [land_p4, land_p4, bear_p4, bear_p4]);
        } else {
            assert!(!battlefield.contains(&land_p4) && !battlefield.contains(&bear_p4));
            assert!(battlefield.contains(&land_p3) && battlefield.contains(&bear_p3));
            cast.assert_election(&[P2, P3], 1, CoreType::Land);
            r33_assert_offering_nominees(&cast, [None, Some(P2)]);
            cast.elect(&[P2, P3], 1, CoreType::Land, P3);
            cast.finish(0, [P3, P2], [land_p3, land_p3, bear_p3, bear_p3]);
        }
    }
}

#[test]
fn r33_offering_parks_completed_land_across_needed_creature_ballot() {
    for lose_held_land in [false, true] {
        let mut cast = r33_offering_with_lands_answered(OfferingAnnouncement::scenario(5), P1);
        let [land_p3, land_p4] = cast.lands;
        let [bear_p3, bear_p4] = cast.bears;
        let events = cast.concede(P1);
        cast.assert_no_announcement_events(&events);
        cast.assert_election(&[P2, P3, P4], 2, CoreType::Creature);
        r33_assert_offering_nominees(&cast, [Some(P1), None]);
        let WaitingFor::ChooseAnnouncingOpponent {
            resume_target_prefix: Some(receipt),
            ..
        } = &cast.runner.state().waiting_for
        else {
            panic!("expected the parked land receipt")
        };
        assert_eq!(receipt.answered_count(), 1);
        if lose_held_land {
            let events = cast.concede(P4);
            cast.assert_no_announcement_events(&events);
            cast.assert_election(&[P2, P3], 2, CoreType::Creature);
            assert!(!cast.runner.state().battlefield.contains(&land_p4));
            cast.elect(&[P2, P3], 2, CoreType::Creature, P2);
            cast.assert_election(&[P2, P3], 1, CoreType::Land);
            r33_assert_offering_nominees(&cast, [None, Some(P2)]);
            cast.elect(&[P2, P3], 1, CoreType::Land, P3);
            cast.finish(0, [P3, P2], [land_p3, land_p3, bear_p3, bear_p3]);
        } else {
            let mut invalid = cast.runner.state().clone();
            let WaitingFor::ChooseAnnouncingOpponent {
                resume_target_prefix: Some(receipt),
                ..
            } = &mut invalid.waiting_for
            else {
                unreachable!("the public actions parked a land answer");
            };
            let mut wire = serde_json::to_value(&*receipt).unwrap();
            let out_of_bounds = wire["specs"].as_array().unwrap().len();
            wire["answers"][0]["position"] = serde_json::json!(out_of_bounds);
            *receipt = serde_json::from_value(wire).expect("malformed positions still decode");
            assert!(matches!(
                restore_announcement_snapshot(invalid),
                Err(PersistedRestoreError::RehydrationFailed(_))
            ));

            cast.runner = save_and_restore(&cast.runner);
            cast.elect(&[P2, P3, P4], 2, CoreType::Creature, P2);
            cast.choose(0, P0, land_p3);
            cast.assert_target_prefix(P0, bear_p3, &[land_p3, land_p4]);
            cast.finish(2, [P1, P2], [land_p3, land_p4, bear_p3, bear_p4]);
        }
    }
}

fn r33_singleton_offering(annex: bool) -> (OfferingAnnouncement<1>, ObjectId) {
    let db = shared_card_db().expect("printed Annex and Offering fixtures");
    let mut scenario = OfferingAnnouncement::scenario(3);
    let land_p2 = scenario.add_real_card(P2, "Evolving Wilds", Zone::Battlefield, db);
    // Add both Auras while their host is the only land on the battlefield.
    if annex {
        scenario.add_real_card(P0, "Annex", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Annex", Zone::Battlefield, db);
    }
    let mut cast = OfferingAnnouncement::at_initial_election(scenario, P1, [P2], [P2, P2]);
    assert_eq!(cast.runner.state().objects[&land_p2].owner, P2);
    assert_eq!(
        cast.runner.state().objects[&land_p2].controller,
        if annex { P1 } else { P2 }
    );
    cast.elect(&[P1, P2], 1, CoreType::Land, P1);
    cast.elect(&[P1, P2], 2, CoreType::Creature, P2);
    cast.choose(0, P0, cast.first_land);
    cast.choose(1, P1, land_p2);
    cast.assert_target_prefix(P0, cast.bears[0], &[cast.first_land, land_p2]);
    r33_assert_offering_nominees(&cast, [Some(P1), Some(P2)]);
    (cast, land_p2)
}

#[test]
fn r33_offering_keeps_the_sole_opponents_land_answer_without_restamping() {
    let (mut cast, second_land) = r33_singleton_offering(false);
    let [third_land] = cast.lands;
    let [bear_a, bear_b] = cast.bears;
    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    cast.assert_target_prompt(0, P0, third_land);
    r33_assert_offering_nominees(&cast, [Some(P1), Some(P2)]);
    cast.choose(0, P0, third_land);
    cast.assert_target_prefix(P0, bear_a, &[third_land, second_land]);
    cast.finish(2, [P1, P2], [third_land, second_land, bear_a, bear_b]);
}

#[test]
fn r33_offering_restamps_an_owed_land_to_the_sole_opponent() {
    let (mut cast, second_land) = r33_singleton_offering(true);
    let [third_land] = cast.lands;
    let [bear_a, bear_b] = cast.bears;
    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    let land = &cast.runner.state().objects[&second_land];
    assert_eq!((land.zone, land.controller), (Zone::Battlefield, P0));
    let (_, selection) = cast.assert_target_prompt(0, P0, third_land);
    assert_live_choices(selection, &[TargetRef::Object(third_land)]);
    r33_assert_offering_nominees(&cast, [Some(P2), Some(P2)]);
    cast.choose(0, P0, third_land);
    cast.assert_target_prefix(P2, third_land, &[third_land]);
    cast.finish(1, [P2, P2], [third_land, third_land, bear_a, bear_b]);
    assert_eq!(
        cast.runner.state().objects[&second_land].zone,
        Zone::Battlefield
    );
}

#[test]
fn r33_offering_drops_a_surviving_bear_that_returns_to_the_caster() {
    let db = shared_card_db().expect("printed Control Magic fixture");
    let mut scenario = OfferingAnnouncement::scenario(5);
    let returned = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    scenario.add_real_card(P1, "Control Magic", Zone::Battlefield, db);
    let mut cast = r33_offering_with_lands_answered(scenario, P2);
    let [land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    let bear = &cast.runner.state().objects[&returned];
    assert_eq!((bear.owner, bear.controller), (P0, P1));
    cast.choose(2, P0, returned);
    cast.assert_target_prefix(P2, bear_p4, &[cast.first_land, land_p4, returned]);
    let events = cast.concede(P1);
    cast.assert_no_announcement_events(&events);
    let bear = &cast.runner.state().objects[&returned];
    assert_eq!((bear.zone, bear.controller), (Zone::Battlefield, P0));
    cast.choose(0, P0, land_p3);
    let (_, selection) = cast.assert_target_prompt(2, P0, bear_p3);
    assert_eq!(
        selection.selected_slots,
        [land_p3, land_p4].map(|id| Some(TargetRef::Object(id)))
    );
    assert_live_choices(selection, &cast.bears.map(TargetRef::Object));
    cast.finish(2, [P1, P2], [land_p3, land_p4, bear_p3, bear_p4]);
    let bear = &cast.runner.state().objects[&returned];
    assert_eq!(
        (bear.zone, bear.damage_marked(Reader::Outside)),
        (Zone::Battlefield, 0)
    );
}

#[test]
fn r33_repeated_fiery_confluence_mode_retains_its_second_artifact() {
    let db = shared_card_db().expect("printed Fiery Confluence fixtures");
    let mut scenario = OfferingAnnouncement::scenario(5);
    let mountains = [0; 4].map(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
    let [a1, a2, a3, a4] = [P1, P2, P3, P4]
        .map(|owner| scenario.add_real_card(owner, "Sol Ring", Zone::Battlefield, db));
    let unselected = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, VICTIM, Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Fiery Confluence", Zone::Hand, db);
    let mut trace = R31Trace::new(scenario);
    let life: Vec<_> = trace
        .runner
        .state()
        .players
        .iter()
        .map(|player| player.life)
        .collect();
    trace.cast(spell);
    assert!(matches!(
        &trace.runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P0, .. }
    ));
    trace.act(GameAction::SelectModes {
        indices: vec![2, 2, 2],
    });
    for (index, artifact) in [a1, a4].into_iter().enumerate() {
        let (slots, selection) = announcing_targets(&trace.runner, spell, None);
        assert_eq!((slots.len(), selection.current_slot), (3, index));
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(artifact)));
        trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(artifact)),
        });
    }
    let (_, selection) = announcing_targets(&trace.runner, spell, None);
    assert_eq!(selection.current_slot, 2);
    assert_eq!(
        selection.selected_slots,
        [a1, a4].map(|id| Some(TargetRef::Object(id)))
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(a3)));
    trace.assert_unannounced(spell);
    assert!(mountains
        .iter()
        .all(|id| !trace.runner.state().objects[id].tapped));
    trace.concede(P1);
    assert!(!trace.runner.state().battlefield.contains(&a1));
    trace.assert_unannounced(spell);
    let (_, selection) = announcing_targets(&trace.runner, spell, None);
    assert_eq!(selection.current_slot, 0);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(a2)));
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(a2)),
    });
    let (_, selection) = announcing_targets(&trace.runner, spell, None);
    assert_eq!(selection.current_slot, 2);
    assert_eq!(
        selection.selected_slots,
        [a2, a4].map(|id| Some(TargetRef::Object(id)))
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(a3)));
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(a3)),
    });
    trace.assert_cast(spell, 4, 4);
    trace.assert_drained(&[spell], P0);
    let entry = trace.runner.state().stack.back().unwrap();
    assert_eq!(
        declared_targets_in_chain(entry.ability().unwrap()),
        [a2, a4, a3].map(TargetRef::Object)
    );
    trace.pass(&[P0, P2, P3, P4]);
    trace.assert_drained(&[], P0);
    assert!(!trace.events.iter().any(|event| matches!(
        event, GameEvent::DamageDealt { source_id, .. } if *source_id == spell
    )));
    for artifact in [a2, a4, a3] {
        trace.assert_zone_move(artifact, Zone::Battlefield, Zone::Graveyard);
    }
    for survivor in [unselected, bear] {
        assert!(trace.runner.state().battlefield.contains(&survivor));
    }
    for player in [P0, P2, P3, P4] {
        assert_eq!(
            trace.runner.state().players[player.0 as usize].life,
            life[player.0 as usize]
        );
    }
}

fn r33_activate(trace: &mut R31Trace, source_id: ObjectId) {
    trace.act(GameAction::ActivateAbility {
        source_id,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
}

fn r33_assert_one_sacrificial_activation(
    trace: &R31Trace,
    source: ObjectId,
    targets: &[TargetRef],
) {
    let stack = &trace.runner.state().stack;
    assert_eq!(stack.len(), 1);
    let entry = stack.back().unwrap();
    assert_eq!((entry.source_id, entry.controller), (source, P0));
    assert!(matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. }
    ));
    assert_eq!(declared_targets_in_chain(entry.ability().unwrap()), targets);
    assert_eq!(trace.events.iter().filter(|event| matches!(
        event, GameEvent::AbilityActivated { source_id, player_id: P0, .. } if *source_id == source
    )).count(), 1);
    assert_eq!(trace.events.iter().filter(|event| matches!(
        event, GameEvent::PermanentSacrificed { object_id, player_id: P0, .. } if *object_id == source
    )).count(), 1);
    trace.assert_drained(&[entry.id], P0);
}

/// CR 602.2b + CR 601.2c: a fresh bulk list cannot replace the creature
/// decline, whether it is parked or already consumed into the prefix.
#[test]
fn r33_boom_box_consumes_its_held_creature_decline_after_departure() {
    let db = shared_card_db().expect("printed Boom Box fixtures");
    for pick_artifact in [true, false] {
        let mut scenario = three_player_game();
        let mountains =
            [0; 6].map(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
        let boom = scenario.add_real_card(P0, "Boom Box", Zone::Battlefield, db);
        let [a1, a2] =
            [P1, P2].map(|owner| scenario.add_real_card(owner, "Sol Ring", Zone::Battlefield, db));
        let bear = scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db);
        let land = scenario.add_real_card(P2, "Evolving Wilds", Zone::Battlefield, db);
        let mut trace = R31Trace::new(scenario);
        r33_activate(&mut trace, boom);
        let (slots, selection) = announcing_targets(&trace.runner, boom, Some(0));
        assert_eq!((slots.len(), selection.current_slot), (3, 0));
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(a1)));
        trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(a1)),
        });
        let (slots, selection) = announcing_targets(&trace.runner, boom, Some(0));
        assert_eq!(selection.current_slot, 1);
        assert!(slots[1].optional);
        assert_live_choices(selection, &[TargetRef::Object(bear)]);
        trace.act(GameAction::ChooseTarget { target: None });
        let (_, selection) = announcing_targets(&trace.runner, boom, Some(0));
        assert_eq!(selection.current_slot, 2);
        assert_eq!(
            selection.selected_slots,
            [Some(TargetRef::Object(a1)), None]
        );
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(land)));
        assert!(trace.runner.state().stack.is_empty());
        assert!(!trace.runner.state().objects[&boom].tapped);
        assert!(mountains
            .iter()
            .all(|id| !trace.runner.state().objects[id].tapped));

        trace.concede(P1);
        let battlefield = &trace.runner.state().battlefield;
        assert!(!battlefield.contains(&a1));
        assert!([a2, bear, land, boom]
            .iter()
            .all(|id| battlefield.contains(id)));
        if pick_artifact {
            let mut snapshot = trace.runner.state().clone();
            let restored = save_and_restore(&trace.runner);
            let (_, selection) = announcing_targets(&restored, boom, Some(0));
            assert!(
                selection.repair.is_some(),
                "restore keeps the creature decline"
            );

            let mut stale = snapshot.clone();
            let WaitingFor::TargetSelection { pending_cast, .. } = &mut stale.waiting_for else {
                unreachable!("the public actions reached a live activation repair");
            };
            // The proposed object still exists, but it is not the ability's source.
            pending_cast.object_id = a2;
            assert_stale_announcement_repair_rejected(stale);

            let WaitingFor::TargetSelection { selection, .. } = &mut snapshot.waiting_for else {
                panic!("expected the live Boom Box repair");
            };
            assert!(selection.repair.is_some(), "the creature decline is parked");
            selection.current_legal_targets.clear();
            trace.runner = GameRunner::from_state(
                restore_announcement_snapshot(snapshot).expect("restore the activation offer"),
            );
        }
        let (slots, selection) = announcing_targets(&trace.runner, boom, Some(0));
        assert_eq!(selection.current_slot, 0);
        assert!(
            slots[0].optional
                && selection
                    .current_legal_targets
                    .contains(&TargetRef::Object(a2))
        );
        assert!(slots[1].legal_targets.contains(&TargetRef::Object(bear)));
        assert!(selection.repair.is_some(), "the creature decline is parked");
        let bulk_targets = [a2, bear, land].map(TargetRef::Object).to_vec();
        assert_bulk_targets_refused_unchanged(&mut trace.runner, bulk_targets.clone());
        let artifact = pick_artifact.then_some(TargetRef::Object(a2));
        trace.act(GameAction::ChooseTarget {
            target: artifact.clone(),
        });
        let (_, selection) = announcing_targets(&trace.runner, boom, Some(0));
        assert_eq!(
            selection.current_slot, 2,
            "do not re-ask the explicit creature decline"
        );
        assert_eq!(selection.selected_slots, [artifact.clone(), None]);
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(land)));
        assert!(
            selection.repair.is_none(),
            "the decline is now in the prefix"
        );
        assert_bulk_targets_refused_unchanged(&mut trace.runner, bulk_targets);
        trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land)),
        });
        let targets: Vec<_> = artifact
            .into_iter()
            .chain([TargetRef::Object(land)])
            .collect();
        r33_assert_one_sacrificial_activation(&trace, boom, &targets);
        assert!(mountains
            .iter()
            .all(|id| trace.runner.state().objects[id].tapped));
        trace.pass(&[P0, P2]);
        trace.assert_drained(&[], P0);
        trace.assert_zone_move(land, Zone::Battlefield, Zone::Graveyard);
        assert_eq!(
            trace.runner.state().objects[&a2].zone,
            if pick_artifact {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert!(trace.runner.state().battlefield.contains(&bear));
    }
}

#[test]
fn r33_mogg_mob_reasks_a_later_slot_in_the_same_declaration() {
    let db = shared_card_db().expect("printed Mogg Mob fixture");
    let mut scenario = four_player_game();
    let mob = scenario.add_real_card(P0, "Mogg Mob", Zone::Battlefield, db);
    let mut trace = R31Trace::new(scenario);
    let life_p2 = trace.runner.state().players[2].life;
    let life_p3 = trace.runner.state().players[3].life;
    r33_activate(&mut trace, mob);
    for (slot, player) in [P1, P3].into_iter().enumerate() {
        let (slots, selection) = announcing_targets(&trace.runner, mob, Some(0));
        assert_eq!((slots.len(), selection.current_slot), (3, slot));
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Player(player)));
        trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        });
    }
    let (_, selection) = announcing_targets(&trace.runner, mob, Some(0));
    assert_eq!(selection.current_slot, 2);
    assert_eq!(
        selection.selected_slots,
        [P1, P3].map(|player| Some(TargetRef::Player(player)))
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Player(P2)));
    assert!(trace.runner.state().battlefield.contains(&mob));
    assert!(trace.runner.state().stack.is_empty());
    trace.concede(P1);
    let (_, selection) = announcing_targets(&trace.runner, mob, Some(0));
    assert_eq!(selection.current_slot, 0);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Player(P3)));
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Player(P2)));
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P2)),
    });
    let (slots, selection) = announcing_targets(&trace.runner, mob, Some(0));
    assert_eq!(
        selection.current_slot, 1,
        "the reopened declaration cannot hold its later slot"
    );
    assert_eq!(selection.selected_slots, [Some(TargetRef::Player(P2))]);
    assert!(
        slots[1].optional
            && selection
                .current_legal_targets
                .contains(&TargetRef::Player(P3))
    );
    trace.act(GameAction::ChooseTarget { target: None });
    assert!(matches!(
        &trace.runner.state().waiting_for,
        WaitingFor::DistributeAmong { player: P0, total: 3, targets, .. }
            if targets.as_slice() == [TargetRef::Player(P2)]
    ));
    trace.act(GameAction::DistributeAmong {
        distribution: vec![(TargetRef::Player(P2), 3)],
    });
    r33_assert_one_sacrificial_activation(&trace, mob, &[TargetRef::Player(P2)]);
    trace.pass(&[P0, P2, P3]);
    trace.assert_drained(&[], P0);
    assert_eq!(trace.runner.state().players[2].life, life_p2 - 3);
    assert_eq!(trace.runner.state().players[3].life, life_p3);
}

fn r33_lich_target_prompt<'a>(
    trace: &'a R31Trace,
    source: ObjectId,
    entry: ObjectId,
    prefix: &[PlayerId],
) -> &'a TargetSelectionProgress {
    let state = trace.runner.state();
    assert_eq!(state.pending_trigger_entry, Some(entry));
    assert_eq!(trace.trigger_on_top(source), entry);
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &state.waiting_for
    else {
        panic!("expected Lich target declaration: {:?}", state.waiting_for)
    };
    assert_eq!(target_slots.len(), 3);
    assert_eq!(selection.current_slot, prefix.len());
    assert_eq!(selection.selected_slots.len(), prefix.len());
    assert!(selection
        .selected_slots
        .iter()
        .zip(prefix)
        .all(|(selected, &id)| selected.as_ref() == Some(&TargetRef::Player(id))));
    selection
}

/// CR 603.3d + CR 601.2c: the second mode's announced player survives both
/// attempts to replace it with a fresh bulk assignment.
#[test]
fn r33_lich_repairs_one_declaration_without_overwriting_a_different_player_target() {
    let db = shared_card_db().expect("printed Vindictive Lich fixtures");
    let mut scenario = OfferingAnnouncement::scenario(5);
    let lich = scenario.add_real_card(P0, "Vindictive Lich", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P2, VICTIM, Zone::Battlefield, db);
    let discards = [0; 2].map(|_| scenario.add_real_card(P3, "Mountain", Zone::Hand, db));
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut trace = R31Trace::new(scenario);
    let life_p4 = trace.runner.state().players[4].life;
    trace.cast(bolt);
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(lich)),
    });
    trace.pass(&[P0, P1, P2, P3, P4]);
    if let WaitingFor::OrderTriggers { triggers, .. } = &trace.runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        trace.act(GameAction::OrderTriggers { order });
    }
    assert!(matches!(
        &trace.runner.state().waiting_for,
        WaitingFor::AbilityModeChoice { player: P0, .. }
            | WaitingFor::ModeChoice { player: P0, .. }
    ));
    trace.act(GameAction::SelectModes {
        indices: vec![0, 1, 2],
    });
    let entry = trace.trigger_on_top(lich);
    let first_picks = [P1, P3];
    for (slot, pick) in first_picks.into_iter().enumerate() {
        let selection = r33_lich_target_prompt(&trace, lich, entry, &first_picks[..slot]);
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Player(pick)));
        trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(pick)),
        });
    }
    let selection = r33_lich_target_prompt(&trace, lich, entry, &[P1, P3]);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Player(P4)));
    trace.concede(P1);
    let selection = r33_lich_target_prompt(&trace, lich, entry, &[]);
    assert_live_choices(selection, &[TargetRef::Player(P2), TargetRef::Player(P4)]);
    let mut snapshot = trace.runner.state().clone();
    let restored = save_and_restore(&trace.runner);
    assert_eq!(restored.state().pending_trigger_entry, Some(entry));

    let mut stale_entry = snapshot.clone();
    stale_entry.pending_trigger_entry = Some(lich);
    assert_stale_announcement_repair_rejected(stale_entry);

    let WaitingFor::TriggerTargetSelection { selection, .. } = &mut snapshot.waiting_for else {
        unreachable!("the same Lich trigger is still choosing targets");
    };
    assert!(selection.repair.is_some(), "P3's discard target is parked");
    selection.current_legal_targets.clear();
    trace.runner = GameRunner::from_state(
        restore_announcement_snapshot(snapshot).expect("restore the trigger's constrained offer"),
    );
    let selection = r33_lich_target_prompt(&trace, lich, entry, &[]);
    assert_live_choices(selection, &[TargetRef::Player(P2), TargetRef::Player(P4)]);
    let bulk_targets = [P2, P4, P3].map(TargetRef::Player).to_vec();
    assert!(selection.repair.is_some(), "P3's discard target is parked");
    assert_bulk_targets_refused_unchanged(&mut trace.runner, bulk_targets.clone());
    assert_target_action_refused_unchanged(
        &mut trace.runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P3)),
        },
    );
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P2)),
    });
    let selection = r33_lich_target_prompt(&trace, lich, entry, &[P2, P3]);
    assert_live_choices(selection, &[TargetRef::Player(P4)]);
    assert!(selection.repair.is_none(), "P3 is now in the prefix");
    assert_bulk_targets_refused_unchanged(&mut trace.runner, bulk_targets);
    trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P4)),
    });
    trace.assert_drained(&[entry], P0);
    let ability = trace
        .runner
        .state()
        .stack
        .back()
        .and_then(StackEntry::ability)
        .unwrap();
    assert_eq!(
        declared_targets_in_chain(ability),
        [P2, P3, P4].map(TargetRef::Player)
    );
    trace.pass(&[P0, P2, P3, P4]);
    trace.assert_drained(&[], P0);
    trace.assert_zone_move(bear, Zone::Battlefield, Zone::Graveyard);
    for card in discards {
        trace.assert_zone_move(card, Zone::Hand, Zone::Graveyard);
    }
    assert_eq!(trace.runner.state().players[4].life, life_p4 - 5);
}

#[test]
fn r33_cascade_offering_repairs_completed_land_during_resolution() {
    let mut cast = R31Cascade::open_with_land_owners(&R31_FIVE_SEATS, P0, [P1, P3, P4], [P3, P4]);
    let [land_p1, land_p3, land_p4] = cast.lands;
    let [bear_p3, bear_p4] = cast.bears;
    cast.trace.elect(P1);
    assert_eq!(
        cast.trace
            .assert_election(cast.hit, &[P1, P2, P3, P4], 2, CoreType::Creature),
        None
    );
    cast.trace.elect(P2);
    let first_picks = [land_p1, land_p4];
    for (slot, (actor, target)) in [P0, P1].into_iter().zip(first_picks).enumerate() {
        let (_, selection) = cast
            .trace
            .target_prompt(cast.hit, actor, &first_picks[..slot]);
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(target)));
        cast.trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        });
    }
    let (slots, selection) = cast.trace.target_prompt(cast.hit, P0, &first_picks);
    assert_live_choices(selection, &cast.bears.map(TargetRef::Object));
    assert_eq!(slots[3].chooser, Some(P2));
    cast.trace
        .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
    cast.trace.concede(P1);
    cast.trace
        .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
    cast.trace.assert_unannounced(cast.hit);
    assert!(!cast.trace.runner.state().battlefield.contains(&land_p1));
    let (_, selection) = cast.trace.target_prompt(cast.hit, P0, &[]);
    assert_live_choices(
        selection,
        &[TargetRef::Object(land_p3), TargetRef::Object(land_p4)],
    );
    cast.trace.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(land_p3)),
    });
    let picks = [land_p3, land_p4, bear_p3, bear_p4];
    for (offset, (actor, bear)) in [P0, P2].into_iter().zip(cast.bears).enumerate() {
        let prefix = &picks[..offset + 2];
        cast.trace
            .assert_proposal(cast.hit, cast.wurm, cast.trigger, Zone::Exile);
        let (_, selection) = cast.trace.target_prompt(cast.hit, actor, prefix);
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(bear)));
        assert!(!cast.trace.events[cast.offer_event + 1..]
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })));
        cast.trace.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        });
    }
    let entry = cast.trace.runner.state().stack.back().unwrap();
    assert_eq!(entry.id, cast.hit);
    assert_eq!(
        declared_targets_in_chain(entry.ability().unwrap()),
        picks.map(TargetRef::Object)
    );
    cast.trace.assert_cast(cast.hit, 5, 0);
    cast.trace.assert_drained(&[cast.wurm, cast.hit], P0);
    let survivors = &[P0, P2, P3, P4];
    cast.trace.pass(survivors);
    for object in [cast.hit, land_p3, land_p4, bear_p3, bear_p4] {
        let origin = if object == cast.hit {
            Zone::Stack
        } else {
            Zone::Battlefield
        };
        cast.trace.assert_zone_move(object, origin, Zone::Graveyard);
    }
    cast.trace.assert_drained(&[cast.wurm], P0);
    cast.resolve_wurm(survivors);
}

fn r33_copy_election(
    trace: &R31Trace,
    copy: ObjectId,
    candidates: &[PlayerId],
    index: usize,
    kind: CoreType,
) -> Option<usize> {
    let WaitingFor::CopyRetarget {
        player: P0,
        controller: None,
        copy_id,
        mode: Some(CopyChoiceMode::Announce),
        current_slot: 0,
        picks: Some(picks),
        target_slots,
        announcer_election: Some(election),
        announcement_repair,
        ..
    } = &trace.runner.state().waiting_for
    else {
        panic!(
            "expected a copy election, got {:?}",
            trace.runner.state().waiting_for
        );
    };
    assert_eq!(*copy_id, copy);
    assert!(picks.is_empty() && target_slots.is_empty());
    assert_eq!(election.candidates, candidates);
    assert_eq!((election.choice_index, election.choice_count), (index, 2));
    assert_eq!(election.target_type, Some(kind));
    announcement_repair
        .as_ref()
        .map(|receipt| receipt.answered_count())
}

fn r33_copy_target_prompt<'a>(
    trace: &'a R31Trace,
    copy: ObjectId,
    actor: PlayerId,
    prefix: &[ObjectId],
) -> &'a CopyTargetSlot {
    let WaitingFor::CopyRetarget {
        player,
        controller,
        copy_id,
        mode: Some(CopyChoiceMode::Announce),
        current_slot,
        picks: Some(picks),
        target_slots,
        announcer_election: None,
        ..
    } = &trace.runner.state().waiting_for
    else {
        panic!(
            "expected a copy target, got {:?}",
            trace.runner.state().waiting_for
        );
    };
    assert_eq!(
        (*copy_id, *player, controller.unwrap_or(*player)),
        (copy, actor, P0)
    );
    assert_eq!(*current_slot, prefix.len());
    assert!(picks
        .iter()
        .cloned()
        .eq(prefix.iter().map(|id| Some(TargetRef::Object(*id)))));
    &target_slots[*current_slot]
}

#[test]
fn r33_fresh_offering_copy_keeps_completed_land() {
    for creature_announcer in [P2, P1] {
        let db = shared_card_db().expect("printed cards");
        let mut scenario = OfferingAnnouncement::scenario(5);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let [land_p1, land_p3, land_p4] = [P1, P3, P4]
            .map(|owner| scenario.add_real_card(owner, "Evolving Wilds", Zone::Battlefield, db));
        let [bear_p3, bear_p4] =
            [P3, P4].map(|owner| scenario.add_real_card(owner, VICTIM, Zone::Battlefield, db));
        let original = scenario.add_real_card(P0, "Volcanic Offering", Zone::Graveyard, db);
        let mut exile_gy = engine::parser::oracle::parse_oracle_text(
            "Exile target instant or sorcery card from your graveyard.",
            "Copy Carrier",
            &[],
            &["Sorcery".to_string()],
            &[],
        )
        .abilities
        .remove(0);
        let self_exile = engine::parser::oracle::parse_oracle_text(
            "Exile Copy Carrier.",
            "Copy Carrier",
            &[],
            &["Sorcery".to_string()],
            &[],
        )
        .abilities
        .remove(0);
        let mut cast_copy = engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            engine::types::ability::Effect::CastFromZone {
                target: engine::types::ability::TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: engine::types::ability::CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: engine::types::ability::CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: engine::types::ability::TargetFilter::Controller,
            },
        );
        cast_copy.sub_ability = Some(Box::new(self_exile));
        let mut copy_exiled = engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            engine::types::ability::Effect::CopySpell {
                target: engine::types::ability::TargetFilter::TrackedSet {
                    id: engine::types::identifiers::TrackedSetId(0),
                },
                retarget: engine::types::ability::CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
        );
        copy_exiled.sub_ability = Some(Box::new(cast_copy));
        exile_gy.sub_ability = Some(Box::new(copy_exiled));
        let mastery = scenario
            .add_spell_to_hand(P0, "Copy Carrier", false)
            .with_ability_definition(exile_gy)
            .with_mana_cost(engine::types::mana::ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 3,
            })
            .id();
        let mut trace = R31Trace::new(scenario);
        trace.events = trace
            .runner
            .cast(mastery)
            .casting_variant(CastingVariant::Normal)
            .target_object(original)
            .commit()
            .events()
            .to_vec();
        trace.assert_cast(mastery, 4, 4);
        trace.pass(&R31_FIVE_SEATS);
        trace.assert_resolving(mastery);
        trace.assert_zone_move(original, Zone::Graveyard, Zone::Exile);
        let offer = trace.events.len();
        let WaitingFor::CopyRetarget { copy_id: copy, .. } = trace.runner.state().waiting_for
        else {
            panic!("Carrier did not open the copy announcement");
        };
        assert_ne!(copy, original);
        let opponents = &[P1, P2, P3, P4];
        for (index, kind, opponent) in [
            (1, CoreType::Land, P1),
            (2, CoreType::Creature, creature_announcer),
        ] {
            assert_eq!(
                r33_copy_election(&trace, copy, opponents, index, kind),
                None
            );
            trace.elect(opponent);
        }
        let prefix = [land_p1, land_p4];
        for (slot, (actor, target)) in [P0, P1].into_iter().zip(prefix).enumerate() {
            let prompt = r33_copy_target_prompt(&trace, copy, actor, &prefix[..slot]);
            assert!(prompt
                .legal_alternatives
                .contains(&TargetRef::Object(target)));
            trace.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            });
        }
        let prompt = r33_copy_target_prompt(&trace, copy, P0, &prefix);
        assert_eq!(prompt.legal_alternatives.len(), 2);
        for bear in [bear_p3, bear_p4] {
            assert!(prompt.legal_alternatives.contains(&TargetRef::Object(bear)));
        }
        trace.assert_resolving(mastery);
        let copy_object = &trace.runner.state().objects[&copy];
        assert!(copy_object.is_copy && copy_object.cast_occurrence.is_none());
        assert_eq!(trace.runner.state().stack.back().unwrap().id, copy);
        trace.assert_unannounced(copy);

        trace.concede(P1);
        assert!(!trace.runner.state().battlefield.contains(&land_p1));
        trace.assert_resolving(mastery);
        if creature_announcer == P1 {
            assert_eq!(
                r33_copy_election(&trace, copy, &[P2, P3, P4], 2, CoreType::Creature),
                Some(1)
            );
            trace.runner = save_and_restore(&trace.runner);
            assert_eq!(
                r33_copy_election(&trace, copy, &[P2, P3, P4], 2, CoreType::Creature),
                Some(1)
            );
            trace.elect(P2);
        } else {
            assert!(r33_copy_target_prompt(&trace, copy, P0, &[])
                .legal_alternatives
                .contains(&TargetRef::Object(land_p3)));
            let mut wrong_mode = trace.runner.state().clone();
            let WaitingFor::CopyRetarget {
                mode,
                announcement_repair: Some(receipt),
                ..
            } = &mut wrong_mode.waiting_for
            else {
                panic!("reach: the live announcement carries a held answer");
            };
            assert_eq!(receipt.answered_count(), 1);
            *mode = Some(CopyChoiceMode::Retarget);
            assert!(matches!(
                restore_announcement_snapshot(wrong_mode),
                Err(PersistedRestoreError::InvalidCopyTargetWalk(_))
            ));
            trace.runner = save_and_restore(&trace.runner);
        }
        let picks = [land_p3, land_p4, bear_p3, bear_p4];
        for (slot, actor) in [(0, P0), (2, P0), (3, P2)] {
            trace.assert_resolving(mastery);
            trace.assert_unannounced(copy);
            assert!(trace.runner.state().objects[&copy]
                .cast_occurrence
                .is_none());
            let target = TargetRef::Object(picks[slot]);
            let prompt = r33_copy_target_prompt(&trace, copy, actor, &picks[..slot]);
            assert!(prompt.legal_alternatives.contains(&target));
            trace.act(GameAction::ChooseTarget {
                target: Some(target),
            });
        }
        assert!(!trace.events[offer..]
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })));
        trace.assert_drained(&[copy], P0);
        trace.assert_zone_move(mastery, Zone::Stack, Zone::Exile);
        let entry = trace.runner.state().stack.back().unwrap();
        assert_eq!(entry.controller, P0);
        assert_eq!(
            declared_targets_in_chain(entry.ability().unwrap()),
            picks.map(TargetRef::Object)
        );
        trace.assert_cast(copy, 5, 0);
        assert!(trace.runner.state().objects[&copy]
            .cast_occurrence
            .is_some());
        trace.pass(&[P0, P2, P3, P4]);
        trace.assert_drained(&[], P0);
        assert_eq!(trace.runner.state().objects[&original].zone, Zone::Exile);
        for target in picks {
            trace.assert_zone_move(target, Zone::Battlefield, Zone::Graveyard);
            let state = trace.runner.state();
            let owner = state.objects[&target].owner;
            assert!(state.players[owner.0 as usize].graveyard.contains(&target));
        }
        for bear in [bear_p3, bear_p4] {
            assert!(trace.events.iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt {
                    source_id, target: TargetRef::Object(target), amount: 7, ..
                } if *source_id == copy && *target == bear
            )));
        }
    }
}
