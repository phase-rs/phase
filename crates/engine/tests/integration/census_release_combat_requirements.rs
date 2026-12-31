//! Census release witnesses for combat requirements: "all creatures able to
//! block ... do so", "must be blocked if able", "can block any number", and the
//! exert-as-attack observers that ride the same combat pipeline.
//!
//! Every card is the printed card loaded through `add_real_card` and driven
//! through public `GameRunner` actions. The only synthetic setup is a mana pool
//! (and, for the P1-turn observer pairs, the active/priority player, as in
//! `champions_of_minas_tirith.rs`; and, for the end-of-turn expiry witnesses,
//! library cards to survive the crossed draw steps). Block legality is read from
//! the public `combat::validate_blockers_for_player` (CR 509.1c) and from the
//! engine-built `DeclareBlockers` prompt.
//!
//! Witnesses: Alluring Scent, Bloodscent, Valor Made Real, Khenra Scrapper,
//! Trueheart Twins, Vizier of the True, Taunting Arbormage.

use engine::game::object_reads::Reader;
use std::collections::HashMap;

use engine::game::combat::{validate_blockers_for_player, AttackTarget, AttackerInfo, CombatState};
use engine::game::game_object::GameObject;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ContinuousModification, Effect, TargetFilter, TargetRef, TriggerCondition, TriggerEntry,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn mana(units: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    units
        .iter()
        .flat_map(|&(kind, count)| vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count])
        .collect()
}

// CR 508.1: declare attackers through the engine's own prompt.
fn declare_attacks(runner: &mut GameRunner, attacks: Vec<(ObjectId, AttackTarget)>) {
    drive_to_declare_attackers(runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks,
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(runner);
}

fn drive_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority should reach declare attackers");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

fn drive_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority should reach declare blockers");
            }
            other => panic!("expected priority or declare blockers, got {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

/// CR 509.1c: per blocker, the attackers whose must-be-blocked requirement
/// that single block would obey, read off the engine-built prompt.
fn must_be_blocked_targets(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            must_be_blocked_targets,
            ..
        } => must_be_blocked_targets.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

fn valid_block_targets(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } => valid_block_targets.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// CR 509.1a + CR 101.1: how many attackers each able blocker may block; `None`
/// means any number.
fn block_capacities(runner: &GameRunner) -> HashMap<ObjectId, Option<u32>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            block_capacities, ..
        } => block_capacities.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// CR 509.1a + CR 509.1c: submit a block declaration and require the engine to
/// refuse it, leaving the prompt pending for a legal declaration.
fn assert_declaration_refused(
    runner: &mut GameRunner,
    assignments: Vec<(ObjectId, ObjectId)>,
    why: &str,
) {
    let result = runner.act(GameAction::DeclareBlockers { assignments });
    assert!(result.is_err(), "the engine should refuse: {why}");
    assert_eq!(
        runner.waiting_for_kind(),
        "DeclareBlockers",
        "a refused declaration must leave the prompt pending"
    );
}

/// CR 509.1a + CR 509.1c: submit a legal block declaration through the engine's
/// own prompt.
fn submit_declaration(runner: &mut GameRunner, assignments: Vec<(ObjectId, ObjectId)>) {
    runner
        .act(GameAction::DeclareBlockers { assignments })
        .expect("a legal block declaration is accepted");
}

/// The parsed spell carries a resolution-installed static of the requested
/// mode (`GenericEffect` is where one-shot continuous requirements live).
fn spell_grants_static(object: &GameObject, wanted: impl Fn(&StaticMode) -> bool) -> bool {
    object.abilities.iter().any(|ability| {
        matches!(
            ability.effect.as_ref(),
            Effect::GenericEffect {
                static_abilities,
                ..
            } if static_abilities.iter().any(|definition| wanted(&definition.mode))
        )
    })
}

fn trigger_effect(entry: &TriggerEntry) -> Option<&Effect> {
    entry
        .definition
        .execute
        .as_deref()
        .map(|ability| ability.effect.as_ref())
}

fn arbormage_has_kicked_lure(object: &GameObject) -> bool {
    object.trigger_definitions.iter_unchecked().any(|entry| {
        entry.definition.mode == TriggerMode::ChangesZone
            && matches!(
                &entry.definition.condition,
                Some(TriggerCondition::AdditionalCostPaid { .. })
            )
            && trigger_effect(entry).is_some_and(|effect| {
                matches!(
                    effect,
                    Effect::GenericEffect {
                        static_abilities,
                        ..
                    } if static_abilities.iter().any(|definition| matches!(
                        &definition.mode,
                        StaticMode::MustBeBlockedByAll { .. }
                    ))
                )
            })
    })
}

// CR 701.43a + CR 701.43d: the exert event names both the permanent and the
// player who chose to exert it.
fn exerted_events(events: &[GameEvent]) -> Vec<(ObjectId, PlayerId)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CreatureExerted {
                object_id,
                player: Some(player),
                ..
            } => Some((*object_id, *player)),
            _ => None,
        })
        .collect()
}

/// The transient `CantUntap` effect an exert installs on `id`.
fn cant_untap_markers(runner: &GameRunner, id: ObjectId) -> usize {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|effect| effect.affected == TargetFilter::SpecificObject { id })
        .filter(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(
                    modification,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantUntap
                    }
                )
            })
        })
        .count()
}

fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

/// Drive past the end of the current turn regardless of what's waiting,
/// declaring no attackers/blockers along the way. Mirrors
/// `blocked_history_primitive.rs::advance_past_end_of_turn`; the CR 514.2
/// cleanup step it crosses is what expires "this turn"/"until end of turn"
/// effects.
fn advance_past_end_of_turn(runner: &mut GameRunner) {
    let start_turn = runner.state().turn_number;
    let mut guard = 0;
    while runner.state().turn_number == start_turn {
        guard += 1;
        assert!(
            guard < 256,
            "turn never ended; phase = {:?}, waiting_for = {:?}",
            runner.state().phase,
            runner.state().waiting_for,
        );
        let action = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::DiscardToHandSize { count, cards, .. } => GameAction::SelectCards {
                cards: cards.iter().take(*count).copied().collect(),
            },
            _ => GameAction::PassPriority,
        };
        if let Err(e) = runner.act(action) {
            panic!(
                "advancing past end of turn failed: {e:?} (phase = {:?}, waiting_for = {:?})",
                runner.state().phase,
                runner.state().waiting_for,
            );
        }
    }
}

/// Two players need a real library for the draw steps crossed by the
/// end-of-turn expiry witnesses below.
fn stock_libraries(scenario: &mut GameScenario) {
    for player in [P0, P1] {
        scenario.with_library_top(
            player,
            &["Blank card", "Blank card", "Blank card", "Blank card"],
        );
    }
}

fn trigger_target_legal_targets(runner: &GameRunner, player: PlayerId) -> Vec<TargetRef> {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player: actual,
            target_slots,
            ..
        } => {
            assert_eq!(*actual, player, "the observer's controller chooses");
            assert_eq!(target_slots.len(), 1, "one trigger target slot");
            target_slots[0].legal_targets.clone()
        }
        other => panic!("expected TriggerTargetSelection for {player:?}, got {other:?}"),
    }
}

fn select_trigger_target(runner: &mut GameRunner, target: ObjectId) {
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(target)],
        })
        .expect("choose the trigger target");
    runner.advance_until_stack_empty();
}

fn assert_no_trigger_target_prompt(runner: &GameRunner) {
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "no further trigger target prompt expected, got {:?}",
        runner.state().waiting_for
    );
}

// ---------------------------------------------------------------------------
// Alluring Scent / Bloodscent: "All creatures able to block target creature
// this turn do so." (CR 509.1c)
// ---------------------------------------------------------------------------

#[test]
fn alluring_scent_compels_every_able_blocker_to_block_the_target_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let lion = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let b2 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let scent = card(&mut scenario, P0, "Alluring Scent", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 1), (ManaType::Green, 2)]));
    let mut runner = scenario.build();

    assert!(
        spell_grants_static(&runner.state().objects[&scent], |mode| matches!(
            mode,
            StaticMode::MustBeBlockedByAll { .. }
        )),
        "SHAPE: Alluring Scent must parse to a MustBeBlockedByAll grant: {:#?}",
        runner.state().objects[&scent].abilities
    );

    runner.cast(scent).target_object(target).resolve();
    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (lion, AttackTarget::Player(P1)),
        ],
    );

    let valid = valid_block_targets(&runner);
    for blocker in [b1, b2] {
        let legal = valid.get(&blocker).expect("able blocker is listed");
        assert!(
            legal.contains(&target) && legal.contains(&lion),
            "reach guard: both attackers are legal block targets"
        );
    }

    assert_eq!(
        must_be_blocked_targets(&runner),
        HashMap::from([(b1, vec![target]), (b2, vec![target])]),
        "CR 509.1c: every able blocker is compelled toward the targeted attacker only"
    );

    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_err(),
        "CR 509.1c: an empty declaration disobeys both requirements"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, target)]).is_err(),
        "CR 509.1c: one of two compelled blockers is not the maximum"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, lion), (b2, lion)]).is_err(),
        "blocking the untargeted attacker instead violates the lure"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, target), (b2, target)]).is_ok(),
        "CR 509.1c: both compelled blockers obey; the untargeted attacker may stay unblocked"
    );

    // CR 509.1c: the engine's own prompt refuses exactly what
    // `validate_blockers_for_player` refuses, and keeps the declaration open.
    assert_declaration_refused(
        &mut runner,
        vec![],
        "an empty declaration disobeys both requirements",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, target)],
        "one of two compelled blockers is not the maximum",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, lion), (b2, lion)],
        "blocking the untargeted attacker instead violates the lure",
    );
    submit_declaration(&mut runner, vec![(b1, target), (b2, target)]);
}

#[test]
fn alluring_scent_lure_expires_after_the_turn_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario);
    let target = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let lion = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let scent = card(&mut scenario, P0, "Alluring Scent", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 1), (ManaType::Green, 2)]));
    let mut runner = scenario.build();

    runner.cast(scent).target_object(target).resolve();
    // CR 514.2: "this turn" effects expire in the cleanup step. Cross a full
    // round so the same creatures attack again on P0's next turn.
    advance_past_end_of_turn(&mut runner);
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: the round trip returned to P0's turn"
    );

    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (lion, AttackTarget::Player(P1)),
        ],
    );

    let valid = valid_block_targets(&runner);
    assert!(
        valid.get(&b1).is_some_and(|legal| legal.contains(&target)),
        "reach guard: the blocker is still able to block the former lure target"
    );
    assert!(
        must_be_blocked_targets(&runner).is_empty(),
        "CR 514.2: the lure's requirement is gone after the turn ended"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_ok(),
        "CR 509.1c: with no requirement, an empty declaration is legal again"
    );
}

#[test]
fn bloodscent_compels_every_able_blocker_to_block_the_target_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let b2 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let bloodscent = card(&mut scenario, P0, "Bloodscent", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 3), (ManaType::Green, 1)]));
    let mut runner = scenario.build();

    assert!(
        spell_grants_static(&runner.state().objects[&bloodscent], |mode| matches!(
            mode,
            StaticMode::MustBeBlockedByAll { .. }
        )),
        "SHAPE: Bloodscent must parse to a MustBeBlockedByAll grant: {:#?}",
        runner.state().objects[&bloodscent].abilities
    );

    runner.cast(bloodscent).target_object(target).resolve();
    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (bear, AttackTarget::Player(P1)),
        ],
    );

    assert_eq!(
        must_be_blocked_targets(&runner),
        HashMap::from([(b1, vec![target]), (b2, vec![target])]),
        "CR 509.1c: the lure names the targeted Savannah Lions only"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_err(),
        "CR 509.1c: an empty declaration disobeys the lure"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, bear), (b2, bear)]).is_err(),
        "blocking only the untargeted Grizzly Bears disobeys the lure"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, bear), (b2, target)]).is_err(),
        "CR 509.1c: each able blocker must obey its own requirement"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, target), (b2, target)]).is_ok(),
        "fully blocking the targeted Lions is legal; the untargeted Bear stays unblocked"
    );

    // CR 509.1c: the engine's own prompt mirrors every validation verdict.
    assert_declaration_refused(
        &mut runner,
        vec![],
        "an empty declaration disobeys the lure",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, bear), (b2, bear)],
        "blocking only the untargeted Grizzly Bears disobeys the lure",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, bear), (b2, target)],
        "each able blocker must obey its own requirement",
    );
    submit_declaration(&mut runner, vec![(b1, target), (b2, target)]);
}

// ---------------------------------------------------------------------------
// Valor Made Real: "Target creature can block any number of creatures this
// turn." (CR 509.1a + CR 101.1)
// ---------------------------------------------------------------------------

#[test]
fn valor_made_real_lets_the_target_block_any_number_of_attackers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a1 = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let a2 = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let a3 = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let target = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let other = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let valor = card(&mut scenario, P0, "Valor Made Real", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::White, 1)]));
    let mut runner = scenario.build();

    assert!(
        spell_grants_static(&runner.state().objects[&valor], |mode| matches!(
            mode,
            StaticMode::ExtraBlockers { count: None }
        )),
        "SHAPE: Valor Made Real must parse to ExtraBlockers{{count: None}}: {:#?}",
        runner.state().objects[&valor].abilities
    );

    // CR 509.1a: baseline — without the spell, one creature blocks one attacker.
    runner.state_mut().combat = Some(CombatState {
        attackers: vec![
            AttackerInfo::attacking_player(a1, P1),
            AttackerInfo::attacking_player(a2, P1),
            AttackerInfo::attacking_player(a3, P1),
        ],
        ..Default::default()
    });
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(target, a1)]).is_ok(),
        "reach guard: the target can block one attacker before the spell"
    );
    assert!(
        validate_blockers_for_player(
            runner.state(),
            P1,
            &[(target, a1), (target, a2), (target, a3)]
        )
        .is_err(),
        "CR 509.1a: without ExtraBlockers the default limit is one attacker"
    );
    runner.state_mut().combat = None;

    runner.cast(valor).target_object(target).resolve();
    declare_attacks(
        &mut runner,
        vec![
            (a1, AttackTarget::Player(P1)),
            (a2, AttackTarget::Player(P1)),
            (a3, AttackTarget::Player(P1)),
        ],
    );

    let capacities = block_capacities(&runner);
    assert_eq!(
        capacities.get(&target),
        Some(&None),
        "CR 509.1a: 'any number' is an uncapped block capacity"
    );
    assert_eq!(
        capacities.get(&other),
        Some(&Some(1)),
        "reach guard: an untargeted blocker keeps the one-blocker default"
    );

    assert!(
        validate_blockers_for_player(
            runner.state(),
            P1,
            &[(target, a1), (target, a2), (target, a3)]
        )
        .is_ok(),
        "CR 509.1a + CR 101.1: the target may block all three attackers"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(other, a1), (other, a2)]).is_err(),
        "the untargeted blocker still may not block two attackers"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(other, a1)]).is_ok(),
        "reach guard: the untargeted blocker can block one attacker"
    );

    // CR 509.1a + CR 101.1: the engine's own prompt refuses the untargeted
    // blocker's over-capacity declaration, then accepts the target's triple.
    assert_declaration_refused(
        &mut runner,
        vec![(other, a1), (other, a2)],
        "the untargeted blocker still may not block two attackers",
    );
    submit_declaration(&mut runner, vec![(target, a1), (target, a2), (target, a3)]);
}

#[test]
fn valor_made_real_extra_blockers_expire_after_the_turn_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario);
    let a1 = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let a2 = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let target = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let valor = card(&mut scenario, P0, "Valor Made Real", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::White, 1)]));
    let mut runner = scenario.build();

    runner.cast(valor).target_object(target).resolve();
    advance_past_end_of_turn(&mut runner);
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: the round trip returned to P0's turn"
    );

    declare_attacks(
        &mut runner,
        vec![
            (a1, AttackTarget::Player(P1)),
            (a2, AttackTarget::Player(P1)),
        ],
    );

    assert_eq!(
        block_capacities(&runner).get(&target),
        Some(&Some(1)),
        "CR 514.2: 'this turn' expired, so the one-blocker default is back"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(target, a1), (target, a2)]).is_err(),
        "CR 509.1a: the target may no longer block two attackers"
    );
}

// ---------------------------------------------------------------------------
// Khenra Scrapper: exert-as-attack (CR 508.1g, CR 701.43a/d)
// ---------------------------------------------------------------------------

fn khenra_attacking(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let khenra = card(scenario, P0, "Khenra Scrapper", Zone::Battlefield);
    let blocker = card(scenario, P1, "Grizzly Bears", Zone::Battlefield);
    (khenra, blocker)
}

#[test]
fn khenra_scrapper_exert_pumps_and_keeps_it_tapped_through_its_next_untap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (khenra, _blocker) = khenra_attacking(&mut scenario);
    stock_libraries(&mut scenario);
    let mut runner = scenario.build();

    let object = &runner.state().objects[&khenra];
    assert!(
        object.trigger_definitions.iter_unchecked().any(|entry| {
            entry.definition.mode == TriggerMode::Exerted
                && trigger_effect(entry).is_some_and(|effect| matches!(effect, Effect::Pump { .. }))
        }),
        "SHAPE: Khenra Scrapper must parse to an exert-as-attack trigger that pumps: {:#?}",
        object.trigger_definitions
    );
    assert!(
        object.keywords.contains(&Keyword::Menace),
        "SHAPE: printed Menace"
    );

    runner.advance_to_combat();
    assert_eq!(runner.waiting_for_kind(), "DeclareAttackers");
    runner
        .declare_attackers(&[(khenra, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(
        runner.waiting_for_kind(),
        "ExertChoice",
        "CR 508.1g: exert is offered as an optional attack cost"
    );

    let events = runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("choose to exert")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(exerted_events(&events), vec![(khenra, P0)]);
    assert!(runner.state().exerted_this_turn.contains(&khenra));
    assert_eq!(
        runner.state().objects[&khenra].power(Reader::Outside),
        Some(4),
        "CR 701.43d: the linked trigger gives +2/+0"
    );
    assert_eq!(
        runner.state().objects[&khenra].copiable_base_power(Reader::Outside),
        Some(2)
    );
    assert_eq!(cant_untap_markers(&runner, khenra), 1);
    assert!(
        runner.state().objects[&khenra]
            .keywords
            .contains(&Keyword::Menace),
        "the printed Menace remains after the layer pass"
    );

    // CR 514.2: the +2/+0 lasts until end of turn, so P0's cleanup removes it.
    // CR 701.43a: the no-untap rider survives that cleanup and waits for its
    // controller's next untap step — P1's untap step is not it.
    advance_past_end_of_turn(&mut runner);
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach guard: the attack turn ended and P1's turn began"
    );
    assert_eq!(
        runner.state().objects[&khenra].power(Reader::Outside),
        Some(2),
        "CR 514.2: the exert pump expired with the turn"
    );
    assert!(
        runner.state().objects[&khenra].tapped,
        "CR 701.43a: P1's untap step does not untap P0's attacker"
    );
    assert_eq!(
        cant_untap_markers(&runner, khenra),
        1,
        "CR 701.43a: the rider is still waiting for its controller's next untap"
    );

    // CR 701.43a: P0's next untap step is the one the rider skips.
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: P1's whole turn ended and P0's turn began"
    );
    assert!(
        runner.state().objects[&khenra].tapped,
        "CR 701.43a: an exerted creature skips its controller's next untap"
    );
    assert_eq!(
        cant_untap_markers(&runner, khenra),
        0,
        "CR 701.43a: the no-untap effect expires at that same untap step"
    );
}

#[test]
fn khenra_scrapper_declined_exert_leaves_it_unpumped_and_untaps() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (khenra, _blocker) = khenra_attacking(&mut scenario);
    stock_libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(khenra, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: false })
        .expect("decline the exert cost")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert!(exerted_events(&events).is_empty());
    assert!(!runner.state().exerted_this_turn.contains(&khenra));
    assert_eq!(
        runner.state().objects[&khenra].power(Reader::Outside),
        Some(2),
        "CR 508.1g: declining pays no cost, so the pump never happens"
    );
    assert_eq!(cant_untap_markers(&runner, khenra), 0);
    assert!(
        runner.state().objects[&khenra].tapped,
        "reach guard: attacking taps the Khenra even without the exert cost"
    );

    // CR 508.1g + CR 701.43a: no rider was installed, so the Khenra untaps
    // normally at its controller's next untap step.
    advance_past_end_of_turn(&mut runner);
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: the round trip returned to P0's turn"
    );
    assert!(
        !runner.state().objects[&khenra].tapped,
        "CR 502.3: an unexerted creature untaps normally"
    );
}

// ---------------------------------------------------------------------------
// Trueheart Twins: exert-as-attack plus the "whenever you exert a creature"
// observer (CR 603.2 + CR 701.43a)
// ---------------------------------------------------------------------------

#[test]
fn trueheart_twins_exert_pumps_its_controllers_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario);
    let twins = card(&mut scenario, P0, "Trueheart Twins", Zone::Battlefield);
    let bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    let object = &runner.state().objects[&twins];
    let observers: Vec<_> = object
        .trigger_definitions
        .iter_unchecked()
        .filter(|entry| {
            entry.definition.mode == TriggerMode::Exerted
                && entry.definition.valid_target == Some(TargetFilter::Controller)
                && trigger_effect(entry)
                    .is_some_and(|effect| matches!(effect, Effect::PumpAll { .. }))
        })
        .collect();
    assert_eq!(
        observers.len(),
        1,
        "SHAPE: exactly one 'whenever you exert a creature' PumpAll observer: {:#?}",
        object.trigger_definitions
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(twins, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("choose to exert")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(exerted_events(&events), vec![(twins, P0)]);
    assert_eq!(
        cant_untap_markers(&runner, twins),
        1,
        "CR 701.43a: exerting installs the no-untap rider"
    );
    assert_eq!(
        runner.state().objects[&twins].power(Reader::Outside),
        Some(5),
        "4/4 plus +1/+0"
    );
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(3),
        "CR 603.2 + CR 701.43a: each creature the controller controls gets +1/+0"
    );

    // CR 514.2: the +1/+0 lasts until end of turn, so cleanup strips it even
    // though the exert's no-untap rider is still waiting on P0's next untap.
    advance_past_end_of_turn(&mut runner);
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: the round trip returned to P0's turn"
    );
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&twins].power(Reader::Outside),
        Some(4),
        "CR 514.2: the +1/+0 until end of turn expired for the observer"
    );
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(2),
        "CR 514.2: the +1/+0 expired for every creature"
    );
}

#[test]
fn trueheart_twins_declined_exert_pumps_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let twins = card(&mut scenario, P0, "Trueheart Twins", Zone::Battlefield);
    let bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(twins, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: false })
        .expect("decline")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert!(exerted_events(&events).is_empty());
    assert_eq!(
        cant_untap_markers(&runner, twins),
        0,
        "declining the exert cost installs no no-untap rider"
    );
    assert_eq!(
        runner.state().objects[&twins].power(Reader::Outside),
        Some(4)
    );
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(2)
    );
}

#[test]
fn trueheart_twins_observes_only_its_controllers_exerts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p0_twins = card(&mut scenario, P0, "Trueheart Twins", Zone::Battlefield);
    let p0_bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let p1_twins = card(&mut scenario, P1, "Trueheart Twins", Zone::Battlefield);
    let p1_bear = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(p1_twins, AttackTarget::Player(P0))])
        .expect("P1 attacks P0");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("P1 exerts its own attacker")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(
        exerted_events(&events),
        vec![(p1_twins, P1)],
        "reach guard: the event happened and names P1"
    );
    assert_eq!(
        runner.state().objects[&p1_twins].power(Reader::Outside),
        Some(5),
        "P1's observer pumps P1's attacker"
    );
    assert_eq!(
        runner.state().objects[&p1_bear].power(Reader::Outside),
        Some(3),
        "P1's observer pumps P1's other creature"
    );
    assert_eq!(
        runner.state().objects[&p0_twins].power(Reader::Outside),
        Some(4),
        "CR 109.5: P0's observer did not trigger for P1's exert"
    );
    assert_eq!(
        runner.state().objects[&p0_bear].power(Reader::Outside),
        Some(2),
        "CR 109.5: 'you' is the observer's controller, so P0's set is untouched"
    );
}

#[test]
fn trueheart_twins_observes_another_creatures_exert() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let twins = card(&mut scenario, P0, "Trueheart Twins", Zone::Battlefield);
    let khenra = card(&mut scenario, P0, "Khenra Scrapper", Zone::Battlefield);
    let bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(khenra, AttackTarget::Player(P1))])
        .expect("only the Khenra attacks");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("choose to exert the Khenra")
        .events;
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(exerted_events(&events), vec![(khenra, P0)]);
    assert_eq!(
        runner.state().objects[&khenra].power(Reader::Outside),
        Some(5),
        "CR 603.2 + CR 701.43a: the observer's +1/+0 applied; CR 701.43d: the Khenra's own +2/+0 resolved"
    );
    assert_eq!(
        runner.state().objects[&twins].power(Reader::Outside),
        Some(5),
        "the nonattacking observer pumps itself when another creature is exerted"
    );
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(3),
        "the observer's +1/+0 reaches this controller's other creatures"
    );
}

// ---------------------------------------------------------------------------
// Vizier of the True: exert-as-attack plus "tap target creature an opponent
// controls" (CR 603.2 + CR 701.43a + CR 603.3d)
// ---------------------------------------------------------------------------

#[test]
fn vizier_of_the_true_exert_taps_an_opponents_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vizier = card(&mut scenario, P0, "Vizier of the True", Zone::Battlefield);
    let p0_bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let p1_bear = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let p1_other = card(&mut scenario, P1, "Savannah Lions", Zone::Battlefield);
    let mut runner = scenario.build();

    let object = &runner.state().objects[&vizier];
    assert!(
        object.trigger_definitions.iter_unchecked().any(|entry| {
            entry.definition.mode == TriggerMode::Exerted
                && entry.definition.valid_target == Some(TargetFilter::Controller)
                && trigger_effect(entry)
                    .is_some_and(|effect| matches!(effect, Effect::SetTapState { .. }))
        }),
        "SHAPE: Vizier of the True must parse to a tapped-target observer: {:#?}",
        object.trigger_definitions
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(vizier, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");
    runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("choose to exert");
    runner.advance_until_stack_empty();
    assert_eq!(
        cant_untap_markers(&runner, vizier),
        1,
        "CR 701.43a: exerting installs the no-untap rider"
    );

    let legal = trigger_target_legal_targets(&runner, P0);
    assert!(
        legal.contains(&TargetRef::Object(p1_bear)) && legal.contains(&TargetRef::Object(p1_other)),
        "CR 115.1: the observer may tap any creature an opponent controls"
    );
    assert!(
        !legal.contains(&TargetRef::Object(p0_bear)),
        "the controller's own creatures are not legal targets"
    );
    select_trigger_target(&mut runner, p1_bear);
    assert_no_trigger_target_prompt(&runner);

    assert!(runner.state().objects[&p1_bear].tapped);
    assert!(!runner.state().objects[&p1_other].tapped);
    assert!(!runner.state().objects[&p0_bear].tapped);
}

#[test]
fn vizier_of_the_true_declined_exert_taps_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vizier = card(&mut scenario, P0, "Vizier of the True", Zone::Battlefield);
    let p1_bear = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(vizier, AttackTarget::Player(P1))])
        .expect("legal attack");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");
    runner
        .act(GameAction::ChooseExert { exert: false })
        .expect("decline");
    runner.advance_until_stack_empty();
    assert_eq!(
        cant_untap_markers(&runner, vizier),
        0,
        "declining the exert cost installs no no-untap rider"
    );

    assert_no_trigger_target_prompt(&runner);
    assert!(!runner.state().objects[&p1_bear].tapped);
}

#[test]
fn vizier_of_the_true_observes_only_its_controllers_exerts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _ = card(&mut scenario, P0, "Vizier of the True", Zone::Battlefield);
    let p0_bear = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let p1_vizier = card(&mut scenario, P1, "Vizier of the True", Zone::Battlefield);
    let p1_bear = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(p1_vizier, AttackTarget::Player(P0))])
        .expect("P1 attacks P0");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");
    runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("P1 exerts its own attacker");
    runner.advance_until_stack_empty();

    let legal = trigger_target_legal_targets(&runner, P1);
    assert!(
        legal.contains(&TargetRef::Object(p0_bear)),
        "reach guard: P1's observer may tap P0's creature"
    );
    assert!(
        !legal.contains(&TargetRef::Object(p1_bear)),
        "P1's observer cannot tap P1's own creature"
    );
    select_trigger_target(&mut runner, p0_bear);
    assert_no_trigger_target_prompt(&runner);

    assert!(
        runner.state().objects[&p0_bear].tapped,
        "P1's observer tapped P0's creature"
    );
    assert!(
        !runner.state().objects[&p1_bear].tapped,
        "P1's observer targeted P0's creature, not P1's own"
    );
}

#[test]
fn vizier_of_the_true_observes_another_creatures_exert() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vizier = card(&mut scenario, P0, "Vizier of the True", Zone::Battlefield);
    let khenra = card(&mut scenario, P0, "Khenra Scrapper", Zone::Battlefield);
    let p1_bear = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let p1_other = card(&mut scenario, P1, "Savannah Lions", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(khenra, AttackTarget::Player(P1))])
        .expect("only the Khenra attacks");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");

    let events = runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("choose to exert the Khenra")
        .events;
    runner.advance_until_stack_empty();

    let legal = trigger_target_legal_targets(&runner, P0);
    assert!(
        legal.contains(&TargetRef::Object(p1_bear)) && legal.contains(&TargetRef::Object(p1_other)),
        "CR 115.1: the nonattacking observer may tap any creature an opponent controls"
    );
    assert!(
        !legal.contains(&TargetRef::Object(khenra)),
        "the observer cannot tap its controller's creatures"
    );
    assert!(
        !legal.contains(&TargetRef::Object(vizier)),
        "the observer cannot tap its controller's creatures"
    );
    select_trigger_target(&mut runner, p1_bear);
    assert_no_trigger_target_prompt(&runner);
    evaluate_layers(runner.state_mut());

    assert!(runner.state().objects[&p1_bear].tapped);
    assert!(!runner.state().objects[&p1_other].tapped);
    assert_eq!(exerted_events(&events), vec![(khenra, P0)]);
    assert_eq!(
        runner.state().objects[&khenra].power(Reader::Outside),
        Some(4),
        "CR 701.43d: the Khenra's own +2/+0 still resolved"
    );
    assert_eq!(
        runner.state().objects[&vizier].power(Reader::Outside),
        Some(3),
        "the observer's tap does not pump anything"
    );
}

// ---------------------------------------------------------------------------
// Taunting Arbormage: kicked ETB lure (CR 702.33a + CR 603.4)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum KickerPayment {
    Pay,
    Decline,
}

fn cast_arbormage(
    runner: &mut GameRunner,
    spell: ObjectId,
    payment: KickerPayment,
) -> Vec<&'static str> {
    let action = GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    runner
        .act(action)
        .expect("Taunting Arbormage should be castable from the funded pool");
    let mut prompts = Vec::new();
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice { .. } => {
                prompts.push("OptionalCostChoice");
                let index = match payment {
                    KickerPayment::Pay => 0,
                    KickerPayment::Decline => 1,
                };
                runner
                    .act(GameAction::DecideOptionalCost { index })
                    .expect("answer the kicker payment");
            }
            // CR 601.2h: finalize the auto-payment if the engine surfaces it.
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("finalize mana payment");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected cast prompt {other:?}"),
        }
    }
    prompts
}

fn resolve_kicked_arbormage_etb(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Battlefield,
        "reach guard: the kicked creature resolved"
    );
    let legal = trigger_target_legal_targets(runner, P0);
    assert!(
        legal.contains(&TargetRef::Object(target)),
        "CR 603.4: the kicked intervening-if passed and the trigger targets"
    );
    select_trigger_target(runner, target);
    assert_no_trigger_target_prompt(runner);
}

fn resolve_unkicked_arbormage_etb(runner: &mut GameRunner, spell: ObjectId) {
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Battlefield,
        "reach guard: the unkicked creature resolved"
    );
    assert_no_trigger_target_prompt(runner);
}

#[test]
fn taunting_arbormage_kicked_etb_compels_every_able_blocker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let lion = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let b2 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let arbormage = card(&mut scenario, P0, "Taunting Arbormage", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 5), (ManaType::Green, 1)]));
    let mut runner = scenario.build();

    assert!(
        arbormage_has_kicked_lure(&runner.state().objects[&arbormage]),
        "SHAPE: a kicked-gated ETB MustBeBlockedByAll trigger: {:#?}",
        runner.state().objects[&arbormage].trigger_definitions
    );

    let prompts = cast_arbormage(&mut runner, arbormage, KickerPayment::Pay);
    assert!(
        prompts.contains(&"OptionalCostChoice"),
        "CR 702.33a: the kicker was offered"
    );
    resolve_kicked_arbormage_etb(&mut runner, arbormage, target);

    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (lion, AttackTarget::Player(P1)),
        ],
    );

    assert_eq!(
        must_be_blocked_targets(&runner),
        HashMap::from([(b1, vec![target]), (b2, vec![target])]),
        "CR 509.1c: the kicked ETB lure compels every able blocker"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_err(),
        "CR 509.1c: an empty declaration disobeys the lure"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, target)]).is_err(),
        "CR 509.1c: one of two compelled blockers is not the maximum"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, lion), (b2, lion)]).is_err(),
        "the untargeted attacker is not the lure's target"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, target), (b2, target)]).is_ok(),
        "CR 509.1c: both compelled blockers obey; the untargeted attacker stays unblocked"
    );

    // CR 509.1c: the engine's own prompt mirrors every validation verdict.
    assert_declaration_refused(
        &mut runner,
        vec![],
        "an empty declaration disobeys the lure",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, target)],
        "one of two compelled blockers is not the maximum",
    );
    assert_declaration_refused(
        &mut runner,
        vec![(b1, lion), (b2, lion)],
        "the untargeted attacker is not the lure's target",
    );
    submit_declaration(&mut runner, vec![(b1, target), (b2, target)]);
}

#[test]
fn taunting_arbormage_unkicked_etb_is_a_silent_no_op() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let lion = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let b2 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let arbormage = card(&mut scenario, P0, "Taunting Arbormage", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 5), (ManaType::Green, 1)]));
    let mut runner = scenario.build();

    assert!(
        arbormage_has_kicked_lure(&runner.state().objects[&arbormage]),
        "SHAPE: the parsed trigger exists independently of the kicker payment: {:#?}",
        runner.state().objects[&arbormage].trigger_definitions
    );

    let prompts = cast_arbormage(&mut runner, arbormage, KickerPayment::Decline);
    assert!(
        prompts.contains(&"OptionalCostChoice"),
        "CR 702.33a: the kicker was offered and declined"
    );
    resolve_unkicked_arbormage_etb(&mut runner, arbormage);

    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (lion, AttackTarget::Player(P1)),
        ],
    );

    assert!(
        must_be_blocked_targets(&runner).is_empty(),
        "CR 603.4: the intervening-if was false, so no lure exists"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_ok(),
        "CR 603.4: with no requirement, an empty declaration is legal"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[(b1, lion), (b2, lion)]).is_ok(),
        "nothing compels a block toward either attacker"
    );
}

#[test]
fn taunting_arbormage_kicked_lure_expires_after_the_turn_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario);
    let target = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let lion = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    let b1 = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let arbormage = card(&mut scenario, P0, "Taunting Arbormage", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 5), (ManaType::Green, 1)]));
    let mut runner = scenario.build();

    let prompts = cast_arbormage(&mut runner, arbormage, KickerPayment::Pay);
    assert!(
        prompts.contains(&"OptionalCostChoice"),
        "CR 702.33a: the kicker was offered"
    );
    resolve_kicked_arbormage_etb(&mut runner, arbormage, target);

    advance_past_end_of_turn(&mut runner);
    advance_past_end_of_turn(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: the round trip returned to P0's turn"
    );

    declare_attacks(
        &mut runner,
        vec![
            (target, AttackTarget::Player(P1)),
            (lion, AttackTarget::Player(P1)),
        ],
    );

    let valid = valid_block_targets(&runner);
    assert!(
        valid.get(&b1).is_some_and(|legal| legal.contains(&target)),
        "reach guard: the blocker is still able"
    );
    assert!(
        must_be_blocked_targets(&runner).is_empty(),
        "CR 514.2: the kicked lure expired with the turn"
    );
    assert!(
        validate_blockers_for_player(runner.state(), P1, &[]).is_ok(),
        "CR 509.1c: an empty declaration is legal again"
    );
}
