//! Pipeline-level regression for casting a Cascade/Discover hit DURING the
//! resolution of its source spell (CR 608.2g), rather than granting a lingering
//! `ExileWithAltCost` permission that requires a separate later `CastSpell`.
//!
//! CR 608.2g: "If an effect specifically instructs or allows a player to cast a
//! spell during resolution, they do so by following the steps in rules
//! 601.2a–i, except no player receives priority after it's cast." Accepting the
//! offer must put the hit directly onto the stack; the active player legitimately
//! retains priority (CR 117.3b) with the hit on the stack, and the opponent only
//! gets priority later via normal passing.
//!
//! These tests drive `apply()` end-to-end (CastSpell → PassPriority → the
//! CastOffer accept/decline) so that the `resolve_top` + CastOffer-accept gate is
//! exercised. They never call `resolve()` directly — that bypass is the exact
//! reason this class of bug shipped.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, CastingPermission, Effect, ReplacementDefinition, TargetFilter,
    TargetRef,
};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, PayCostKind, PendingCostMoveResume, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::{EtbTapState, Zone};

use crate::support::shared_card_db;

const THRUMMING_STONE_ORACLE: &str = "Spells you cast have ripple 4. (When you cast a spell, you may reveal the top four cards of your library. You may cast any revealed cards with the same name as the cast spell without paying their mana costs. Put the rest on the bottom of your library in any order.)";
const RAT_COLONY_ORACLE: &str = "Rat Colony gets +1/+0 for each other Rat you control named Rat Colony.\nA deck can have any number of cards named Rat Colony.";
const AETHERFLUX_RESERVOIR_ORACLE: &str = "Whenever you cast a spell, you gain 1 life for each spell you've cast this turn.\nPay 50 life: This artifact deals 50 damage to any target.";

/// CR 614.1a: a synthetic global Library-destination redirect installed as a
/// control — the terminal Ripple bottom batch only reorders cards already in
/// the library (CR 701.20b), so it must never consult it.
fn redirect_library_move_to(destination: Zone) -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::Moved)
        .destination_zone(Zone::Library)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                destination,
                origin: None,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        ))
}

fn red_pool(scenario: &mut GameScenario, count: usize) {
    let units: Vec<ManaUnit> = (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, units);
}

/// A high-mana-value nonland on the library top: a cascade/discover MISS,
/// because its MV is above the source MV (cascade) / discover N. It is exiled
/// before the real hit since `add_spell_to_library_top` inserts at the top.
fn high_mv_miss(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, name, true)
        .with_mana_cost(ManaCost::generic(9))
        .id()
}

/// Returns true when `obj` retains any `ExileWithAltCost` permission — the
/// lingering-grant leak this fix eliminates.
fn has_exile_alt_cost(state: &GameState, id: ObjectId) -> bool {
    state.objects[&id]
        .casting_permissions
        .iter()
        .any(|p| matches!(p, CastingPermission::ExileWithAltCost { .. }))
}

/// CR 702.60a: accept the "you may reveal the top N cards" prompt so the
/// same-named free-cast offers begin. Returns the events emitted by the accept
/// (the `CardsRevealed` publication rides this action, not the priority pass).
fn accept_ripple_reveal(runner: &mut engine::game::scenario::GameRunner) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RippleRevealChoice { .. }
        ),
        "expected the Ripple reveal prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the Ripple reveal")
        .events
}

fn choose_fumes_target(runner: &mut GameRunner, hit: ObjectId, target: ObjectId, cost: ObjectId) {
    let target = TargetRef::Object(target);
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, pending_cast, target_slots, .. }
            if pending_cast.object_id == hit && target_slots[0].legal_targets.contains(&target)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(&runner.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::ExilePermanent { .. }, choices, count: 1, ..
    } if choices.as_slice() == [cost]));
}

// CR 702.60a: the last hit is still part of the reveal until its cost is paid.
fn ripple_fumes_at_exile_cost() -> (GameRunner, ObjectId, ObjectId, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    typed_pool(&mut s, &[ManaType::Black; 3]);
    s.add_real_card(P0, "Thrumming Stone", Zone::Battlefield, db);
    let first = s.add_real_card(P0, "Necrotic Fumes", Zone::Hand, db);
    let hit = s.add_real_card(P0, "Necrotic Fumes", Zone::Library, db);
    let paid = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let cost = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let target = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let misses =
        ["Island", "Mountain", "Forest"].map(|name| s.add_real_card(P0, name, Zone::Library, db));
    let mut runner = s.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .cast(first)
        .target_object(target)
        .pay_cost_with(&[paid])
        .commit();
    assert_eq!(runner.state().objects[&paid].zone, Zone::Exile);
    runner.resolve_top();
    accept_ripple_reveal(&mut runner);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::CastOffer {
        player: P0, kind: CastOfferKind::Ripple { hit_card, remaining_hits, .. }
    } if *hit_card == hit && remaining_hits.is_empty())
    );
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .unwrap();
    choose_fumes_target(&mut runner, hit, target, cost);
    assert!(runner.state().pending_resolution_completion.is_none());
    (runner, first, hit, cost, misses.to_vec())
}

fn order_uncast_ripple_cards(runner: &mut GameRunner, expected: &[ObjectId]) {
    let WaitingFor::RippleBottomOrder {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected bottom order, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), expected.len());
    assert!(expected.iter().all(|id| cards.contains(id)));
    let order: Vec<_> = cards.iter().rev().copied().collect();
    runner
        .act(GameAction::SelectCards {
            cards: order.clone(),
        })
        .unwrap();
    assert!(runner.state().library_of(P0).iter().copied().eq(order));
    assert!(runner.state().pending_resolution_completion.is_none());
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn ripple_last_hit_cancel_at_queued_cost_bottoms_the_hit() {
    let (mut runner, first, hit, cost, mut misses) = ripple_fumes_at_exile_cost();
    runner.act(GameAction::CancelCast).unwrap();
    misses.push(hit);
    order_uncast_ripple_cards(&mut runner, &misses);
    assert_eq!(runner.state().objects[&cost].zone, Zone::Battlefield);
    assert!(!has_exile_alt_cost(runner.state(), hit));
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, first);
}

#[test]
fn ripple_last_hit_pays_queued_cost_before_bottom_order_and_retriggers_once() {
    let (mut runner, first, hit, cost, misses) = ripple_fumes_at_exile_cost();
    runner
        .act(GameAction::SelectCards { cards: vec![cost] })
        .unwrap();
    assert_eq!(runner.state().objects[&cost].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
    order_uncast_ripple_cards(&mut runner, &misses);
    // CR 603.3b: the hit's own ripple trigger goes above both spells.
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 3);
    assert_eq!((stack[0].id, stack[1].id), (first, hit));
    assert!(
        matches!(&stack[2].kind, StackEntryKind::TriggeredAbility { source_id, ability, .. }
        if *source_id == hit && matches!(ability.effect, Effect::Ripple { .. }))
    );
    assert!(runner.state().deferred_triggers.is_empty());
}

// CR 701.57a + CR 733.1: discover puts an uncast hit in hand and bottoms only the misses.
#[test]
fn discover_cancel_at_queued_cost_puts_the_hit_in_hand() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    red_pool(&mut s, 4);
    let appraiser = s.add_real_card(P0, "Geological Appraiser", Zone::Hand, db);
    let target = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let miss = s.add_real_card(P0, "Forest", Zone::Library, db);
    let hit = s.add_real_card(P0, "Necrotic Fumes", Zone::Library, db);
    let deep = s.add_real_card(P0, "Mountain", Zone::Library, db);
    let mut runner = s.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().players[0].library = vec![miss, hit, deep].into();
    runner.cast(appraiser).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::CastOffer {
        player: P0, kind: CastOfferKind::Discover { hit_card, .. }
    } if *hit_card == hit)
    );
    runner
        .act(GameAction::DiscoverChoice {
            choice: CastChoice::Cast,
        })
        .unwrap();
    choose_fumes_target(&mut runner, hit, target, appraiser);
    assert_eq!(runner.state().objects[&miss].zone, Zone::Exile);
    runner.act(GameAction::CancelCast).unwrap();
    let state = runner.state();
    assert_eq!(state.objects[&hit].zone, Zone::Hand);
    assert!(!has_exile_alt_cost(state, hit));
    assert!(state.library_of(P0).iter().copied().eq([deep, miss]));
    assert_eq!(state.objects[&appraiser].zone, Zone::Battlefield);
    assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 702.60a-b + CR 603.3b: a Ripple-found Rat Colony is cast while the
/// parent Ripple still has another offer open. Its own Ripple trigger must be
/// deferred, then put above the newly cast spell after that parent finishes.
#[test]
fn thrumming_stone_ripple_retriggers_for_each_cast_rat_colony() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);

    let stone = scenario
        .add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE)
        .id();
    let rat_a = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    // Add bottom first: Ripple reveals B then C, leaving C available for B's
    // own trigger after A's outstanding offer is declined.
    let rat_c = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let rat_b = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        engine::game::zones::remove_from_zone(state, rat_b, Zone::Hand, P0);
        engine::game::zones::add_to_zone(state, rat_b, Zone::Library, P0);
        state.objects.get_mut(&rat_b).expect("rat B").zone = Zone::Library;
        engine::game::zones::remove_from_zone(state, rat_c, Zone::Hand, P0);
        engine::game::zones::add_to_zone(state, rat_c, Zone::Library, P0);
        state.objects.get_mut(&rat_c).expect("rat C").zone = Zone::Library;
    }
    assert!(
        !runner.state().objects[&stone].static_definitions.is_empty(),
        "exact Thrumming Stone Oracle text must parse to its static Ripple grant"
    );
    assert!(
        !runner.state().objects[&rat_a].static_definitions.is_empty(),
        "exact Rat Colony Oracle text must parse both of its static abilities"
    );
    assert!(
        runner.state().objects[&rat_a]
            .abilities
            .iter()
            .all(|ability| { !matches!(ability.effect.as_ref(), Effect::Unimplemented { .. }) }),
        "exact Rat Colony Oracle text must not leak an unimplemented spell ability"
    );

    let card_id = runner.state().objects[&rat_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Rat Colony");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_b
    ));
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast first revealed Rat Colony");

    // B was announced, but A's Ripple resolution is still offering C. B's
    // trigger must be parked rather than lost or placed early.
    assert_eq!(runner.state().objects[&rat_b].zone, Zone::Stack);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_c
    ));
    assert!(
        !runner.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, ability, .. }
                if *source_id == rat_b && matches!(ability.effect, Effect::Ripple { .. })
        )),
        "B's Ripple trigger cannot be put on the stack before A's Ripple finishes"
    );

    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast A's final revealed Rat Colony");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OrderTriggers { ref triggers, .. } if triggers.len() == 2
    ));
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order the combined B/C Ripple trigger batch");
    let retrigger_sources: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } if matches!(ability.effect, Effect::Ripple { .. }) => Some(*source_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        retrigger_sources.iter().filter(|&&id| id == rat_b).count(),
        1,
        "B's parked Ripple must join the terminal cast batch exactly once"
    );
    assert_eq!(
        retrigger_sources.iter().filter(|&&id| id == rat_c).count(),
        1,
        "C's SpellCast Ripple must join B's parked trigger before either is ordered"
    );
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "the terminal accepted cast must settle the one deferred trigger batch"
    );
    assert!(
        runner.state().pending_resolution_completion.is_none(),
        "the terminal settlement marker must clear only after C is announced"
    );
    let b_stack_index = runner
        .state()
        .stack
        .iter()
        .position(|entry| entry.id == rat_b)
        .expect("B remains on the stack beneath its trigger");
    let c_stack_index = runner
        .state()
        .stack
        .iter()
        .position(|entry| entry.id == rat_c)
        .expect("C remains on the stack beneath its trigger");
    let first_retrigger_index = runner
        .state()
        .stack
        .iter()
        .position(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, ability, .. }
                    if (*source_id == rat_b || *source_id == rat_c)
                        && matches!(ability.effect, Effect::Ripple { .. })
            )
        })
        .expect("the combined Ripple trigger batch is on the stack");
    assert!(
        first_retrigger_index > b_stack_index && first_retrigger_index > c_stack_index,
        "the combined B/C trigger batch must be above both cast Rat Colonies"
    );
    assert_eq!(runner.state().objects[&rat_c].zone, Zone::Stack);
}

/// CR 702.60a + CR 603.3b + CR 701.20b: a terminal accepted Ripple cast whose
/// miss bottom batch is an in-library reorder (no zone change, so competing
/// Library-destination replacements never prompt) still puts B/C's
/// exactly-once Ripple triggers above both spells after the final cast completes.
#[test]
fn thrumming_stone_terminal_ripple_bottom_reorder_consults_no_replacement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);
    scenario.add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE);
    let rat_a = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let rat_c = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let miss = scenario
        .add_spell_to_hand_from_oracle(P0, "Terminal Ripple Miss", true, "Draw a card.")
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let rat_b = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    for (name, destination) in [
        ("Ripple Library Redirect to Hand", Zone::Hand),
        ("Ripple Library Redirect to Graveyard", Zone::Graveyard),
    ] {
        scenario
            .add_creature(P0, name, 0, 0)
            .as_enchantment()
            .with_replacement_definition(redirect_library_move_to(destination));
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        for id in [rat_b, miss, rat_c] {
            engine::game::zones::remove_from_zone(state, id, Zone::Hand, P0);
            engine::game::zones::add_to_zone(state, id, Zone::Library, P0);
            state.objects.get_mut(&id).expect("library card").zone = Zone::Library;
        }
    }

    let card_id = runner.state().objects[&rat_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Rat Colony");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_b
    ));
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept B");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_c
    ));

    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept terminal C; the in-library bottom placement does not pause");
    // CR 701.20b + CR 401.4: the missed cards are already in the library, so
    // putting them on the bottom is a reorder, not a zone change — the global
    // Library-destination redirects installed above never get to prompt.
    assert_eq!(runner.state().objects[&miss].zone, Zone::Library);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OrderTriggers { ref triggers, .. } if triggers.len() == 2
    ));
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order the combined B/C Ripple trigger batch");
    let retrigger_sources: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } if matches!(ability.effect, Effect::Ripple { .. }) => Some(*source_id),
            _ => None,
        })
        .collect();
    for id in [rat_b, rat_c] {
        assert_eq!(
            retrigger_sources
                .iter()
                .filter(|&&source| source == id)
                .count(),
            1,
            "each accepted Ripple cast must contribute exactly one trigger"
        );
        let spell_index = runner
            .state()
            .stack
            .iter()
            .position(|entry| entry.id == id)
            .expect("accepted Rat remains on the stack");
        let trigger_index = runner
            .state()
            .stack
            .iter()
            .position(|entry| {
                matches!(
                    &entry.kind,
                    StackEntryKind::TriggeredAbility { source_id, ability, .. }
                        if *source_id == id && matches!(ability.effect, Effect::Ripple { .. })
                )
            })
            .expect("accepted Rat's Ripple trigger is on the stack");
        assert!(
            trigger_index > spell_index,
            "trigger must be above its spell"
        );
    }
    assert!(runner.state().deferred_triggers.is_empty());
    assert!(runner.state().pending_resolution_completion.is_none());
    assert!(runner.state().active_batch_delivery().is_none());
}

/// CR 603.2 + CR 603.3b + CR 608.2g + CR 616.1: terminal Ripple settlement
/// must not re-collect the resumed final cast merely because the earlier,
/// parked observer is a different source. Aetherflux Reservoir is a distinct
/// battlefield source, so its exactly-once B/C triggers prove the synthetic
/// terminal SpellCast collector keys on the event, not `source_id == final_cast`.
#[test]
fn terminal_ripple_collects_distinct_spell_cast_observer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);
    let observer = scenario
        .add_creature_from_oracle(
            P0,
            "Aetherflux Reservoir",
            0,
            0,
            AETHERFLUX_RESERVOIR_ORACLE,
        )
        .as_enchantment()
        .id();
    let rat_a = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .with_keyword(engine::types::keywords::Keyword::Ripple(4))
        .id();
    let rat_c = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let miss = scenario
        .add_spell_to_hand_from_oracle(P0, "Terminal Observer Miss", true, "Draw a card.")
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let rat_b = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    for (name, destination) in [
        ("Observer Library Redirect to Hand", Zone::Hand),
        ("Observer Library Redirect to Graveyard", Zone::Graveyard),
    ] {
        scenario
            .add_creature(P0, name, 0, 0)
            .as_enchantment()
            .with_replacement_definition(redirect_library_move_to(destination));
    }

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        for id in [rat_b, miss, rat_c] {
            engine::game::zones::remove_from_zone(state, id, Zone::Hand, P0);
            engine::game::zones::add_to_zone(state, id, Zone::Library, P0);
            state.objects.get_mut(&id).expect("library card").zone = Zone::Library;
        }
    }
    assert!(
        runner.state().objects[&observer]
            .trigger_definitions
            .as_slice()
            .iter()
            .any(|trigger| matches!(
                trigger.definition.mode,
                engine::types::triggers::TriggerMode::SpellCast
            )),
        "exact Aetherflux Reservoir Oracle text must parse to its SpellCast observer"
    );
    assert_ne!(
        observer, rat_c,
        "the observer must be a distinct battlefield object from the terminal Rat"
    );

    let card_id = runner.state().objects[&rat_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Rat Colony");

    // Put Aetherflux's initial-cast trigger below A's Ripple so it remains a
    // live, distinct observer while Ripple performs the terminal free cast.
    let initial_order = match &runner.state().waiting_for {
        WaitingFor::OrderTriggers { triggers, .. } => {
            let observer_index = triggers
                .iter()
                .position(|trigger| trigger.source_id == observer)
                .expect("Aetherflux observes the initial Rat cast");
            let ripple_index = triggers
                .iter()
                .position(|trigger| trigger.source_id == rat_a)
                .expect("Rat A's granted Ripple observes its own cast");
            vec![observer_index, ripple_index]
        }
        waiting_for => panic!("expected initial observer/Ripple ordering, got {waiting_for:?}"),
    };
    runner
        .act(GameAction::OrderTriggers {
            order: initial_order,
        })
        .expect("place initial observer below Ripple");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_b
    ));

    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept B while A's Ripple still offers C");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { hit_card, .. },
            ..
        } if hit_card == rat_c
    ));
    assert_eq!(
        runner
            .state()
            .deferred_triggers
            .iter()
            .filter(|context| context.pending.source_id == observer)
            .count(),
        1,
        "B's observer trigger must park while A's Ripple keeps offering cards"
    );

    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept terminal C; the in-library bottom placement does not pause");
    // CR 701.20b + CR 401.4: the missed card is already in the library, so the
    // bottom placement is a reorder and the Library-destination redirects
    // installed above never prompt.
    assert_eq!(runner.state().objects[&miss].zone, Zone::Library);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let first_accepted_rat_index = runner
        .state()
        .stack
        .iter()
        .position(|entry| entry.id == rat_b)
        .expect("B remains on the stack");
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .skip(first_accepted_rat_index + 1)
            .filter(|entry| entry.source_id == observer)
            .count(),
        2,
        "Aetherflux contributes exactly one observer trigger for each accepted B/C cast"
    );
}

/// CR 113.2c + CR 702.60b: two independent Thrumming Stones grant two Ripple
/// instances, each of which must become a distinct trigger when a Rat is cast.
#[test]
fn two_thrumming_stones_preserve_two_ripple_instances() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);
    scenario.add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE);
    scenario.add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE);
    let rat = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&rat].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Rat Colony");
    let ripple_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, ability, .. }
                    if *source_id == rat && matches!(ability.effect, Effect::Ripple { count: 4 })
            )
        })
        .count();
    assert_eq!(
        ripple_triggers, 2,
        "two Stones must create two Ripple triggers"
    );
}

/// CR 608.2g + CR 702.85a: accepting a cascade offer casts the hit DURING
/// resolution — the hit lands on the stack (not in Exile with a lingering
/// permission), and priority stays with the active player.
#[test]
fn cascade_accept_casts_hit_during_resolution() {
    // {2}{R} = MV 3 source.
    let cascade_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    };
    // {R} = MV 1 nonland hit (< source MV 3).
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 3);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cascade Sorcery", false, "Cascade")
        .with_mana_cost(cascade_cost)
        .id();
    let hit = scenario
        .add_spell_to_library_top(P0, "Cheap Hit", true)
        .with_mana_cost(hit_cost)
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    // The cascade offer is pending.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Cascade { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "expected a pending cascade CastOffer; got {:?}",
        runner.state().waiting_for
    );

    let result = runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept cascade offer");

    // CR 608.2g: the hit is cast DURING resolution — it is on the stack, NOT in
    // Exile with a lingering permission.
    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Stack,
        "accepting cascade must put the hit on the stack during resolution; \
         zone = {:?}",
        runner.state().objects[&hit].zone
    );
    assert!(
        !has_exile_alt_cost(runner.state(), hit),
        "the hit must not retain a lingering ExileWithAltCost permission"
    );

    // CR 117.3b: the active player retains priority with the hit on the stack;
    // the opponent does NOT get priority here.
    assert_eq!(
        result.waiting_for,
        WaitingFor::Priority { player: P0 },
        "active player must retain priority after the cast"
    );
    assert_ne!(
        result.waiting_for,
        WaitingFor::Priority { player: P1 },
        "opponent must not receive priority right after the cast"
    );
    assert_eq!(runner.state().priority_player, P0);
}

/// REPRO (Sleight of Hand no-op): the hit has a real SPELL ability_def (not a
/// keyword), so it exercises the full `continue_with_prepared` path rather than
/// the ability-less fast path every other test here uses. This is the path the
/// in-game Sleight of Hand cascade hit takes.
#[test]
fn cascade_hit_with_spell_ability_casts_during_resolution() {
    let cascade_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    };
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 3);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tumbling Spell", false, "Cascade")
        .with_mana_cost(cascade_cost)
        .id();
    // Hit is a SORCERY (is_instant: false) with Sleight of Hand's resolution-
    // CHOICE effect — the in-game card that no-op'd on accept. A sorcery hit is
    // SORCERY-SPEED, so casting it mid-resolution (stack non-empty) hits the
    // `check_spell_timing` "stack is empty" gate UNLESS CR 608.2g is honored.
    // Every other test here used `is_instant: true`, which has no timing gate —
    // the fixture path-divergence that let this ship.
    let hit = scenario
        .add_spell_to_library_top(P0, "Cantrip Hit", false)
        .with_mana_cost(hit_cost)
        .from_oracle_text(
            "Look at the top two cards of your library. Put one of them into \
             your hand and the other on the bottom of your library.",
        )
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    let result = runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept cascade offer for a hit with a spell ability");

    // The hit (a real spell with a resolution-choice ability_def) must land on
    // the stack via the full `continue_with_prepared` path — not the ability-less
    // `continue_with_no_ability` shortcut the sibling tests happen to exercise.
    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Stack,
        "a hit WITH a spell ability must also be cast onto the stack; \
         zone = {:?}, waiting_for = {:?}",
        runner.state().objects[&hit].zone,
        result.waiting_for,
    );
    // CR 117.3b: the active player retains priority with the hit on the stack —
    // NOT a leftover sub-prompt the frontend can't render (would read as a no-op).
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { player } if player == P0),
        "post-accept must be Priority for the active player, got {:?}",
        result.waiting_for
    );
}

/// V1 REGRESSION GUARD (CR 608.2g): the hit's OWN cast-triggered abilities must
/// fire when it is cast during resolution. Here the hit ITSELF has Cascade — its
/// inner cascade must exile a card and present an inner offer, proving
/// `run_post_action_pipeline` ran and cast-triggers were not dropped (the
/// regression PR #1728 guards against bypassing the pipeline).
#[test]
fn cascade_hit_cast_triggers_fire_during_resolution() {
    // Outer source {3}{R} = MV 4.
    let outer_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 3,
    };
    // Hit {1}{R} = MV 2 (< 4) and ITSELF has Cascade.
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 1,
    };
    // Inner cascade hit {R} = MV 1 (< 2).
    let inner_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 4);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Outer Cascade", false, "Cascade")
        .with_mana_cost(outer_cost)
        .id();
    // Library order: `add_spell_to_library_top` inserts at the front, so the
    // last card added is on top. We want top-to-bottom: [hit (MV2, Cascade),
    // inner (MV1)]. Add `inner` first, then `hit`, so `hit` is exiled first by
    // the OUTER cascade and its OWN cascade then digs to `inner`.
    let inner = scenario
        .add_spell_to_library_top(P0, "Inner Hit", true)
        .with_mana_cost(inner_cost)
        .id();
    let hit = scenario
        .add_spell_to_library_top(P0, "Cascading Hit", true)
        .with_mana_cost(hit_cost)
        .from_oracle_text("Cascade")
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast outer");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    // Outer cascade offers `hit`.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Cascade { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "expected outer cascade offer for the hit; got {:?}",
        runner.state().waiting_for
    );

    // Accept — the hit is cast during resolution; its own Cascade cast-trigger
    // must FIRE (go on the stack) as `run_post_action_pipeline` processes the
    // SpellCast event. The trigger lands above the still-resolving outer cascade
    // and does not resolve until priority is passed, so we assert it is present
    // on the stack rather than already resolved.
    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept outer cascade");

    // CR 608.2g + CR 702.85c: the hit's Cascade cast-trigger fired and is on the
    // stack as a triggered ability sourced from the hit. If the pipeline had been
    // bypassed (the regression PR #1728 guards against this), this trigger would
    // never have been collected.
    let cascade_trigger_on_stack = runner.state().stack.iter().any(|entry| {
        matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, ability, .. }
                if *source_id == hit && ability.effect == Effect::Cascade
        )
    });

    // Stronger end-to-end guard: pass priority so the inner cascade trigger
    // resolves. It must dig and exile `inner` (the inner cascade hit) and/or
    // present an inner cascade offer — conclusive evidence the cast-trigger not
    // only fired but ran its effect.
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    let inner_exiled = runner.state().objects[&inner].zone == Zone::Exile;
    let inner_offer_pending = matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Cascade { hit_card, .. },
            ..
        } if hit_card == inner
    );

    assert!(
        cascade_trigger_on_stack || inner_exiled || inner_offer_pending,
        "the hit's own Cascade cast-trigger must fire during resolution \
         (cascade_trigger_on_stack={cascade_trigger_on_stack}, \
         inner_exiled={inner_exiled}, inner_offer_pending={inner_offer_pending}); \
         waiting_for={:?}",
        runner.state().waiting_for
    );
}

/// CR 702.85a: caster declines the cascade offer — the hit and all misses go to
/// the bottom of the library together.
#[test]
fn cascade_decline_bottoms_hit_and_misses() {
    let cascade_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    };
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 3);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cascade Sorcery", false, "Cascade")
        .with_mana_cost(cascade_cost)
        .id();
    // Hit added first (ends up below), then a high-MV nonland miss on top so it
    // is exiled (and missed) before the cascade reaches the hit.
    let hit = scenario
        .add_spell_to_library_top(P0, "Cheap Hit", true)
        .with_mana_cost(hit_cost)
        .id();
    let miss = high_mv_miss(&mut scenario, "High MV Miss");

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline cascade");

    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Library,
        "declined cascade hit must go to the library bottom"
    );
    assert_eq!(
        runner.state().objects[&miss].zone,
        Zone::Library,
        "cascade misses must go to the library bottom"
    );
}

/// CR 701.57a: discover decline — the hit goes to the discovering player's HAND
/// (not the library), and the misses go to the library bottom.
#[test]
fn discover_decline_sends_hit_to_hand() {
    let discover_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 2,
    };
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );

    let spell = scenario
        // The card NAME must not contain "Discover": self-ref normalization
        // rewrites the card's own name tokens to `~` BEFORE effect parsing, so a
        // "Discover …"-named card turns its "Discover 3." line into "~ 3." and
        // parses to `Effect::Unimplemented`. Real discover cards (e.g. Daring
        // Discovery) are unaffected because their name yields no "Discover" token.
        .add_spell_to_hand_from_oracle(P0, "Cavern Ritual", false, "Discover 3.")
        .with_mana_cost(discover_cost)
        .id();
    // Library top-to-bottom: [high-MV miss, hit (MV1 <= N=3)].
    let hit = scenario
        .add_spell_to_library_top(P0, "Discovered Hit", true)
        .with_mana_cost(hit_cost)
        .id();
    let miss = high_mv_miss(&mut scenario, "High MV Miss");

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast discover");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Discover { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "expected a discover CastOffer; got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DiscoverChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline discover");

    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Hand,
        "declined discover hit must go to the discovering player's hand (CR 701.57a)"
    );
    assert_eq!(
        runner.state().objects[&miss].zone,
        Zone::Library,
        "discover misses must go to the library bottom"
    );
}

/// CR 701.57a: discover accept where the hit's MV is EXACTLY N (3) — the gate
/// is `<= N` (LE), so a hit with MV == N must be cast onto the stack. This
/// proves the discover gate uses LE, not the cascade `< source` (LT) bound.
#[test]
fn discover_accept_hit_mv_equals_n_casts_to_stack() {
    let discover_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 2,
    };
    // Hit MV == N == 3 ({2}{U}). Cast for free (cost zeroed), so the empty pool
    // after the discover spell is fine.
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 2,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );

    let spell = scenario
        // The card NAME must not contain "Discover": self-ref normalization
        // rewrites the card's own name tokens to `~` BEFORE effect parsing, so a
        // "Discover …"-named card turns its "Discover 3." line into "~ 3." and
        // parses to `Effect::Unimplemented`. Real discover cards (e.g. Daring
        // Discovery) are unaffected because their name yields no "Discover" token.
        .add_spell_to_hand_from_oracle(P0, "Cavern Ritual", false, "Discover 3.")
        .with_mana_cost(discover_cost)
        .id();
    let hit = scenario
        .add_spell_to_library_top(P0, "MV3 Hit", true)
        .with_mana_cost(hit_cost)
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast discover");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Discover { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "expected a discover CastOffer; got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DiscoverChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept discover");

    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Stack,
        "discover hit with MV == N (LE gate) must be cast onto the stack; \
         zone = {:?}",
        runner.state().objects[&hit].zone
    );
    assert!(
        !has_exile_alt_cost(runner.state(), hit),
        "the cast hit must not retain a lingering ExileWithAltCost permission"
    );
}

// NOTE — pipeline X-rejection cases intentionally omitted. The brief's cases 3
// and 6a (an `{X}` cascade/discover hit whose chosen X pushes the resulting MV
// past the gate → rejection) are NOT reachable through the cast-during-resolution
// pipeline. Casting a hit "without paying its mana cost" zeroes the cost in
// `prepare_spell_cast_with_variant_override`, so the `{X}` shard is gone before
// `cost_has_x` is consulted — X is never prompted and is forced to 0
// (CR 107.3b: X is 0 unless an effect sets it). A free-cast hit's resulting MV
// therefore equals its printed MV, which already satisfied the gate at exile
// time, so the resulting-MV rejection can never fire on this path. The
// `evaluate_cascade_constraint_with_resulting_mv` rejection + chosen-X logic is
// still correct and is exercised at the `finalize_cast_with_phyrexian_choices`
// boundary by the `casting_costs.rs` unit tests (which set `chosen_x` directly
// for the standing Maralen/Beseech permission path).

/// CR 608.2g leak closure: accepting a cast-during-resolution offer and letting
/// the stack resolve must leave NO exiled object retaining an
/// `ExileWithAltCost` permission.
#[test]
fn accept_then_resolve_leaves_no_lingering_permission() {
    let cascade_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    };
    let hit_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 3);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cascade Sorcery", false, "Cascade")
        .with_mana_cost(cascade_cost)
        .id();
    let hit = scenario
        .add_spell_to_library_top(P0, "Cheap Hit", true)
        .with_mana_cost(hit_cost)
        .id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept cascade");

    runner.advance_until_stack_empty();

    let leaked: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, obj)| {
            obj.zone == Zone::Exile
                && obj
                    .casting_permissions
                    .iter()
                    .any(|p| matches!(p, CastingPermission::ExileWithAltCost { .. }))
        })
        .map(|(id, _)| *id)
        .collect();
    assert!(
        leaked.is_empty(),
        "no exiled object may retain an ExileWithAltCost permission after the \
         stack resolves; leaked = {leaked:?}"
    );
    let _ = hit;
}

// ---------------------------------------------------------------------------
// CR 702.60a + CR 701.20b: Ripple's in-library reveal — the revealed top-N
// cards STAY in the library, are published to every viewer for the duration of
// the same-named free-cast offer, and the non-cast ones are put on the bottom.
// The pre-fix implementation exiled the reveal and never published it, so
// "Ripple reveals no cards" — these lock the visible reveal + the residency.
// ---------------------------------------------------------------------------

/// Fill `P0`'s mana pool with one unit per listed `ManaType`.
fn typed_pool(scenario: &mut GameScenario, types: &[ManaType]) {
    let units: Vec<ManaUnit> = types
        .iter()
        .map(|t| ManaUnit::new(*t, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, units);
}

fn cards_revealed_events(
    events: &[GameEvent],
) -> Vec<(engine::types::player::PlayerId, Vec<ObjectId>)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.clone())),
            _ => None,
        })
        .collect()
}

/// The Surging spells all target something; satisfy the CR 601.2c target
/// prompt with a player target when the announcement raises one.
fn choose_player_target_if_pending(
    runner: &mut engine::game::scenario::GameRunner,
    target: engine::types::player::PlayerId,
) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(target)),
            })
            .expect("choose the spell's player target");
    }
}

/// CR 702.60a: "you **may** reveal the top N cards." Declining the initial
/// reveal leaves the library completely untouched — no `CardsRevealed`, no
/// `revealed_cards` publication, no reordering.
#[test]
fn surging_flame_ripple_decline_reveal_leaves_library_untouched() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    typed_pool(&mut scenario, &[ManaType::Red, ManaType::Red]);

    let spell = scenario.add_real_card(P0, "Surging Flame", Zone::Hand, db);
    let top = [
        scenario.add_real_card(P0, "Surging Flame", Zone::Library, db),
        scenario.add_real_card(P0, "Mountain", Zone::Library, db),
        scenario.add_real_card(P0, "Mountain", Zone::Library, db),
        scenario.add_real_card(P0, "Island", Zone::Library, db),
    ];
    for _ in 0..5 {
        scenario.add_real_card(P1, "Plains", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let library_before: Vec<ObjectId> = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .library
        .iter()
        .copied()
        .collect();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Flame");
    choose_player_target_if_pending(&mut runner, P1);
    let mut events = Vec::new();
    events.extend(
        runner
            .act(GameAction::PassPriority)
            .expect("p0 pass")
            .events,
    );
    events.extend(
        runner
            .act(GameAction::PassPriority)
            .expect("p1 pass")
            .events,
    );

    // The reveal decision is pending.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::RippleRevealChoice { count: 4, .. }
    ));

    // CR 702.60a: decline the reveal.
    let decline_events = runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline the Ripple reveal")
        .events;

    // Nothing was revealed or published, on either action.
    for evs in [&events, &decline_events] {
        assert!(cards_revealed_events(evs).is_empty());
    }
    for id in top {
        assert!(!runner.state().revealed_cards.contains(&id));
        assert_eq!(runner.state().objects[&id].zone, Zone::Library);
    }
    // The library order is byte-for-byte identical.
    let library_after: Vec<ObjectId> = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(library_before, library_after);
    // The Ripple trigger has finished — priority is back.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 702.60a + CR 701.20b: casting a real printed Ripple card publishes its
/// in-library top-N reveal and offers the same-named card for a free cast.
/// CR 608.2d: after the free-cast offers, the controller announces the
/// bottom-placement order for the uncast pile — here a REVERSED permutation.
#[test]
fn surging_dementia_ripple_reveal_offer_then_controller_orders_bottom() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    typed_pool(&mut scenario, &[ManaType::Black, ManaType::Black]);

    let spell = scenario.add_real_card(P0, "Surging Dementia", Zone::Hand, db);
    // Library top -> bottom.
    let hit = scenario.add_real_card(P0, "Surging Dementia", Zone::Library, db);
    let miss_a = scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    let miss_b = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let miss_c = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let deep = scenario.add_real_card(P0, "Plains", Zone::Library, db);
    for _ in 0..5 {
        scenario.add_real_card(P1, "Plains", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Dementia");
    choose_player_target_if_pending(&mut runner, P1);
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    assert!(runner.state().objects[&spell]
        .cast_spell_keywords
        .iter()
        .any(|k| matches!(k, engine::types::keywords::Keyword::Ripple(4))));

    // CR 702.60a: accept the optional reveal — the pile is published here.
    let reveal_events = accept_ripple_reveal(&mut runner);
    let revealed = cards_revealed_events(&reveal_events);
    assert_eq!(revealed.len(), 1, "one CardsRevealed for the whole reveal");
    assert_eq!(revealed[0].0, P0);
    assert_eq!(revealed[0].1, vec![hit, miss_a, miss_b, miss_c]);

    // CR 701.20b: still in the library; the 5th card is untouched.
    for id in [hit, miss_a, miss_b, miss_c, deep] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Library);
    }
    // CR 701.20a: public to every viewer.
    let p1_view = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
    for id in [hit, miss_a, miss_b, miss_c] {
        assert!(runner.state().revealed_cards.contains(&id));
        assert_ne!(
            p1_view.objects[&id].name, "Hidden Card",
            "the opponent can read the revealed pile"
        );
    }
    assert!(!runner.state().revealed_cards.contains(&deep));

    // CR 702.60a: the same-named library card is offered.
    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            kind:
                CastOfferKind::Ripple {
                    hit_card,
                    revealed_misses,
                    ..
                },
            ..
        } => {
            assert_eq!(*hit_card, hit);
            assert_eq!(revealed_misses, &vec![miss_a, miss_b, miss_c]);
        }
        other => panic!("expected a Ripple CastOffer, got {other:?}"),
    }

    // Decline the free cast — all four uncast cards go to the bottom order step.
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline the Ripple free cast");

    let order = match &runner.state().waiting_for {
        WaitingFor::RippleBottomOrder { player, cards, .. } => {
            assert_eq!(*player, P0);
            // The offered pile is the uncast reveal (misses + the declined hit).
            let mut sorted = cards.clone();
            sorted.sort();
            let mut expected = vec![miss_a, miss_b, miss_c, hit];
            expected.sort();
            assert_eq!(sorted, expected);
            cards.clone()
        }
        other => panic!("expected RippleBottomOrder, got {other:?}"),
    };

    // CR 608.2d: submit a REVERSED permutation — not the offered order.
    let reversed: Vec<ObjectId> = order.iter().rev().copied().collect();
    assert_ne!(reversed, order, "the fixture must exercise a real reorder");
    runner
        .act(GameAction::SelectCards {
            cards: reversed.clone(),
        })
        .expect("submit the Ripple bottom order");

    // The library bottom is exactly the submitted permutation, beneath `deep`.
    let library: Vec<ObjectId> = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(library.first().copied(), Some(deep));
    assert_eq!(
        &library[library.len() - reversed.len()..],
        reversed.as_slice()
    );
    // Reveal ended once the cards were reordered (CR 701.20d).
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    for id in [hit, miss_a, miss_b, miss_c] {
        assert!(!runner.state().revealed_cards.contains(&id));
    }
}

/// CR 702.60a + CR 608.2d: with no same-named card revealed, the whole pile
/// still routes through the controller bottom-order prompt (the "no-hit path").
/// A non-reveal-order permutation is honored.
#[test]
fn surging_flame_ripple_no_match_routes_through_bottom_order() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    typed_pool(&mut scenario, &[ManaType::Red, ManaType::Red]);

    let spell = scenario.add_real_card(P0, "Surging Flame", Zone::Hand, db);
    let m0 = scenario.add_real_card(P0, "Mountain", Zone::Library, db);
    let m1 = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let m2 = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let m3 = scenario.add_real_card(P0, "Plains", Zone::Library, db);
    for _ in 0..5 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Flame");
    choose_player_target_if_pending(&mut runner, P1);
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");

    // Accept the reveal — no hit, so straight to the bottom-order prompt.
    let reveal_events = accept_ripple_reveal(&mut runner);
    let revealed = cards_revealed_events(&reveal_events);
    assert_eq!(revealed.len(), 1);
    assert_eq!(revealed[0].1, vec![m0, m1, m2, m3]);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Ripple { .. },
                ..
            }
        ),
        "no same-named card means no free-cast offer"
    );

    let cards = match &runner.state().waiting_for {
        WaitingFor::RippleBottomOrder { cards, .. } => cards.clone(),
        other => panic!("no-hit Ripple must still prompt for the bottom order, got {other:?}"),
    };
    assert_eq!(cards, vec![m0, m1, m2, m3]);

    // Submit a rotation — distinct from the revealed order.
    let permuted = vec![m2, m0, m3, m1];
    runner
        .act(GameAction::SelectCards {
            cards: permuted.clone(),
        })
        .expect("submit the no-hit Ripple bottom order");

    let library: Vec<ObjectId> = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(
        library, permuted,
        "the whole library is the submitted order"
    );
    // Rejecting a bad permutation.
    // (fresh state check omitted — validation is unit-covered in engine_resolution_choices)
}

/// CR 702.60a + CR 701.20a: when a Ripple-found Rat Colony's own Ripple trigger
/// reveals cards, every viewer — including the controller ordering them —
/// sees the revealed pile face-up at the bottom-order step.
#[test]
fn nested_ripple_bottom_order_cards_are_visible_to_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);
    scenario.add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE);
    let rat_a = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let rat_b = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let misses: Vec<ObjectId> = ["Miss One", "Miss Two", "Miss Three"]
        .iter()
        .map(|name| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, true, "Draw a card.")
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        for id in std::iter::once(rat_b).chain(misses.iter().copied()) {
            engine::game::zones::remove_from_zone(state, id, Zone::Hand, P0);
            engine::game::zones::add_to_zone(state, id, Zone::Library, P0);
            state.objects.get_mut(&id).expect("library card").zone = Zone::Library;
        }
    }

    let card_id = runner.state().objects[&rat_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Rat Colony");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast revealed Rat Colony");

    // Drive past the parent's bottom-order prompt to the nested Ripple's.
    let mut bottom_orders = 0;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::RippleBottomOrder { cards, .. } => {
                let view = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
                for id in &cards {
                    assert!(
                        !view.objects[id].face_down,
                        "revealed Ripple card {id:?} must not be hidden from its controller"
                    );
                }
                let opp = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
                for id in &cards {
                    assert!(!opp.objects[id].face_down, "{id:?} hidden from opponent");
                }
                bottom_orders += 1;
                if bottom_orders == 2 {
                    return;
                }
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("order parent's bottom pile");
            }
            WaitingFor::RippleRevealChoice { .. } => {
                accept_ripple_reveal(&mut runner);
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never reached a nested RippleBottomOrder");
}

fn ripple_shock_at_offered_target_selection() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    const SHOCK: &str = "Shock deals 2 damage to any target.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario.add_creature_from_oracle(
        P0,
        "Xanathar, Guild Kingpin",
        5,
        6,
        "At the beginning of your upkeep, choose target opponent. Until end of turn, that player can't cast spells, you may look at the top card of their library any time, you may play the top card of their library, and you may spend mana as though it were mana of any color to cast spells this way.",
    );
    let bell = scenario
        .add_artifact_from_oracle(P0, "Temple Bell", "{T}: Each player draws a card.")
        .id();
    let next_top = scenario.add_land_to_library_top(P1, "Forest").id();
    scenario.add_land_to_library_top(P1, "Island");
    for _ in 0..2 {
        scenario.add_land_from_oracle(P0, "Mountain", "{T}: Add {R}.");
    }
    scenario.add_artifact_from_oracle(P0, "Thrumming Stone", THRUMMING_STONE_ORACLE);
    let red_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };
    let shock_a = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
        .with_mana_cost(red_cost.clone())
        .id();
    let shock_b = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
        .with_mana_cost(red_cost.clone())
        .id();
    let later_shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
        .with_mana_cost(red_cost)
        .id();
    let misses: Vec<ObjectId> = ["Miss One", "Miss Two", "Miss Three"]
        .iter()
        .map(|name| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, true, "Draw a card.")
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("advance to upkeep");
    }
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().stack.len(), 1, "Xanathar's upkeep trigger");
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Xanathar's trigger");
    }
    assert!(runner.state().stack.is_empty());
    {
        let state = runner.state_mut();
        for id in std::iter::once(shock_b).chain(misses.iter().copied()) {
            engine::game::zones::remove_from_zone(state, id, Zone::Hand, P0);
            engine::game::zones::add_to_zone(state, id, Zone::Library, P0);
            state.objects.get_mut(&id).expect("library card").zone = Zone::Library;
        }
    }
    let card_id = runner.state().objects[&shock_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: shock_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Shock");
    for _ in 0..6 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("target first Shock");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::RippleRevealChoice { .. } => break,
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast revealed Shock");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "free Ripple cast must pause for its target, got {:?}",
        runner.state().waiting_for
    );
    (runner, later_shock, bell, next_top)
}

/// CR 702.60a + CR 701.20a: a Ripple free cast that pauses for target
/// selection must keep the pile revealed when the bottom-order prompt opens.
#[test]
fn ripple_cast_with_target_pause_keeps_bottom_pile_revealed() {
    let (mut runner, ..) = ripple_shock_at_offered_target_selection();
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target revealed Shock");
    let WaitingFor::RippleBottomOrder { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected RippleBottomOrder, got {:?}",
            runner.state().waiting_for
        );
    };
    let view = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
    for id in &cards {
        assert!(
            !view.objects[id].face_down,
            "revealed Ripple card {id:?} must stay face-up after the cast's target pause"
        );
    }
}

/// CR 401.5 + CR 733.1: cancelling an offered cast releases the library look
/// boundary even while its parent Ripple trigger still waits for an answer.
#[test]
fn cancelled_ripple_cast_retires_foreign_library_look_before_bottom_order() {
    let (mut runner, later_shock, bell, next_top) = ripple_shock_at_offered_target_selection();
    let snapshot = |state: &GameState| {
        serde_json::to_value(state).expect("serialize authoritative state")
            ["foreign_library_look_snapshot"]
            .clone()
    };
    let assert_visible = |state: &GameState, id| {
        let view = engine::game::visibility::filter_state_for_viewer(state, P0);
        assert_eq!(view.objects[&id].name, state.objects[&id].name);
    };
    let original_top = *runner.state().library_of(P1).front().unwrap();
    assert_visible(runner.state(), original_top);
    assert!(snapshot(runner.state())["tops"]
        .as_array()
        .is_some_and(|tops| tops.contains(&serde_json::json!([P1, original_top]))));

    runner
        .act(GameAction::CancelCast)
        .expect("cancel the offered Shock");
    let WaitingFor::RippleBottomOrder {
        player: P0, cards, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected P0's RippleBottomOrder, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        snapshot(runner.state()).is_null(),
        "the cancelled cast's snapshot survived into RippleBottomOrder"
    );
    runner
        .act(GameAction::SelectCards { cards })
        .expect("order the Ripple cards");

    runner
        .act(GameAction::ActivateAbility {
            source_id: bell,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Temple Bell");
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Temple Bell");
    }
    assert_eq!(runner.state().library_of(P1).front(), Some(&next_top));
    assert_visible(runner.state(), next_top);

    let card_id = runner.state().objects[&later_shock].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: later_shock,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce a later Shock");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    assert_visible(runner.state(), next_top);
    assert!(snapshot(runner.state())["tops"]
        .as_array()
        .is_some_and(|tops| tops.contains(&serde_json::json!([P1, next_top]))));
}

/// CR 701.20a: an effect's reveal lasts only as long as needed. Once Ripple has
/// finished, a lingering resolution permission on the still-stacked accepted
/// hit must not keep an unrelated momentary reveal public past the next action.
#[test]
fn finished_ripple_with_stacked_hit_does_not_retain_later_reveal() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    red_pool(&mut scenario, 2);
    scenario.add_creature_from_oracle(P0, "Thrumming Stone", 1, 1, THRUMMING_STONE_ORACLE);
    let rat_a = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let rat_b = scenario
        .add_creature_to_hand_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let other = scenario
        .add_spell_to_hand_from_oracle(P0, "Unrelated Card", true, "Draw a card.")
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        for id in [rat_b, other] {
            engine::game::zones::remove_from_zone(state, id, Zone::Hand, P0);
            engine::game::zones::add_to_zone(state, id, Zone::Library, P0);
            state.objects.get_mut(&id).expect("library card").zone = Zone::Library;
        }
    }
    let card_id = runner.state().objects[&rat_a].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rat_a,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast first Rat Colony");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast revealed Rat Colony");

    // Ripple is finished; the accepted hit is still on the stack and still
    // carries its resolution-owned permission.
    assert_eq!(runner.state().objects[&rat_b].zone, Zone::Stack);
    assert!(
        runner.state().objects[&rat_b]
            .casting_permissions
            .iter()
            .any(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost {
                    resolution_cleanup: Some(_),
                    ..
                }
            )),
        "precondition: the stacked hit retains its resolution permission"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. } | WaitingFor::OrderTriggers { .. }
    ));

    // A separate momentary reveal (e.g. an ordinary reveal-the-top effect).
    runner.state_mut().revealed_cards.insert(other);
    let action = match runner.state().waiting_for.clone() {
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        _ => GameAction::PassPriority,
    };
    runner.act(action).expect("ordinary action");
    assert!(
        !runner.state().revealed_cards.contains(&other),
        "the next normal action must clear the unrelated reveal"
    );
    for viewer in [P0, P1] {
        let view = engine::game::visibility::filter_state_for_viewer(runner.state(), viewer);
        assert!(
            view.objects[&other].face_down,
            "the unrelated library card must be hidden from {viewer:?}"
        );
    }
}

/// CR 701.20a: every still-unplaced revealed Ripple card is public to every
/// viewer — both the engine's `revealed_cards` set and each viewer's filtered
/// projection must agree.
fn assert_ripple_pile_revealed(
    runner: &engine::game::scenario::GameRunner,
    pile: &[ObjectId],
    context: &str,
) {
    for id in pile {
        assert!(
            runner.state().revealed_cards.contains(id),
            "{context}: revealed Ripple card {id:?} must stay in revealed_cards"
        );
    }
    for viewer in [P0, P1] {
        let view = engine::game::visibility::filter_state_for_viewer(runner.state(), viewer);
        for id in pile {
            assert!(
                !view.objects[id].face_down,
                "{context}: revealed Ripple card {id:?} must be face-up to {viewer:?}"
            );
        }
    }
}

/// A Surging Flame cast under Thalia's noncreature-spell tax, a Ripple 4 pile
/// whose top card is the same-named hit, and a Phyrexian Altar (a sacrifice-for-
/// any-color mana source auto-payment cannot spend on its own) as the only
/// mana left for the free cast's `{1}` tax. `fodder` is the creature the
/// Altar can sacrifice; `extra_permanents` are added to P0's battlefield.
/// Returns `(runner, fodder, altar, misses)` positioned at the free cast's
/// `ManaPayment` prompt.
fn ripple_free_cast_at_tax_payment(
    db: &'static engine::database::CardDatabase,
    fodder: &str,
    extra_permanents: &[&str],
) -> (
    engine::game::scenario::GameRunner,
    ObjectId,
    ObjectId,
    Vec<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The original cast pays {1}{R} plus Thalia's {1} from the pool.
    typed_pool(
        &mut scenario,
        &[ManaType::Red, ManaType::Red, ManaType::Red],
    );
    scenario.add_real_card(P0, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    let fodder = scenario.add_real_card(P0, fodder, Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    for name in extra_permanents {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let spell = scenario.add_real_card(P0, "Surging Flame", Zone::Hand, db);
    scenario.add_real_card(P0, "Surging Flame", Zone::Library, db);
    let misses: Vec<ObjectId> = ["Mountain", "Forest", "Island"]
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    for _ in 0..5 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Flame");
    choose_player_target_if_pending(&mut runner, P1);
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the revealed Surging Flame");
    choose_player_target_if_pending(&mut runner, P1);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the free cast's Thalia tax must open a manual payment, got {:?}",
        runner.state().waiting_for
    );
    (runner, fodder, altar, misses)
}

/// CR 702.60a + CR 701.20a + CR 601.2g + CR 605.3b: the free Ripple cast's
/// additional mana payment is part of the same announcement. A nested mana
/// ability (sacrifice choice, then chosen color) must not clear the pile that
/// is still revealed, and the pile must still be public at the bottom-order
/// step once the cast completes.
#[test]
fn ripple_free_cast_keeps_reveal_through_mana_ability_color_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, bears, altar, misses) =
        ripple_free_cast_at_tax_payment(db, "Grizzly Bears", &[]);
    assert_ripple_pile_revealed(&runner, &misses, "at ManaPayment");

    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Phyrexian Altar during the free cast's payment");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "Altar's sacrifice cost must prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_ripple_pile_revealed(&runner, &misses, "at the Altar's sacrifice choice");

    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("sacrifice Grizzly Bears to the Altar");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "Altar produces any color, got {:?}",
        runner.state().waiting_for
    );
    assert_ripple_pile_revealed(&runner, &misses, "at the chosen-color prompt");

    runner
        .act(GameAction::ChooseManaColor {
            choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .expect("choose the Altar's color");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the chosen mana returns to the cast's payment, got {:?}",
        runner.state().waiting_for
    );
    assert_ripple_pile_revealed(&runner, &misses, "back at ManaPayment");

    runner
        .act(GameAction::PassPriority)
        .expect("commit the free cast's payment");
    let WaitingFor::RippleBottomOrder { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected RippleBottomOrder after the free cast, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ripple_pile_revealed(&runner, &cards, "at RippleBottomOrder");

    // Finished control: once the pile is bottomed the reveal does not outlive
    // the next ordinary action.
    runner
        .act(GameAction::SelectCards { cards })
        .expect("order the bottom pile");
    runner
        .act(GameAction::PassPriority)
        .expect("ordinary action after Ripple finished");
    assert!(
        runner.state().revealed_cards.is_empty(),
        "a finished Ripple must not keep its reveal"
    );
}

/// CR 701.20a + CR 702.60a: canceling the free cast mid-payment ends the
/// announcement, so the hit is a revealed card "not cast this way" and goes to
/// the bottom with the pile; the reveal is no longer necessary and is gone by
/// the following ordinary action.
#[test]
fn ripple_free_cast_canceled_at_payment_does_not_retain_reveal() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, _bears, _altar, misses) =
        ripple_free_cast_at_tax_payment(db, "Grizzly Bears", &[]);
    assert_ripple_pile_revealed(&runner, &misses, "at ManaPayment");

    runner
        .act(GameAction::CancelCast)
        .expect("cancel the free cast");
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::RippleBottomOrder { cards, .. } => {
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("order the bottom pile");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
                break;
            }
            other => panic!("unexpected prompt after cancel: {other:?}"),
        }
    }
    assert!(
        runner.state().revealed_cards.is_empty(),
        "a canceled Ripple cast must not retain its reveal past the next action"
    );
}

/// CR 702.60a + CR 701.20a + CR 601.2d: a Ripple free cast of a divided-damage
/// spell (Thrumming Stone grants Ripple to Arc Lightning) pauses at
/// `DistributeAmong`, with the spell's `PendingCast` carried outside that
/// prompt. The still-revealed pile must survive that pause.
#[test]
fn ripple_free_cast_keeps_reveal_through_distribution() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    typed_pool(
        &mut scenario,
        &[ManaType::Red, ManaType::Red, ManaType::Red],
    );
    scenario.add_real_card(P0, "Thrumming Stone", Zone::Battlefield, db);
    let victim = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Arc Lightning", Zone::Hand, db);
    scenario.add_real_card(P0, "Arc Lightning", Zone::Library, db);
    let misses: Vec<ObjectId> = ["Mountain", "Forest", "Island"]
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    for _ in 0..5 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let divide = |runner: &mut engine::game::scenario::GameRunner| {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1), TargetRef::Object(victim)],
            })
            .expect("choose Arc Lightning's targets");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DistributeAmong { .. }
            ),
            "two targets must open the damage division, got {:?}",
            runner.state().waiting_for
        );
    };
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Arc Lightning");
    divide(&mut runner);
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Player(P1), 1), (TargetRef::Object(victim), 2)],
        })
        .expect("divide the original cast's damage");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the revealed Arc Lightning");

    divide(&mut runner);
    assert_ripple_pile_revealed(&runner, &misses, "at DistributeAmong");
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Player(P1), 2), (TargetRef::Object(victim), 1)],
        })
        .expect("divide the free cast's damage");
    let WaitingFor::RippleBottomOrder { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected RippleBottomOrder, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ripple_pile_revealed(&runner, &cards, "at RippleBottomOrder");
}

/// Index of the `source`-owned candidate at the current `ReplacementChoice`.
fn replacement_candidate_index(
    runner: &engine::game::scenario::GameRunner,
    source: ObjectId,
) -> usize {
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => candidates
            .iter()
            .position(|candidate| candidate.source_id == source)
            .expect("replacement candidate is selectable"),
        other => panic!("expected ReplacementChoice, got {other:?}"),
    }
}

/// CR 702.60a + CR 701.20a + CR 601.2g + CR 605.3b + CR 616.1: the free Ripple
/// cast's Thalia tax is paid with Phyrexian Altar, whose own sacrifice cost
/// (Darksteel Colossus under Rest in Peace) pauses at a replacement choice.
/// The cast's announcement lives in the external `pending_cast` behind the
/// mana ability's typed cost root, so it is still in flight: the remaining
/// pile stays revealed to every viewer across `ChooseReplacement`, through the
/// rest of the payment, and at the bottom-order step.
#[test]
fn ripple_free_cast_keeps_reveal_through_mana_ability_cost_replacement_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, colossus, altar, misses) =
        ripple_free_cast_at_tax_payment(db, "Darksteel Colossus", &["Rest in Peace"]);
    let rest_in_peace = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.name == "Rest in Peace")
        .map(|obj| obj.id)
        .expect("Rest in Peace on the battlefield");
    assert_ripple_pile_revealed(&runner, &misses, "at ManaPayment");

    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Phyrexian Altar during the free cast's payment");
    runner
        .act(GameAction::SelectCards {
            cards: vec![colossus],
        })
        .expect("sacrifice Darksteel Colossus to the Altar");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Rest in Peace and Darksteel Colossus compete for the sacrifice, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().pending_cost_move_resume,
            Some(PendingCostMoveResume::ManaAbilityPayment { .. })
        ),
        "the Altar's paused sacrifice must be parked in its mana-ability root"
    );
    assert!(
        runner.state().pending_cast.is_some(),
        "the free cast's announcement stays in the external carrier"
    );
    assert_ripple_pile_revealed(&runner, &misses, "at the Altar's ReplacementChoice");

    let index = replacement_candidate_index(&runner, rest_in_peace);
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("Rest in Peace exiles the sacrificed Colossus");
    assert_eq!(
        runner.state().objects[&colossus].zone,
        Zone::Exile,
        "choosing Rest in Peace avoids the Colossus shuffle"
    );
    assert_ripple_pile_revealed(&runner, &misses, "after ChooseReplacement");

    if matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ) {
        runner
            .act(GameAction::ChooseManaColor {
                choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .expect("choose the Altar's color");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the Altar's mana returns to the free cast's payment, got {:?}",
        runner.state().waiting_for
    );
    assert_ripple_pile_revealed(&runner, &misses, "back at ManaPayment");

    runner
        .act(GameAction::PassPriority)
        .expect("commit the free cast's payment");
    let WaitingFor::RippleBottomOrder { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected RippleBottomOrder after the free cast, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ripple_pile_revealed(&runner, &cards, "at RippleBottomOrder");
    runner
        .act(GameAction::SelectCards { cards })
        .expect("order the bottom pile");
    runner
        .act(GameAction::PassPriority)
        .expect("ordinary action after Ripple finished");
    assert!(
        runner.state().revealed_cards.is_empty(),
        "a finished Ripple must not keep its reveal"
    );
}

/// CR 702.60a + CR 701.20a + CR 601.2h + CR 616.1: a Thrumming Stone-granted
/// Ripple free cast of Fling pays its own additional sacrifice cost; Darksteel
/// Colossus under Rest in Peace pauses that cost at a replacement choice. The
/// announcement is embedded in the cast's typed cost-move root (no external
/// carrier), and the remaining pile stays revealed across `ChooseReplacement`
/// and at the bottom-order step.
#[test]
fn ripple_free_cast_keeps_reveal_through_additional_cost_replacement_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    typed_pool(&mut scenario, &[ManaType::Red, ManaType::Red]);
    scenario.add_real_card(P0, "Thrumming Stone", Zone::Battlefield, db);
    let rest_in_peace = scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let colossus = scenario.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Fling", Zone::Hand, db);
    scenario.add_real_card(P0, "Fling", Zone::Library, db);
    let misses: Vec<ObjectId> = ["Mountain", "Forest", "Island"]
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    for _ in 0..5 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Fling");
    choose_player_target_if_pending(&mut runner, P1);
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("sacrifice Grizzly Bears to the original Fling");
    runner.act(GameAction::PassPriority).expect("p0 pass");
    runner.act(GameAction::PassPriority).expect("p1 pass");
    accept_ripple_reveal(&mut runner);
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the revealed Fling");
    choose_player_target_if_pending(&mut runner, P1);
    assert_ripple_pile_revealed(&runner, &misses, "at the free Fling's sacrifice choice");

    runner
        .act(GameAction::SelectCards {
            cards: vec![colossus],
        })
        .expect("sacrifice Darksteel Colossus to the free Fling");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Rest in Peace and Darksteel Colossus compete for the sacrifice, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().pending_cost_move_resume,
            Some(PendingCostMoveResume::SacrificeForCost {
                pending: Some(_),
                ..
            })
        ),
        "the free cast's announcement is embedded in its sacrifice cost root"
    );
    assert!(
        runner.state().pending_cast.is_none(),
        "no external carrier holds the free cast's announcement"
    );
    assert_ripple_pile_revealed(&runner, &misses, "at the Fling ReplacementChoice");

    let index = replacement_candidate_index(&runner, rest_in_peace);
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("Rest in Peace exiles the sacrificed Colossus");
    assert_eq!(runner.state().objects[&colossus].zone, Zone::Exile);
    let WaitingFor::RippleBottomOrder { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected RippleBottomOrder after the free Fling, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ripple_pile_revealed(&runner, &cards, "at RippleBottomOrder");
    runner
        .act(GameAction::SelectCards { cards })
        .expect("order the bottom pile");
    runner
        .act(GameAction::PassPriority)
        .expect("ordinary action after Ripple finished");
    assert!(
        runner.state().revealed_cards.is_empty(),
        "a finished Ripple must not keep its reveal"
    );
}
