//! Integration tests for The Chain Veil (Commander 2014).
//!
//! Oracle text:
//!   At the beginning of your end step, if you didn't activate a loyalty
//!   ability of a planeswalker this turn, you lose 2 life.
//!   {4}, {T}: For each planeswalker you control, you may activate one of
//!   its loyalty abilities once this turn as though none of its loyalty
//!   abilities have been activated this turn.
//!
//! These tests pin the end-to-end mechanics layered on top of the new
//! infrastructure:
//!   - `GameState::loyalty_abilities_activated_this_turn` — per-player
//!     activation count, read by `QuantityRef::LoyaltyAbilitiesActivatedThisTurn`
//!     when it has no source filter.
//!   - `GameState::extra_loyalty_activations_this_turn` — per-player grant
//!     budget, written by `Effect::GrantExtraLoyaltyActivations` and consumed
//!     by `planeswalker::can_activate_loyalty_ability`.
//!   - `GameObject::loyalty_activations_this_turn` — per-planeswalker counter
//!     (migrated from the old `loyalty_activated_this_turn: bool`).
//!
//! Parser tests covering The Chain Veil's Oracle text dispatch live in the
//! corresponding parser unit modules; these tests focus on the resolution and
//! activation-gate behavior.

use engine::game::effects;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::planeswalker;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, CopyCountStatus, Effect, QuantityExpr,
    QuantityModification, ReplacementDefinition, ResolvedAbility, SiblingCondition, SubAbilityLink,
    TargetFilter, TargetRef, TargetSelectionMode,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;
use std::sync::Arc;

fn setup_main_phase() -> GameState {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state
}

fn make_loyalty_ability(loyalty_amount: i32) -> AbilityDefinition {
    // CR 606.3: Loyalty abilities are gated by the per-permanent
    // `loyalty_activations_this_turn` counter (set by the planeswalker
    // activation path), NOT by per-ability `OnlyOnceEachTurn`. The parser
    // mirrors this — it attaches `AsSorcery` only. See
    // `parser::oracle::apply_loyalty_restrictions`.
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    )
    .cost(AbilityCost::Loyalty {
        amount: loyalty_amount,
    })
    .sorcery_speed()
}

fn make_targeted_loyalty_ability(loyalty_amount: i32) -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
            damage_source: None,
            excess: None,
        },
    )
    .cost(AbilityCost::Loyalty {
        amount: loyalty_amount,
    })
    .sorcery_speed()
}

fn create_planeswalker(
    state: &mut GameState,
    owner: PlayerId,
    name: &str,
    loyalty: u32,
) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Planeswalker);
    obj.set_loyalty(Some(loyalty));
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, loyalty);
    obj.abilities = Arc::new(vec![make_loyalty_ability(1)]);
    obj.entered_battlefield_turn = Some(state.turn_number);
    id
}

fn install_competing_counter_addition_replacements(state: &mut GameState) {
    let doubler = create_object(
        state,
        CardId(state.next_object_id),
        PlayerId(0),
        "Counter Doubler".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&doubler)
        .unwrap()
        .replacement_definitions
        .push(
            ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(QuantityModification::DOUBLE),
        );

    let plus = create_object(
        state,
        CardId(state.next_object_id),
        PlayerId(0),
        "Counter Plus".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&plus)
        .unwrap()
        .replacement_definitions
        .push(
            ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(QuantityModification::Plus { value: 1 }),
        );
}

fn make_grant_ability(controller: PlayerId, source: ObjectId) -> ResolvedAbility {
    ResolvedAbility {
        coin_branches: None,
        detached_remainder: engine::types::ability::DetachedRemainder::NoProducer,
        effect: Effect::GrantExtraLoyaltyActivations {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        controller,
        original_controller: None,
        scoped_player: None,
        scoped_player_target_slot: None,
        target_chooser: None,
        source_id: source,
        cast_occurrence: None,
        cycling_occurrence: None,
        source_incarnation: None,
        announced_source_incarnation: None,
        trigger_source: None,
        trigger_definition_ref: None,
        delayed_origin: None,
        force_block_attacker: None,
        target_incarnations: Vec::new(),
        target_pins: Vec::new(),
        legacy_selected_target_incarnations: Vec::new(),
        chosen_target_slots: Default::default(),
        illegal_target_slots: Vec::new(),
        unjudged_target_slots: Vec::new(),
        illegal_local_target_slots: Vec::new(),
        declared_player_target_slots: Vec::new(),
        targets: vec![],
        declares_chosen_group: None,
        reads_chosen_group: None,
        linked_exile_role: None,
        declares_return_result: None,
        instruction_card_type: None,
        reads_return_result: None,
        kind: AbilityKind::Activated,
        sub_ability: None,
        else_ability: None,
        duration: None,
        condition: None,
        context: Default::default(),
        replacement_applied: Default::default(),
        optional_targeting: false,
        optional: false,
        printed_clause: Default::default(),
        accepted_counter_placement: None,
        optional_player: None,
        optional_for: None,
        multi_target: None,
        target_constraints: Vec::new(),
        target_choice_timing: engine::types::ability::TargetChoiceTiming::Stack,
        description: None,
        selected_mode_labels: Vec::new(),
        modal_instruction_ordinal: None,
        player_scope: None,
        starting_with: None,
        chosen_x: None,
        cost_paid_object: None,
        noted_mana_payment: None,
        cost_paid_objects: Vec::new(),
        effect_context_object: None,
        amassed_army_object: None,
        sacrificed_object: None,
        ability_index: None,
        may_trigger_origin: None,
        repeat_for: None,
        repeat_timing: engine::types::ability::RepeatForTiming::Sequential,
        min_x_value: 0,
        announced_x: None,
        cant_be_copied: false,
        illegal_targets_disposition: Default::default(),
        copy_count_status: CopyCountStatus::Pending,
        forward_result: false,
        simultaneous_pair_return: false,
        unless_pay: None,
        distribution: None,
        distribution_order: Default::default(),
        distribute: None,
        target_selection_mode: TargetSelectionMode::Chosen,
        chosen_players: Vec::new(),
        repeat_until: None,
        sub_link: SubAbilityLink::ContinuationStep,
        target_reads: Default::default(),
        entry_onset: Default::default(),
        sibling_condition: SiblingCondition::Dependent,
        instruction_join: Some(engine::types::ability::InstructionJoin::Own),
        modal: None,
        mode_abilities: vec![],
        parent_target_missing_reason: None,
        activation_cost_reduction: None,
        activation_record: None,
        announced_usage_key: None,
        control_change_instruction: None,
    }
}

/// CR 606.3 + CR 606.1: After one loyalty activation, the same planeswalker
/// is locked out under the printed cap (1). After resolving The Chain Veil
/// (+1 grant), the same planeswalker is activatable a second time.
#[test]
fn chain_veil_grant_raises_per_planeswalker_cap() {
    let mut state = setup_main_phase();
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    let veil_card = CardId(state.next_object_id);
    let veil = create_object(
        &mut state,
        veil_card,
        PlayerId(0),
        "The Chain Veil".to_string(),
        Zone::Battlefield,
    );

    // First activation succeeds and ticks the per-permanent counter to 1.
    let mut events = Vec::new();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();
    assert_eq!(
        state.objects[&pw].loyalty_activations_this_turn, 1,
        "loyalty activation must increment the per-permanent counter"
    );
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        Some(1),
        "per-player activation history must also increment"
    );

    // Without a grant, the second activation is denied (CR 606.3 cap = 1).
    assert!(
        !planeswalker::can_activate_loyalty_ability(&state, pw, PlayerId(0), 0),
        "CR 606.3: second activation denied under default cap"
    );

    // Resolve The Chain Veil's grant: +1 to the controller's per-planeswalker cap.
    let grant = make_grant_ability(PlayerId(0), veil);
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();
    assert_eq!(
        state
            .extra_loyalty_activations_this_turn
            .get(&PlayerId(0))
            .copied(),
        Some(1)
    );

    // Now the second activation is permitted.
    assert!(
        planeswalker::can_activate_loyalty_ability(&state, pw, PlayerId(0), 0),
        "after the Chain Veil grant, the planeswalker's loyalty cap is 2"
    );
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 2);

    // CR 606.3: After two activations and a +1 grant, a third is denied.
    assert!(
        !planeswalker::can_activate_loyalty_ability(&state, pw, PlayerId(0), 0),
        "third activation denied: cap = 1 + 1 grant = 2"
    );
}

/// CR 606.3 + CR 601.2c: A targeted loyalty ability is announced, waits for
/// target choice, then records the activation once when the loyalty cost is
/// paid and the ability is pushed to the stack.
#[test]
fn targeted_loyalty_activation_records_once_across_target_selection() {
    let mut state = setup_main_phase();
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    {
        let obj = state.objects.get_mut(&pw).unwrap();
        obj.abilities = Arc::new(vec![make_targeted_loyalty_ability(1)]);
    }

    let mut events = Vec::new();
    let waiting =
        planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    assert!(matches!(waiting, WaitingFor::TargetSelection { .. }));
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 0);
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        None
    );

    state.waiting_for = waiting;
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(PlayerId(1))],
        },
    )
    .unwrap();

    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 1);
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        Some(1)
    );
}

/// CR 606.3 + CR 734.1: Cancelling a targeted loyalty activation before its
/// target is locked in does not count as activating that planeswalker's loyalty
/// ability for the turn.
#[test]
fn targeted_loyalty_activation_cancel_does_not_spend_loyalty_window() {
    let mut state = setup_main_phase();
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    {
        let obj = state.objects.get_mut(&pw).unwrap();
        obj.abilities = Arc::new(vec![make_targeted_loyalty_ability(1)]);
    }

    let mut events = Vec::new();
    let waiting =
        planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    assert!(matches!(waiting, WaitingFor::TargetSelection { .. }));
    state.waiting_for = waiting;

    apply(&mut state, PlayerId(0), GameAction::CancelCast).unwrap();

    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 0);
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        None
    );
    assert_eq!(
        state.objects[&pw].counters(Reader::Outside)[&CounterType::Loyalty],
        3
    );
    assert!(
        planeswalker::can_activate_loyalty_ability(&state, pw, PlayerId(0), 0),
        "cancelled targeted loyalty activation must leave the planeswalker activatable"
    );

    let retry =
        planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    assert!(
        matches!(retry, WaitingFor::TargetSelection { .. }),
        "after cancelling target selection, the same loyalty ability can be started again"
    );
}

/// CR 606.3 + CR 616.1: A targeted positive-loyalty activation records the
/// once-per-turn loyalty activation after its counter-addition cost resumes from
/// a replacement-ordering choice.
#[test]
fn targeted_loyalty_replacement_pause_spends_loyalty_window() {
    let mut state = setup_main_phase();
    install_competing_counter_addition_replacements(&mut state);
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    {
        let obj = state.objects.get_mut(&pw).unwrap();
        obj.abilities = Arc::new(vec![make_targeted_loyalty_ability(1)]);
    }

    let mut events = Vec::new();
    let waiting =
        planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.waiting_for = waiting;

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(PlayerId(1))],
        },
    )
    .expect("target selection should begin loyalty cost payment");
    assert!(
        matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
        "competing counter-addition replacements must pause loyalty cost payment"
    );
    assert_eq!(
        state.objects[&pw].loyalty_activations_this_turn, 0,
        "paused loyalty cost has not completed yet"
    );

    for _ in 0..4 {
        if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            break;
        }
        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("replacement choice should resume loyalty activation");
    }

    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(
        state.objects[&pw].loyalty_activations_this_turn, 1,
        "completed activation must consume the planeswalker's loyalty window"
    );
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        Some(1),
        "per-player loyalty activation history must survive replacement resume"
    );

    state.stack.clear();
    assert!(
        !planeswalker::can_activate_loyalty_ability(&state, pw, PlayerId(0), 0),
        "retry after replacement-resumed activation must be rejected"
    );
}

/// CR 606.3: Two Chain Veil activations stack to grant +2 — three activations
/// per planeswalker per turn.
#[test]
fn two_chain_veil_grants_stack_to_plus_two() {
    let mut state = setup_main_phase();
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    let veil_card = CardId(state.next_object_id);
    let veil = create_object(
        &mut state,
        veil_card,
        PlayerId(0),
        "The Chain Veil".to_string(),
        Zone::Battlefield,
    );

    let grant = make_grant_ability(PlayerId(0), veil);
    let mut events = Vec::new();
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();

    // Cap = 1 + 2 = 3. Three activations all succeed.
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 3);
    assert!(!planeswalker::can_activate_loyalty_ability(
        &state,
        pw,
        PlayerId(0),
        0
    ));
}

/// CR 606.3 + CR 606.1: The grant applies to *every* planeswalker the
/// controller controls — the printed "For each planeswalker you control"
/// preamble names the beneficiaries.
#[test]
fn chain_veil_grant_applies_to_each_planeswalker_independently() {
    let mut state = setup_main_phase();
    let pw1 = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    let pw2 = create_planeswalker(&mut state, PlayerId(0), "Liliana", 4);
    let veil_card = CardId(state.next_object_id);
    let veil = create_object(
        &mut state,
        veil_card,
        PlayerId(0),
        "The Chain Veil".to_string(),
        Zone::Battlefield,
    );

    let grant = make_grant_ability(PlayerId(0), veil);
    let mut events = Vec::new();
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();

    // Each planeswalker can be activated twice independently.
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw1, 0, &mut events).unwrap();
    state.stack.clear();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw1, 0, &mut events).unwrap();
    state.stack.clear();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw2, 0, &mut events).unwrap();
    state.stack.clear();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw2, 0, &mut events).unwrap();
    state.stack.clear();

    assert_eq!(state.objects[&pw1].loyalty_activations_this_turn, 2);
    assert_eq!(state.objects[&pw2].loyalty_activations_this_turn, 2);
    assert_eq!(
        state
            .loyalty_abilities_activated_this_turn
            .get(&PlayerId(0))
            .copied(),
        Some(4)
    );
}

/// CR 606.3: The cap raise only applies to the controller of The Chain Veil.
/// The opposing player's planeswalkers remain at the printed CR 606.3 cap.
#[test]
fn chain_veil_grant_does_not_leak_to_opponent() {
    let mut state = setup_main_phase();
    let veil_card = CardId(state.next_object_id);
    let veil = create_object(
        &mut state,
        veil_card,
        PlayerId(0),
        "The Chain Veil".to_string(),
        Zone::Battlefield,
    );
    let opponent_pw = create_planeswalker(&mut state, PlayerId(1), "Jace", 3);

    let grant = make_grant_ability(PlayerId(0), veil);
    let mut events = Vec::new();
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();

    // The opponent's planeswalker is on PlayerId(1)'s side; even after
    // PlayerId(0) grants themselves +1, PlayerId(1) sees the default cap of 1.
    // Simulate it being PlayerId(1)'s turn so the activation is legal.
    state.active_player = PlayerId(1);
    state.priority_player = PlayerId(1);
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(1), opponent_pw, 0, &mut events)
        .unwrap();
    state.stack.clear();
    assert!(
        !planeswalker::can_activate_loyalty_ability(&state, opponent_pw, PlayerId(1), 0),
        "PlayerId(1)'s loyalty cap is unaffected by PlayerId(0)'s grant"
    );
}

/// CR 514.2 + CR 606.3: All loyalty-history maps clear at turn start so the
/// next turn starts from the printed default cap.
#[test]
fn turn_start_clears_loyalty_history_and_extra_grants() {
    let mut state = setup_main_phase();
    let pw = create_planeswalker(&mut state, PlayerId(0), "Jace", 3);
    let veil_card = CardId(state.next_object_id);
    let veil = create_object(
        &mut state,
        veil_card,
        PlayerId(0),
        "The Chain Veil".to_string(),
        Zone::Battlefield,
    );

    let grant = make_grant_ability(PlayerId(0), veil);
    let mut events = Vec::new();
    effects::grant_extra_loyalty_activations::resolve(&mut state, &grant, &mut events).unwrap();
    planeswalker::handle_activate_loyalty(&mut state, PlayerId(0), pw, 0, &mut events).unwrap();
    state.stack.clear();

    // Pre-reset: all counters are populated.
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 1);
    assert!(state
        .loyalty_abilities_activated_this_turn
        .contains_key(&PlayerId(0)));
    assert!(state
        .extra_loyalty_activations_this_turn
        .contains_key(&PlayerId(0)));

    // Reset at turn boundary.
    engine::game::turns::start_next_turn(&mut state, &mut events);
    assert_eq!(state.objects[&pw].loyalty_activations_this_turn, 0);
    assert!(state.loyalty_abilities_activated_this_turn.is_empty());
    assert!(state.extra_loyalty_activations_this_turn.is_empty());
}

const CHAIN_VEIL: &str = "At the beginning of your end step, if you didn't activate a loyalty \
ability of a planeswalker this turn, you lose 2 life.\n{4}, {T}: For each planeswalker you \
control, you may activate one of its loyalty abilities once this turn as though none of its \
loyalty abilities have been activated this turn.";

const OB_NIXILIS: &str = "[+1]: You draw a card and you lose 1 life.\n[\u{2212}3]: Destroy \
target creature.\n[\u{2212}8]: Target opponent gets an emblem with \"Whenever a player draws a \
card, you lose 2 life.\"";

/// Three players, The Chain Veil and Ob Nixilis Reignited under P0, and a
/// creature of P1's for the `[-3]`, in P0's precombat main phase.
fn veil_board(loyalty: u32) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P0, "The Chain Veil", CHAIN_VEIL);
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Ob Nixilis Reignited", "Nixilis", loyalty, OB_NIXILIS)
        .id();
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // A second legal target, so `[-3]` stops for the choice.
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    scenario.add_card_to_library_top(P0, "Forest");
    (scenario.build(), walker, creature)
}

/// Advance to P0's end step, resolve what triggered there, and return each
/// player's life change since the call.
fn life_change_through_end_step(runner: &mut GameRunner) -> [i32; 3] {
    let players = [P0, P1, PlayerId(2)];
    let before = players.map(|p| runner.life(p));
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::End, "reached the end step");
    assert_eq!(runner.state().active_player, P0, "it is P0's end step");
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    let after = players.map(|p| runner.life(p));
    [0, 1, 2].map(|i| after[i] - before[i])
}

fn activate(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the loyalty ability is activated");
}

/// CR 603.4: with no loyalty ability activated, the end-step trigger takes 2 life
/// from The Chain Veil's controller only.
#[test]
fn chain_veil_end_step_takes_two_life_when_nothing_was_activated() {
    let (mut runner, _, _) = veil_board(5);
    assert_eq!(life_change_through_end_step(&mut runner), [-2, 0, 0]);
}

/// CR 606.1 + CR 603.4: activating a planeswalker's loyalty ability satisfies
/// "if you didn't activate a loyalty ability of a planeswalker this turn".
#[test]
fn chain_veil_end_step_is_quiet_after_a_planeswalker_activation() {
    let (mut runner, walker, _) = veil_board(5);
    activate(&mut runner, walker, 0);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
        6
    );
    assert_eq!(life_change_through_end_step(&mut runner), [0, 0, 0]);
}

/// CR 603.4 + CR 608.2h + CR 704.5d: the planeswalker, a token copy, died
/// paying `[-3]` and ceased to exist. It was a planeswalker when the ability was
/// activated, so no life is lost.
#[test]
fn chain_veil_end_step_counts_a_planeswalker_that_died_paying_its_cost() {
    let (mut runner, walker, creature) = veil_board(3);
    runner
        .state_mut()
        .objects
        .get_mut(&walker)
        .expect("Ob Nixilis is on the battlefield")
        .is_token = true;
    activate(&mut runner, walker, 1);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(creature)],
            })
            .expect("the creature is a legal target");
    }
    runner.advance_until_stack_empty();
    assert!(
        !runner.state().battlefield.contains(&walker)
            && !runner.state().objects.contains_key(&walker),
        "the token planeswalker ceased to exist"
    );
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert_eq!(life_change_through_end_step(&mut runner), [0, 0, 0]);
}

/// A save made before the activation journal existed holds only the counter.
/// Loyalty abilities were then activatable on planeswalkers only, so it counts.
#[test]
fn chain_veil_end_step_counts_an_activation_with_no_journal() {
    let (mut runner, walker, _) = veil_board(5);
    activate(&mut runner, walker, 0);
    runner.advance_until_stack_empty();
    runner
        .state_mut()
        .abilities_activated_this_turn_by_player
        .clear();
    assert_eq!(
        runner
            .state()
            .loyalty_abilities_activated_this_turn
            .get(&P0),
        Some(&1)
    );
    assert_eq!(life_change_through_end_step(&mut runner), [0, 0, 0]);
}

/// A loyalty activation saved at its target choice without a usage key is
/// completed and counted, but gets no journal row. No life is lost.
#[test]
fn chain_veil_end_step_counts_a_pending_activation_saved_without_its_usage_key() {
    let (mut runner, walker, creature) = veil_board(5);
    activate(&mut runner, walker, 1);
    match &mut runner.state_mut().waiting_for {
        WaitingFor::TargetSelection { pending_cast, .. } => {
            assert!(pending_cast.ability.announced_usage_key.take().is_some())
        }
        other => panic!("expected the `[-3]` target choice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(creature)],
        })
        .expect("the creature is a legal target");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert!(
        runner
            .state()
            .abilities_activated_this_turn_by_player
            .is_empty(),
        "without a usage key the activation is not journaled"
    );
    assert_eq!(
        runner
            .state()
            .loyalty_abilities_activated_this_turn
            .get(&P0),
        Some(&1)
    );
    assert_eq!(life_change_through_end_step(&mut runner), [0, 0, 0]);
}
