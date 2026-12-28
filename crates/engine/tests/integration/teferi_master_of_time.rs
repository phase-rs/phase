//! CR 606.3 + CR 304.5: Teferi, Master of Time — "You may activate loyalty
//! abilities of Teferi on any player's turn any time you could cast an
//! instant." (verbatim Oracle line 1, Scryfall-verified; PR #10010).
//!
//! The line lowers to the shared `ActivateAsInstant { PaysLoyalty, None }`
//! timing permission, self-scoped — the same mode as the Wandering Emperor's
//! conditional form, without the condition and with the "of \<subject\>" axis.
//! CR 304.5 subsumes the "on any player's turn" infix: instant timing needs
//! only priority, so Teferi's abilities work on any player's turn AND with a
//! nonempty stack. The CR 606.3 once-per-permanent-per-turn cap is untouched:
//! a second activation in the same turn is still refused.
//!
//! Every card below uses verbatim Oracle text (Scryfall-verified).
//!
//! CR 107.7 + CR 606.2: a variable `[−X]` ability is a loyalty ability too
//! ("Negative loyalty symbols … feature a minus sign followed by a number or an
//! X"), so the emblem's permission reaches it: Chandra, Awakened Inferno,
//! Chandra Nalaar and Dyfed, the Guiding Hand below.

use engine::ai_support::legal_actions;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::ability::{
    is_loyalty_ability_cost, AbilityCost, ControllerRef, CostCategory, TargetFilter, TargetRef,
    TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

/// Teferi, Master of Time (verbatim Oracle text, Scryfall-verified).
const TEFERI_MASTER_OF_TIME: &str = "You may activate loyalty abilities of Teferi on any player's turn any time you could cast an instant.\n+1: Draw a card, then discard a card.\n\u{2212}3: Target creature you don't control phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)\n\u{2212}10: Take two extra turns after this one.";

/// Ajani Goldmane (verbatim Oracle text, Scryfall-verified) — the control
/// planeswalker: a single untargeted [+1] and no timing permission, so CR
/// 606.3 timing applies unless the emblem grants otherwise.
const AJANI_GOLDMANE: &str = "+1: You gain 2 life.\n\u{2212}1: Put a +1/+1 counter on each creature you control. Those creatures gain vigilance until end of turn.\n\u{2212}6: Create a white Avatar creature token. It has \"This token's power and toughness are each equal to your life total.\"";

/// Teferi, Temporal Archmage (verbatim Oracle text, Scryfall-verified) — the
/// second printed parent of the emblem, whose [−10] creates it through the
/// production resolution pipeline.
const TEFERI_TEMPORAL_ARCHMAGE: &str = "+1: Look at the top two cards of your library. Put one of them into your hand and the other on the bottom of your library.\n\u{2212}1: Untap up to four target permanents.\n\u{2212}10: You get an emblem with \"You may activate loyalty abilities of planeswalkers you control on any player's turn any time you could cast an instant.\"\nTeferi, Temporal Archmage can be your commander.";

/// Chandra, Awakened Inferno (verbatim Oracle text, Scryfall-verified; loyalty
/// costs bracketed as in MTGJSON and the card export, the parser's production
/// input).
const CHANDRA_AWAKENED_INFERNO: &str = "This spell can't be countered.\n[+2]: Each opponent gets an emblem with \"At the beginning of your upkeep, this emblem deals 1 damage to you.\"\n[\u{2212}3]: Chandra deals 3 damage to each non-Elemental creature.\n[\u{2212}X]: Chandra deals X damage to target creature or planeswalker. If a permanent dealt damage this way would die this turn, exile it instead.";

/// Chandra Nalaar (verbatim, same form): a `[−X]` with no exile rider.
const CHANDRA_NALAAR: &str = "[+1]: Chandra Nalaar deals 1 damage to target player or planeswalker.\n[\u{2212}X]: Chandra Nalaar deals X damage to target creature.\n[\u{2212}8]: Chandra Nalaar deals 10 damage to target player or planeswalker and each creature that player or that planeswalker's controller controls.";

/// Dyfed, the Guiding Hand (verbatim, same form): a `[−X]` whose X also sets
/// its number of targets.
const DYFED_THE_GUIDING_HAND: &str = "[+1]: Create two tapped Powerstone tokens. (They're artifacts with \"{T}: Add {C}. This mana can't be spent to cast a nonartifact spell.\")\n[\u{2212}X]: Untap X target artifacts.\n[\u{2212}6]: Search your library for an artifact card, put it onto the battlefield, then shuffle.\nDyfed, the Guiding Hand can be your commander.";

/// Board: Teferi plus a control walker, both under P0.
fn board() -> (GameScenario, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let teferi = s
        .add_planeswalker_from_oracle(
            P0,
            "Teferi, Master of Time",
            "Teferi",
            3,
            TEFERI_MASTER_OF_TIME,
        )
        .id();
    let control = s
        .add_planeswalker_from_oracle(P0, "Ajani Goldmane", "Ajani", 4, AJANI_GOLDMANE)
        .id();
    (s, teferi, control)
}

/// Put the game in a priority window: `active` player's turn, `phase`, P0 to
/// act, empty stack; then run the layer system so statics function.
fn set_window(runner: &mut GameRunner, active: PlayerId, phase: Phase) {
    let state = runner.state_mut();
    state.active_player = active;
    state.phase = phase;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    assert!(state.stack.is_empty(), "fixture starts with an empty stack");
    evaluate_layers(state);
}

fn plus_one_index(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: 1 })))
        .expect("a [+1] loyalty ability")
}

fn activation(id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: id,
        ability_index,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    }
}

fn offered(runner: &GameRunner, id: ObjectId, ability_index: usize) -> bool {
    legal_actions(runner.state()).contains(&activation(id, ability_index))
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> Option<u32> {
    runner.state().objects[&id].loyalty(Reader::Outside)
}

/// Put a card of `core_type` directly into P0's hand.
fn add_hand_card(runner: &mut GameRunner, name: &str, core_type: CoreType) -> ObjectId {
    let state = runner.state_mut();
    let id = create_object(
        state,
        CardId(state.next_object_id),
        P0,
        name.to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&id)
        .unwrap()
        .card_types
        .core_types
        .push(core_type);
    id
}

/// Put a card of `core_type` on top of P0's library so the draw pulls it.
fn seed_library_top(runner: &mut GameRunner, name: &str, core_type: CoreType) {
    let state = runner.state_mut();
    let id = create_object(
        state,
        CardId(state.next_object_id),
        P0,
        name.to_string(),
        Zone::Library,
    );
    state
        .objects
        .get_mut(&id)
        .unwrap()
        .card_types
        .core_types
        .push(core_type);
    let player = state.players.iter_mut().find(|p| p.id == P0).unwrap();
    player.library.retain(|&oid| oid != id);
    player.library.insert(0, id);
}

/// Resolve Teferi's [+1] loot through the interactive discard, choosing
/// `chosen`, and assert the full post-resolution state.
fn resolve_loot_choosing_discard(
    runner: &mut GameRunner,
    teferi: ObjectId,
    creature: ObjectId,
    land: ObjectId,
    chosen: ObjectId,
) {
    for _ in 0..10 {
        if matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Teferi's [+1]");
    }
    match &runner.state().waiting_for {
        WaitingFor::DiscardChoice { player, cards, .. } => {
            assert_eq!(*player, P0, "Teferi's controller chooses the discard");
            assert!(cards.contains(&creature) && cards.contains(&land));
        }
        other => panic!("expected a DiscardChoice prompt, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("discard the chosen card");
    assert!(
        runner.state().players[0].graveyard.contains(&chosen),
        "the chosen card must have reached the graveyard"
    );
    assert!(runner.state().stack.is_empty(), "the loot ability resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority returns after the discard"
    );
    assert_eq!(loyalty(runner, teferi), Some(4), "loyalty cost +1 paid");
}

/// Assert the [+1] on `id` is neither offered nor accepted, and that a
/// rejected attempt changed nothing.
fn assert_plus_one_refused(runner: &mut GameRunner, id: ObjectId, why: &str) {
    let idx = plus_one_index(runner, id);
    assert!(!offered(runner, id, idx), "{why}: [+1] offered");
    let before = loyalty(runner, id);
    let stack_before = runner.state().stack.len();
    assert!(
        runner.act(activation(id, idx)).is_err(),
        "{why}: [+1] activation accepted"
    );
    assert_eq!(loyalty(runner, id), before, "{why}: loyalty changed");
    assert_eq!(
        runner.state().stack.len(),
        stack_before,
        "{why}: stack grew"
    );
}

/// T1 (positive): on the opponent's turn with priority, Teferi's [+1] is
/// offered, activates, uses the stack (CR 605.1a: a loyalty ability is never a
/// mana ability), and loots on resolution.
#[test]
fn teferi_plus_one_activates_on_opponents_turn() {
    let (s, teferi, _) = board();
    let mut r = s.build();
    set_window(&mut r, P1, Phase::DeclareAttackers);
    let creature = add_hand_card(&mut r, "Grizzly Bears", CoreType::Creature);
    let land = add_hand_card(&mut r, "Forest", CoreType::Land);
    seed_library_top(&mut r, "Island", CoreType::Land);

    let idx = plus_one_index(&r, teferi);
    assert!(
        offered(&r, teferi, idx),
        "Teferi's [+1] offered on the opponent's turn"
    );
    r.act(activation(teferi, idx))
        .expect("Teferi's [+1] accepted on the opponent's turn");
    assert_eq!(r.state().stack.len(), 1, "loyalty ability uses the stack");
    resolve_loot_choosing_discard(&mut r, teferi, creature, land, land);
}

/// T2: the CR 606.3 once-per-permanent-per-turn cap survives the permission —
///
/// after [+1] resolves on Teferi's controller's own turn, [+1] again is
/// refused on an empty stack.
#[test]
fn teferi_second_activation_same_turn_refused() {
    let (s, teferi, _) = board();
    let mut r = s.build();
    set_window(&mut r, P0, Phase::PreCombatMain);
    let creature = add_hand_card(&mut r, "Grizzly Bears", CoreType::Creature);
    let land = add_hand_card(&mut r, "Forest", CoreType::Land);
    seed_library_top(&mut r, "Island", CoreType::Land);

    let idx = plus_one_index(&r, teferi);
    assert!(
        offered(&r, teferi, idx),
        "reach-guard: [+1] offered on the controller's own turn"
    );
    r.act(activation(teferi, idx))
        .expect("reach-guard: [+1] accepted on the controller's own turn");
    resolve_loot_choosing_discard(&mut r, teferi, creature, land, creature);
    assert_plus_one_refused(&mut r, teferi, "CR 606.3 same-turn cap");
}

/// T3: the permission is Teferi's alone — the control walker's [+1] stays at
/// CR 606.3 timing (refused on the opponent's turn) in the same window where
/// Teferi's [+1] is offered.
#[test]
fn teferi_permission_does_not_extend_to_other_planeswalkers() {
    let (s, teferi, control) = board();
    let mut r = s.build();
    set_window(&mut r, P1, Phase::DeclareAttackers);
    let teferi_idx = plus_one_index(&r, teferi);
    assert!(
        offered(&r, teferi, teferi_idx),
        "reach-guard: the window is one where Teferi's permission applies"
    );
    assert_plus_one_refused(&mut r, control, "other walker on opponent's turn");
}

/// T4 (CR 304.5): instant timing needs only priority — with the control
/// walker's [+1] on the stack (nonempty stack, P0 priority), Teferi's [+1] is
/// still offered and accepted. A sorcery-timed loyalty ability would be
/// refused here (cf. the granted-loyalty stack test).
#[test]
fn teferi_plus_one_activates_with_nonempty_stack() {
    let (s, teferi, control) = board();
    let mut r = s.build();
    set_window(&mut r, P0, Phase::PreCombatMain);

    let control_idx = plus_one_index(&r, control);
    r.act(activation(control, control_idx))
        .expect("control walker activates at sorcery speed");
    assert_eq!(r.state().stack.len(), 1, "control [+1] on the stack");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority with a nonempty stack"
    );

    let teferi_idx = plus_one_index(&r, teferi);
    assert!(
        offered(&r, teferi, teferi_idx),
        "Teferi's [+1] offered with a nonempty stack"
    );
    r.act(activation(teferi, teferi_idx))
        .expect("Teferi's [+1] accepted with a nonempty stack");
    assert_eq!(loyalty(&r, teferi), Some(4));
    assert_eq!(r.state().stack.len(), 2, "both abilities on the stack");
}

/// Board for the emblem tests: Temporal Archmage seeded at 10 loyalty so its
/// [−10] is payable, plus the control walker, both under P0.
fn emblem_board() -> (GameScenario, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let archmage = s
        .add_planeswalker_from_oracle(
            P0,
            "Teferi, Temporal Archmage",
            "Teferi",
            10,
            TEFERI_TEMPORAL_ARCHMAGE,
        )
        .id();
    let control = s
        .add_planeswalker_from_oracle(P0, "Ajani Goldmane", "Ajani", 4, AJANI_GOLDMANE)
        .id();
    (s, archmage, control)
}

fn minus_ten_index(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: -10 })))
        .expect("a [−10] loyalty ability")
}

/// Reach-guard: exactly one command-zone emblem carries a *functioning* parsed
/// timing permission scoped to planeswalkers its controller controls — the
/// exact source the runtime consult must read (CR 114.4). Uses the public
/// `active_static_definitions` gate stack, so this also proves the static
/// functions from the command zone rather than merely sitting on the object.
fn emblem_with_timing_permission(runner: &GameRunner) -> ObjectId {
    let state = runner.state();
    let found: Vec<ObjectId> = state
        .command_zone
        .iter()
        .copied()
        .filter(|id| {
            let obj = &state.objects[id];
            obj.is_emblem
                && obj.zone == Zone::Command
                && engine::game::functioning_abilities::active_static_definitions(state, obj).any(
                    |def| {
                        matches!(
                            def.mode,
                            StaticMode::ActivateAsInstant {
                                cost_category: CostCategory::PaysLoyalty,
                                keyword: None,
                            }
                        ) && def.affected
                            == Some(TargetFilter::Typed(
                                TypedFilter::new(TypeFilter::Planeswalker)
                                    .controller(ControllerRef::You),
                            ))
                    },
                )
        })
        .collect();
    assert_eq!(
        found.len(),
        1,
        "exactly one emblem carries the parsed timing permission"
    );
    found[0]
}

/// T5 (CR 114.4): the emblem created by Temporal Archmage's [−10] grants
/// instant timing to planeswalkers its controller controls — the control
/// walker's [+1] is offered and accepted on the opponent's turn.
#[test]
fn temporal_archmage_emblem_grants_loyalty_timing_on_opponents_turn() {
    let (s, archmage, control) = emblem_board();
    let mut r = s.build();
    set_window(&mut r, P0, Phase::PreCombatMain);

    let minus_ten = minus_ten_index(&r, archmage);
    assert!(
        offered(&r, archmage, minus_ten),
        "reach-guard: [−10] offered at sorcery speed on the controller's turn"
    );
    r.act(activation(archmage, minus_ten))
        .expect("reach-guard: [−10] accepted");
    assert_eq!(r.state().stack.len(), 1, "[−10] uses the stack");
    for _ in 0..10 {
        if r.state().stack.is_empty() {
            break;
        }
        r.act(GameAction::PassPriority).expect("resolve the [−10]");
    }
    assert!(r.state().stack.is_empty(), "[−10] resolved");
    emblem_with_timing_permission(&r);

    set_window(&mut r, P1, Phase::DeclareAttackers);
    let idx = plus_one_index(&r, control);
    assert!(
        offered(&r, control, idx),
        "control [+1] offered on the opponent's turn under the emblem"
    );
    r.act(activation(control, idx))
        .expect("control [+1] accepted on the opponent's turn under the emblem");
    assert_eq!(loyalty(&r, control), Some(5), "loyalty cost +1 paid");
}

/// T6 (control): without the emblem, the same window refuses the control
/// walker's [+1] — the permission in T5 comes from the emblem alone.
#[test]
fn loyalty_timing_refused_on_opponents_turn_without_emblem() {
    let (s, _, control) = emblem_board();
    let mut r = s.build();
    set_window(&mut r, P1, Phase::DeclareAttackers);
    assert!(
        r.state().command_zone.is_empty(),
        "reach-guard: no emblem exists"
    );
    assert_plus_one_refused(&mut r, control, "no emblem");
}

/// Board for the `[−X]` tests: the emblem board (Temporal Archmage at 10
/// loyalty, the control walker Ajani Goldmane) plus the walker under test, all
/// under P0.
fn minus_x_board(
    name: &str,
    subtype: &str,
    starting_loyalty: u32,
    oracle: &str,
) -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    let (mut s, archmage, control) = emblem_board();
    let walker = s
        .add_planeswalker_from_oracle(P0, name, subtype, starting_loyalty, oracle)
        .id();
    (s, archmage, control, walker)
}

/// CR 107.7: the walker's variable `[−X]` loyalty ability — the loyalty ability
/// whose cost is not the fixed `[+N]` / `[−N]` / `[0]` form.
fn minus_x_index(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| {
            a.cost.as_ref().is_some_and(|cost| {
                is_loyalty_ability_cost(cost) && !matches!(cost, AbilityCost::Loyalty { .. })
            })
        })
        .expect("a [−X] loyalty ability")
}

fn fixed_loyalty_index(runner: &GameRunner, id: ObjectId, amount: i32) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(
            |a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: printed }) if printed == amount),
        )
        .expect("a fixed loyalty ability")
}

/// Pass priority until the stack is empty and return the events. A finished
/// resolution leaves the engine at priority: an empty stack alone can coexist
/// with a suspended resolution, so both are asserted.
#[track_caller]
fn resolve_stack(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..10 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(runner.state().stack.is_empty(), "the stack resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution finished at priority, got {:?}",
        runner.state().waiting_for
    );
    events
}

/// Resolve Temporal Archmage's [−10] on its controller's main phase, leaving
/// the timing emblem in the command zone (reach-guarded by
/// `emblem_with_timing_permission`), and return to a main-phase priority window.
fn create_timing_emblem(runner: &mut GameRunner, archmage: ObjectId) {
    set_window(runner, P0, Phase::PreCombatMain);
    let minus_ten = minus_ten_index(runner, archmage);
    runner
        .act(activation(archmage, minus_ten))
        .expect("reach-guard: [−10] accepted");
    resolve_stack(runner);
    emblem_with_timing_permission(runner);
    set_window(runner, P0, Phase::PreCombatMain);
}

/// CR 601.2c: the number of target slots the engine asks for once X is
/// announced. Panics unless the engine is waiting for targets, so a caller
/// asserts the prompt unconditionally.
fn target_slot_count(runner: &GameRunner) -> usize {
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "targets are chosen after X (CR 601.2c), got {:?}",
            runner.state().waiting_for
        );
    };
    target_slots.len()
}

/// Answer the current target slot with `target` and return the events.
fn choose_target(runner: &mut GameRunner, target: ObjectId) -> Vec<GameEvent> {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choose the target")
        .events
}

/// CR 601.2b + CR 601.2c: announce `x`, then answer the target prompt with
/// `target`. The prompt is required (the board holds more than one legal
/// target) and has one slot. Returns the events up to the paid activation.
fn announce_x_and_prompted_target(
    runner: &mut GameRunner,
    x: u32,
    target: ObjectId,
) -> Vec<GameEvent> {
    let mut events = runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X")
        .events;
    assert_eq!(
        target_slot_count(runner),
        1,
        "the ability has one target, chosen after X"
    );
    events.extend(choose_target(runner, target));
    events
}

/// T9 only (its board holds one legal target). CR 601.2b + CR 601.2c:
/// announce `x`, then choose `target` when the engine asks for one (a lone
/// legal target is chosen automatically). Returns the events up to the paid
/// activation.
fn announce_x_and_target(runner: &mut GameRunner, x: u32, target: ObjectId) -> Vec<GameEvent> {
    let mut events = runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X")
        .events;
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        events.extend(choose_target(runner, target));
    }
    events
}

fn damage_dealt(events: &[GameEvent], source: ObjectId, recipient: ObjectId) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(object),
                amount,
                ..
            } if *source_id == source && *object == recipient => Some(*amount),
            _ => None,
        })
        .collect()
}

fn add_opposing_bears(s: &mut GameScenario) -> ObjectId {
    s.add_creature(P1, "Grizzly Bears", 2, 2).id()
}

fn add_opposing_ajani(s: &mut GameScenario) -> ObjectId {
    s.add_planeswalker_from_oracle(P1, "Ajani Goldmane", "Ajani", 4, AJANI_GOLDMANE)
        .id()
}

/// Chandra, Awakened Inferno's [−X] under the emblem on the opponent's turn,
/// with X = 4 of her six loyalty, at the permanent `add_victim` puts under P1's
/// control (a 2/2 creature, or a planeswalker with four loyalty):
/// - CR 606.2 + CR 304.5: the [−X] is a loyalty ability, so the emblem lets it
///   be activated whenever P0 has priority;
/// - CR 107.3a + CR 606.6: X is announced, capped at her loyalty, and a larger
///   X is refused;
/// - CR 606.4: exactly X loyalty counters are removed;
/// - CR 614.1a + CR 700.4: X damage is dealt to the target, and the permanent
///   dealt that damage is exiled instead of dying (CR 704.5g / CR 704.5i);
/// - CR 606.3: the emblem does not lift the once-per-turn rule.
fn chandra_minus_x_on_opponents_turn(add_victim: fn(&mut GameScenario) -> ObjectId) {
    let (mut s, archmage, control, chandra) = minus_x_board(
        "Chandra, Awakened Inferno",
        "Chandra",
        6,
        CHANDRA_AWAKENED_INFERNO,
    );
    let victim = add_victim(&mut s);
    let mut r = s.build();
    create_timing_emblem(&mut r, archmage);
    let plus_two = fixed_loyalty_index(&r, chandra, 2);
    let minus_x = minus_x_index(&r, chandra);
    assert!(
        offered(&r, chandra, minus_x),
        "reach-guard: [−X] is offered at sorcery timing"
    );

    set_window(&mut r, P1, Phase::DeclareAttackers);
    assert!(
        offered(&r, chandra, plus_two),
        "reach-guard: the emblem admits Chandra's [+2] in this window"
    );
    assert!(
        offered(&r, chandra, minus_x),
        "Chandra's [−X] offered on the opponent's turn under the emblem"
    );
    r.act(activation(chandra, minus_x))
        .expect("Chandra's [−X] accepted on the opponent's turn under the emblem");

    match &r.state().waiting_for {
        WaitingFor::ChooseXValue { max, .. } => {
            assert_eq!(*max, 6, "X is capped at Chandra's six loyalty counters")
        }
        other => panic!("expected the X announcement, got {other:?}"),
    }
    assert!(
        r.act(GameAction::ChooseX { value: 7 }).is_err(),
        "X = 7 exceeds Chandra's six loyalty counters"
    );
    assert_eq!(
        loyalty(&r, chandra),
        Some(6),
        "a refused X removes no loyalty"
    );

    let mut events = announce_x_and_prompted_target(&mut r, 4, victim);
    assert_eq!(
        loyalty(&r, chandra),
        Some(2),
        "exactly X = 4 loyalty counters are removed"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::AbilityActivated {
                source_id,
                loyalty_counters_removed: Some(4),
                ..
            } if *source_id == chandra
        )),
        "the activation records four removed loyalty counters: {events:?}"
    );
    assert_eq!(
        r.state().stack.len(),
        1,
        "the loyalty ability uses the stack"
    );

    events.extend(resolve_stack(&mut r));
    assert_eq!(
        damage_dealt(&events, chandra, victim),
        [4],
        "Chandra deals X = 4 damage to the target"
    );
    assert_eq!(
        r.state().objects[&victim].zone,
        Zone::Exile,
        "the permanent dealt damage this way is exiled instead of dying"
    );

    set_window(&mut r, P1, Phase::DeclareAttackers);
    let control_plus_one = plus_one_index(&r, control);
    assert!(
        offered(&r, control, control_plus_one),
        "reach-guard: the emblem still admits loyalty abilities in this window"
    );
    assert!(
        !offered(&r, chandra, plus_two),
        "CR 606.3: Chandra's [+2] offered after her [−X] this turn"
    );
    assert!(
        r.act(activation(chandra, plus_two)).is_err(),
        "CR 606.3: Chandra's [+2] accepted after her [−X] this turn"
    );
}

/// T7: Chandra's [−X] at a creature — 4 damage is lethal to the 2/2 (CR 704.5g).
#[test]
fn temporal_archmage_emblem_grants_instant_timing_to_chandras_minus_x() {
    chandra_minus_x_on_opponents_turn(add_opposing_bears);
}

/// T8: Chandra's [−X] at a planeswalker — 4 damage removes Ajani's four loyalty
/// counters (CR 120.3c) and CR 704.5i would put it into the graveyard; "a
/// permanent dealt damage this way" exiles it instead.
#[test]
fn chandras_minus_x_under_the_emblem_exiles_a_planeswalker_it_reduces_to_zero_loyalty() {
    chandra_minus_x_on_opponents_turn(add_opposing_ajani);
}

/// T9: the instant timing comes from the emblem alone. Without it, Chandra
/// Nalaar's [−X] is refused on the opponent's turn (CR 606.3); with it, the
/// [−X] is activated there for X = 3. Her [−X] has no exile rider, so the 2/2
/// it kills goes to the graveyard.
#[test]
fn minus_x_instant_timing_comes_from_the_emblem_alone() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nalaar = s
        .add_planeswalker_from_oracle(P0, "Chandra Nalaar", "Chandra", 6, CHANDRA_NALAAR)
        .id();
    add_opposing_bears(&mut s);
    let mut r = s.build();
    set_window(&mut r, P0, Phase::PreCombatMain);
    let minus_x = minus_x_index(&r, nalaar);
    assert!(
        offered(&r, nalaar, minus_x),
        "reach-guard: [−X] is offered at sorcery timing"
    );
    set_window(&mut r, P1, Phase::DeclareAttackers);
    assert!(
        r.state().command_zone.is_empty(),
        "reach-guard: no emblem exists"
    );
    assert!(
        !offered(&r, nalaar, minus_x),
        "no emblem: [−X] offered on the opponent's turn"
    );
    assert!(
        r.act(activation(nalaar, minus_x)).is_err(),
        "no emblem: [−X] accepted on the opponent's turn"
    );
    assert_eq!(
        loyalty(&r, nalaar),
        Some(6),
        "a refused activation removes no loyalty"
    );

    let (mut s, archmage, _, nalaar) =
        minus_x_board("Chandra Nalaar", "Chandra", 6, CHANDRA_NALAAR);
    let bears = add_opposing_bears(&mut s);
    let mut r = s.build();
    create_timing_emblem(&mut r, archmage);
    set_window(&mut r, P1, Phase::DeclareAttackers);
    let minus_x = minus_x_index(&r, nalaar);
    assert!(
        offered(&r, nalaar, minus_x),
        "Chandra Nalaar's [−X] offered on the opponent's turn under the emblem"
    );
    r.act(activation(nalaar, minus_x))
        .expect("Chandra Nalaar's [−X] accepted on the opponent's turn under the emblem");
    let mut events = announce_x_and_target(&mut r, 3, bears);
    assert_eq!(
        loyalty(&r, nalaar),
        Some(3),
        "exactly X = 3 loyalty counters are removed"
    );
    events.extend(resolve_stack(&mut r));
    assert_eq!(damage_dealt(&events, nalaar, bears), [3]);
    assert_eq!(
        r.state().objects[&bears].zone,
        Zone::Graveyard,
        "Chandra Nalaar's [−X] has no exile rider"
    );
}

/// T10: Dyfed, the Guiding Hand's "[−X]: Untap X target artifacts." under the
/// emblem on the opponent's turn. CR 107.3a + CR 601.2c: X = 2 is announced
/// first and sets the number of targets (the target prompt has two slots, each
/// answered on its own); exactly two loyalty counters are removed (CR 606.4)
/// and exactly the two targets untap.
#[test]
fn temporal_archmage_emblem_grants_instant_timing_to_dyfeds_minus_x() {
    let (mut s, archmage, _, dyfed) = minus_x_board(
        "Dyfed, the Guiding Hand",
        "Dyfed",
        4,
        DYFED_THE_GUIDING_HAND,
    );
    let relics =
        ["Relic A", "Relic B", "Relic C"].map(|name| s.add_artifact_from_oracle(P0, name, "").id());
    let mut r = s.build();
    for relic in relics {
        r.state_mut().objects.get_mut(&relic).unwrap().tapped = true;
    }
    create_timing_emblem(&mut r, archmage);
    let minus_x = minus_x_index(&r, dyfed);
    assert!(
        offered(&r, dyfed, minus_x),
        "reach-guard: [−X] is offered at sorcery timing"
    );

    set_window(&mut r, P1, Phase::DeclareAttackers);
    assert!(
        offered(&r, dyfed, minus_x),
        "Dyfed's [−X] offered on the opponent's turn under the emblem"
    );
    r.act(activation(dyfed, minus_x))
        .expect("Dyfed's [−X] accepted on the opponent's turn under the emblem");
    r.act(GameAction::ChooseX { value: 2 })
        .expect("announce X = 2");
    assert_eq!(
        target_slot_count(&r),
        2,
        "X = 2 sets the number of targets to two"
    );
    for relic in [relics[0], relics[1]] {
        choose_target(&mut r, relic);
    }
    assert_eq!(
        loyalty(&r, dyfed),
        Some(2),
        "exactly X = 2 loyalty counters are removed"
    );
    resolve_stack(&mut r);

    let tapped = |id: ObjectId| r.state().objects[&id].tapped;
    assert!(
        !tapped(relics[0]) && !tapped(relics[1]),
        "the two target artifacts untap"
    );
    assert!(
        tapped(relics[2]),
        "the artifact that was not targeted stays tapped"
    );
}
