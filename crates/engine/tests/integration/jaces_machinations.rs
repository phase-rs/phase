//! CR 606.3 + CR 304.5 + CR 611.2a + CR 611.2c + CR 514.2 + CR 701.71a:
//! Jace's Machinations — duration-scoped transient `ActivateAsInstant` loyalty
//! timing permission paired with `Empower Jace 8`.
//!
//! Verbatim MTGJSON Oracle text (5.3.0+20261127):
//! - Jace's Machinations ({2}{U}, Instant):
//!   "Until end of turn, you may activate loyalty abilities of Jace planeswalkers
//!   you control on any player's turn any time you could cast an instant.
//!   Empower Jace 8. (Put eight loyalty counters on a Jace token you control.
//!   If you don't control one, first create a blue Jace planeswalker token with
//!   \"[−1]: Surveil 1\" and \"[−3]: Draw a card.\")"
//! - Jace, the Mind Sculptor (verbatim MTGJSON Oracle text)
//! - Ajani Goldmane (verbatim MTGJSON Oracle text)
//! - Glint-Horn Buccaneer (verbatim MTGJSON Oracle text) — R6's printed
//!   cleanup discard trigger
//! - Sudden Shock (verbatim MTGJSON Oracle text) — R7's split-second carrier

use engine::ai_support::legal_actions;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::{AbilityCost, ContinuousModification};
use engine::types::actions::{DebugAction, DebugTokenRequest, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

/// Jace's Machinations (verbatim MTGJSON Oracle text).
const JACES_MACHINATIONS: &str = "Until end of turn, you may activate loyalty abilities of Jace planeswalkers you control on any player's turn any time you could cast an instant.\nEmpower Jace 8. (Put eight loyalty counters on a Jace token you control. If you don't control one, first create a blue Jace planeswalker token with \"[\u{2212}1]: Surveil 1\" and \"[\u{2212}3]: Draw a card.\")";

/// Jace, the Mind Sculptor (verbatim MTGJSON Oracle text).
const JACE_THE_MIND_SCULPTOR: &str = "[+2]: Look at the top card of target player's library. You may put that card on the bottom of that player's library.\n[0]: Draw three cards, then put two cards from your hand on top of your library in any order.\n[\u{2212}1]: Return target creature to its owner's hand.\n[\u{2212}12]: Exile all cards from target player's library, then that player shuffles their hand into their library.";

/// Ajani Goldmane (verbatim MTGJSON Oracle text) — non-Jace planeswalker control.
const AJANI_GOLDMANE: &str = "[+1]: You gain 2 life.\n[\u{2212}1]: Put a +1/+1 counter on each creature you control. Those creatures gain vigilance until end of turn.\n[\u{2212}6]: Create a white Avatar creature token. It has \"This token's power and toughness are each equal to your life total.\"";

/// Sudden Shock (verbatim MTGJSON Oracle text) — split second's printed carrier.
const SUDDEN_SHOCK: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nSudden Shock deals 2 damage to any target.";

/// Glint-Horn Buccaneer (verbatim MTGJSON Oracle text) — the printed discard
/// trigger that opens cleanup's first priority window in R6.
const GLINT_HORN_BUCCANEER: &str = "Haste\nWhenever you discard a card, this creature deals 1 damage to each opponent.\n{1}{R}, Discard a card: Draw a card. Activate only if this creature is attacking.";

/// FRA Jace planeswalker token preset UUID (known-tokens.toml).
const JACE_TOKEN_PRESET_ID: &str = "635f825d-d6fb-59ac-a807-af08713a3794";

fn activation(id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn offered(runner: &GameRunner, id: ObjectId, ability_index: usize) -> bool {
    legal_actions(runner.state()).contains(&activation(id, ability_index))
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> Option<u32> {
    runner.state().objects[&id].loyalty(Reader::Outside)
}

fn loyalty_ability_index(runner: &GameRunner, id: ObjectId, amount: i32) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: a }) if a == amount))
        .unwrap_or_else(|| panic!("expected loyalty ability [{amount}] on {id:?}"))
}

fn jace_tokens(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &state.objects[id];
            obj.is_token
                && obj.controller == controller
                && obj.card_types.core_types.contains(&CoreType::Planeswalker)
                && obj.card_types.subtypes.iter().any(|s| s == "Jace")
        })
        .collect()
}

fn has_transient_activate_as_instant(state: &GameState) -> bool {
    state.transient_continuous_effects.iter().any(|tce| {
        tce.modifications.iter().any(|m| {
            matches!(
                m,
                ContinuousModification::GrantStaticAbility { definition }
                    if matches!(definition.mode, StaticMode::ActivateAsInstant { .. })
            )
        })
    })
}

fn set_window(runner: &mut GameRunner, active: PlayerId, phase: Phase, priority: PlayerId) {
    let state = runner.state_mut();
    state.active_player = active;
    state.phase = phase;
    state.priority_player = priority;
    state.waiting_for = WaitingFor::Priority { player: priority };
    evaluate_layers(state);
}

fn pass_until_stack_empty(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve stack");
    }
    assert!(
        runner.state().stack.is_empty(),
        "stack must resolve cleanly"
    );
}

fn seed_jace_token(runner: &mut GameRunner, owner: PlayerId, start_loyalty: u32) -> ObjectId {
    runner.state_mut().debug_mode = true;
    runner
        .act(GameAction::Debug(DebugAction::CreateToken {
            request: DebugTokenRequest::Preset {
                preset_id: JACE_TOKEN_PRESET_ID.to_string(),
                owner,
                power_override: None,
                toughness_override: None,
                enter_with_counters: vec![(CounterType::Loyalty, start_loyalty)],
            },
            count: 1,
            run_etb: false,
        }))
        .expect("debug CreateToken must succeed");
    runner.state_mut().debug_mode = false;
    let created = runner.state().last_created_token_ids.clone();
    assert_eq!(created.len(), 1);
    created[0]
}

fn add_jace_planeswalker_after_resolution(
    runner: &mut GameRunner,
    controller: PlayerId,
    name: &str,
) -> ObjectId {
    let parsed = engine::parser::oracle::parse_oracle_text(
        JACE_THE_MIND_SCULPTOR,
        name,
        &[],
        &["Planeswalker".to_string()],
        &["Jace".to_string()],
    );
    let state = runner.state_mut();
    let card_id = engine::types::identifiers::CardId(state.next_object_id);
    let id = engine::game::zones::create_object(
        state,
        card_id,
        controller,
        name.to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Planeswalker);
    obj.card_types.subtypes.push("Jace".to_string());
    obj.base_card_types = obj.card_types.clone();
    obj.set_loyalty(Some(3));
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, 3);
    obj.abilities = std::sync::Arc::new(parsed.abilities);
    obj.base_abilities = obj.abilities.clone();
    state.layers_dirty.mark_full();
    evaluate_layers(state);
    id
}

/// R1 (CR 606.3 + CR 304.5 + CR 611.2c + CR 701.71a): Casting verbatim Jace's
/// Machinations on an opponent's turn resolves with zero optional prompts,
/// installs the transient instant-timing permission, creates an 8-loyalty Jace
/// token (or adds +8 to an existing Jace token), and lets P0 activate the Jace
/// token's [−3]: Draw a card immediately on the opponent's turn (and even with
/// another spell on the stack).
#[test]
fn jaces_machinations_cast_on_opponents_turn_empowers_and_allows_instant_jace_activation() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let mut r = s.build();
    // Opponent's main phase, P0 holds priority.
    set_window(&mut r, P1, Phase::PreCombatMain, P0);

    let hand_before_cast = r.state().players[0].hand.len();
    r.cast(spell).resolve();

    // Completion boundary: empty stack, back at Priority with no optional prompt.
    assert!(r.state().stack.is_empty(), "Jace's Machinations resolved");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "no optional resolution prompt; got {:?}",
        r.state().waiting_for
    );
    assert!(
        has_transient_activate_as_instant(r.state()),
        "transient ActivateAsInstant permission must be installed"
    );

    let tokens = jace_tokens(r.state(), P0);
    assert_eq!(tokens.len(), 1, "Empower Jace 8 created one Jace token");
    let jace_token = tokens[0];
    assert_eq!(loyalty(&r, jace_token), Some(8), "Jace token has 8 loyalty");

    // Give P0 priority on P1's main phase (non-sorcery window) and verify both
    // [−1] and [−3] are offered.
    set_window(&mut r, P1, Phase::PreCombatMain, P0);
    let minus_one = loyalty_ability_index(&r, jace_token, -1);
    let minus_three = loyalty_ability_index(&r, jace_token, -3);
    assert!(
        offered(&r, jace_token, minus_one),
        "Jace token [−1] must be offered on opponent's turn"
    );
    assert!(
        offered(&r, jace_token, minus_three),
        "Jace token [−3] must be offered on opponent's turn"
    );

    // Activate [−3]: Draw a card through apply() and resolve cleanly.
    r.act(activation(jace_token, minus_three))
        .expect("activating Jace token [−3] on opponent's turn must succeed");
    assert_eq!(r.state().stack.len(), 1, "loyalty ability uses the stack");
    assert_eq!(
        loyalty(&r, jace_token),
        Some(5),
        "loyalty cost −3 paid (8 -> 5)"
    );
    pass_until_stack_empty(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand_before_cast, // -1 cast spell, +1 drawn card
        "[−3] drew a card on opponent's turn"
    );

    // Existing-token variant (Official Ruling #12): when P0 already controls a
    // 2-loyalty Jace token, Jace's Machinations adds +8 to it (total 10, no
    // second token) and grants instant timing even with a non-empty stack.
    let mut s2 = GameScenario::new();
    s2.at_phase(Phase::PreCombatMain);
    s2.with_library_top(P0, &["Card X", "Card Y"]);
    let spell2 = s2
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let ajani = s2
        .add_planeswalker_from_oracle(P0, "Ajani Goldmane", "Ajani", 4, AJANI_GOLDMANE)
        .id();
    let mut r2 = s2.build();
    let existing_token = seed_jace_token(&mut r2, P0, 2);
    set_window(&mut r2, P0, Phase::PreCombatMain, P0);
    r2.cast(spell2).resolve();
    assert_eq!(
        jace_tokens(r2.state(), P0),
        vec![existing_token],
        "existing Jace token must be empowered instead of creating a second"
    );
    assert_eq!(loyalty(&r2, existing_token), Some(10));

    // Put Ajani's [+1] on the stack so the stack is non-empty (non-sorcery window).
    let ajani_plus = loyalty_ability_index(&r2, ajani, 1);
    r2.act(activation(ajani, ajani_plus))
        .expect("Ajani [+1] on P0 main");
    assert_eq!(r2.state().stack.len(), 1);
    let m3 = loyalty_ability_index(&r2, existing_token, -3);
    assert!(
        offered(&r2, existing_token, m3),
        "Jace token [−3] must be offered with a non-empty stack"
    );
    r2.act(activation(existing_token, m3))
        .expect("Jace token [−3] must activate in response to a stack entry");
    assert_eq!(loyalty(&r2, existing_token), Some(7));
}

/// R2 (CR 611.2c + CR 205.3j): The permission dynamically covers a Jace
/// planeswalker (Jace, the Mind Sculptor) that enters AFTER Jace's Machinations
/// resolves in the same turn, while excluding a non-Jace planeswalker (Ajani
/// Goldmane) controlled by P0.
#[test]
fn jaces_machinations_covers_later_entering_jace_and_excludes_non_jace() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Top P0"]);
    s.with_library_top(P1, &["Top P1"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let ajani = s
        .add_planeswalker_from_oracle(P0, "Ajani Goldmane", "Ajani", 4, AJANI_GOLDMANE)
        .id();
    let mut r = s.build();

    // Reach-guard: Ajani's [+1] IS legal on P0's own empty-stack main phase.
    set_window(&mut r, P0, Phase::PreCombatMain, P0);
    let ajani_plus = loyalty_ability_index(&r, ajani, 1);
    assert!(
        offered(&r, ajani, ajani_plus),
        "reach-guard: Ajani [+1] must be legal during P0's main phase"
    );

    // Resolve Jace's Machinations first, THEN enter Jace, the Mind Sculptor later in the same turn.
    r.cast(spell).resolve();
    let jtms = add_jace_planeswalker_after_resolution(&mut r, P0, "Jace, the Mind Sculptor");

    // Move to combat (outside sorcery timing).
    set_window(&mut r, P0, Phase::DeclareAttackers, P0);
    let jtms_zero = loyalty_ability_index(&r, jtms, 0);
    assert!(
        offered(&r, jtms, jtms_zero),
        "CR 611.2c: later-entering Jace, the Mind Sculptor must gain instant loyalty timing"
    );
    assert!(
        !offered(&r, ajani, ajani_plus),
        "CR 205.3j: non-Jace planeswalker (Ajani) must NOT be offered at instant timing"
    );
    assert!(
        r.act(activation(ajani, ajani_plus)).is_err(),
        "direct activation of Ajani during combat must be rejected"
    );

    // Confirm the later-entering Jace actually activates through apply().
    r.act(activation(jtms, jtms_zero))
        .expect("later-entering Jace [0] must activate during combat");
    assert_eq!(r.state().stack.len(), 1);
}

/// R3 (CR 109.5 + CR 608.2c + CR 611.2c): Permission is latched to the spell's
/// controller (P0) only — P1's Jace planeswalker does NOT gain instant timing
/// from P0's Jace's Machinations, while P0's Jace DOES in the same combat window.
#[test]
fn jaces_machinations_permission_is_scoped_to_controller_only() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["P0 Card"]);
    s.with_library_top(P1, &["P1 Card"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let p1_jace = s
        .add_planeswalker_from_oracle(
            P1,
            "Jace, the Mind Sculptor",
            "Jace",
            3,
            JACE_THE_MIND_SCULPTOR,
        )
        .id();
    let mut r = s.build();

    // Reach-guard: P1's Jace IS legal on P1's own empty-stack main phase.
    set_window(&mut r, P1, Phase::PreCombatMain, P1);
    let p1_jace_zero = loyalty_ability_index(&r, p1_jace, 0);
    assert!(
        offered(&r, p1_jace, p1_jace_zero),
        "reach-guard: P1's Jace must be legal on P1's own main phase"
    );

    // P0 casts Jace's Machinations during P0's main phase.
    set_window(&mut r, P0, Phase::PreCombatMain, P0);
    r.cast(spell).resolve();
    let p0_jace_token = jace_tokens(r.state(), P0)[0];
    let p0_m3 = loyalty_ability_index(&r, p0_jace_token, -3);

    // P0's combat step: when P1 holds priority, P1's Jace is refused.
    set_window(&mut r, P0, Phase::DeclareAttackers, P1);
    assert!(
        !offered(&r, p1_jace, p1_jace_zero),
        "P1's Jace must NOT gain instant timing from P0's Jace's Machinations"
    );
    assert!(
        r.act(activation(p1_jace, p1_jace_zero)).is_err(),
        "direct activation of P1's Jace on P0's combat must be rejected"
    );

    // Same combat step with P0 holding priority: P0's Jace token IS offered and activates.
    set_window(&mut r, P0, Phase::DeclareAttackers, P0);
    assert!(
        offered(&r, p0_jace_token, p0_m3),
        "reach-guard: P0's Jace token must be offered in the same combat step"
    );
    r.act(activation(p0_jace_token, p0_m3))
        .expect("P0's Jace token activates during combat");
    assert_eq!(loyalty(&r, p0_jace_token), Some(5));
}

/// R4 (CR 606.3 + Official Ruling 2026-08-21): Jace's Machinations preserves
/// the once-per-permanent-per-turn loyalty activation cap — after activating
/// [−1] on the Jace token, a second activation on that same token is refused,
/// while a second Jace (Jace, the Mind Sculptor) can still activate once in
/// the exact same window.
#[test]
fn jaces_machinations_preserves_once_per_turn_loyalty_cap() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Card 1", "Card 2", "Card 3", "Card 4"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let jtms = s
        .add_planeswalker_from_oracle(
            P0,
            "Jace, the Mind Sculptor",
            "Jace",
            3,
            JACE_THE_MIND_SCULPTOR,
        )
        .id();
    let mut r = s.build();
    set_window(&mut r, P1, Phase::DeclareAttackers, P0);
    r.cast(spell).resolve();

    let jace_token = jace_tokens(r.state(), P0)[0];
    let m1 = loyalty_ability_index(&r, jace_token, -1);
    let m3 = loyalty_ability_index(&r, jace_token, -3);
    let jtms_zero = loyalty_ability_index(&r, jtms, 0);

    set_window(&mut r, P1, Phase::DeclareAttackers, P0);
    // Activate [−3] on the Jace token (8 -> 5).
    r.act(activation(jace_token, m3))
        .expect("first loyalty activation on Jace token must succeed");
    pass_until_stack_empty(&mut r);
    assert_eq!(loyalty(&r, jace_token), Some(5));

    // Second activation on the SAME Jace token must be refused (both [−1] and [−3]).
    set_window(&mut r, P1, Phase::DeclareAttackers, P0);
    assert!(
        !offered(&r, jace_token, m1),
        "CR 606.3: second loyalty activation ([−1]) on same Jace token must not be offered"
    );
    assert!(
        !offered(&r, jace_token, m3),
        "CR 606.3: second loyalty activation ([−3]) on same Jace token must not be offered"
    );
    assert!(
        r.act(activation(jace_token, m1)).is_err(),
        "CR 606.3: direct second activation on same Jace token must fail"
    );

    // Reach-guard: the permission is still live — P0's OTHER Jace CAN activate once.
    assert!(
        offered(&r, jtms, jtms_zero),
        "reach-guard: second Jace planeswalker can still activate once in the same turn/window"
    );
    r.act(activation(jtms, jtms_zero))
        .expect("second Jace planeswalker activates once on opponent's combat");
    assert_eq!(r.state().stack.len(), 1);
}

/// R5 (CR 611.2a + CR 611.2c): After Jace's Machinations resolves into the
/// graveyard — and even if it is then exiled from the graveyard — the
/// player-scoped transient permission stays active for the rest of the turn.
#[test]
fn jaces_machinations_survives_source_in_graveyard_and_exile() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Card A", "Card B"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let mut r = s.build();
    set_window(&mut r, P1, Phase::DeclareAttackers, P0);
    r.cast(spell).resolve();

    assert_eq!(
        r.state().objects[&spell].zone,
        Zone::Graveyard,
        "resolved instant moves to graveyard"
    );

    // Exile Jace's Machinations from the graveyard through the real zone-change path.
    let mut events = Vec::new();
    move_to_zone(r.state_mut(), spell, Zone::Exile, &mut events);
    assert_eq!(r.state().objects[&spell].zone, Zone::Exile);

    set_window(&mut r, P1, Phase::DeclareAttackers, P0);
    let jace_token = jace_tokens(r.state(), P0)[0];
    let m3 = loyalty_ability_index(&r, jace_token, -3);
    assert!(
        offered(&r, jace_token, m3),
        "CR 611.2a/c: instant loyalty permission must survive source being exiled"
    );
    r.act(activation(jace_token, m3))
        .expect("Jace token activates [−3] after Jace's Machinations is exiled");
    pass_until_stack_empty(&mut r);
    assert_eq!(loyalty(&r, jace_token), Some(5));
}

/// R6 (CR 514.2 + CR 611.2a): The transient permission expires at cleanup —
/// it stays legal through the last end-step priority window and is refused at
/// cleanup's first priority window, before the turn changes. Observing the
/// cleanup boundary (not merely P1's next turn) rules out a runtime
/// registration that expires early, e.g. at end of combat. The window is opened
/// by Glint-Horn Buccaneer's printed discard trigger (CR 514.3a), not a
/// synthetic ability.
#[test]
fn jaces_machinations_expires_at_cleanup() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain);
    s.with_library_top(P0, &["P0 Card 1", "P0 Card 2"]);
    s.with_library_top(P1, &["P1 Card 1", "P1 Card 2"]);
    // P0 casts down to eight cards; the cleanup discard (CR 514.1) then fires
    // Glint-Horn Buccaneer's printed discard trigger, which opens cleanup's
    // first priority window (CR 514.3a).
    s.with_cards_in_hand(
        P0,
        &[
            "Filler 1", "Filler 2", "Filler 3", "Filler 4", "Filler 5", "Filler 6", "Filler 7",
            "Filler 8",
        ],
    );
    let buccaneer = s
        .add_creature(P0, "Glint-Horn Buccaneer", 2, 4)
        .from_oracle_text_with_keywords(&["Haste"], GLINT_HORN_BUCCANEER)
        .id();
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let mut r = s.build();
    set_window(&mut r, P0, Phase::PostCombatMain, P0);
    r.cast(spell).resolve();
    assert!(has_transient_activate_as_instant(r.state()));

    let jace_token = jace_tokens(r.state(), P0)[0];
    let m3 = loyalty_ability_index(&r, jace_token, -3);

    // Last end-step priority window: the permission is still live.
    r.advance_to_end_step();
    assert_eq!(r.state().phase, Phase::End);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "the end step opens a priority window; got {:?}",
        r.state().waiting_for
    );
    assert!(
        offered(&r, jace_token, m3),
        "reach-guard: the instant-timing permission must still allow [−3] in the end step"
    );

    // Cross the end-step → cleanup boundary. The driver stops at cleanup's
    // CR 514.1 discard prompt, before any CR 514.2 expiry.
    let turn = r.state().turn_number;
    r.advance_to_phase(Phase::Cleanup);
    assert_eq!(
        (r.state().phase, r.state().turn_number),
        (Phase::Cleanup, turn),
        "the turn has not changed at cleanup's discard prompt"
    );
    let discarded = match r.state().waiting_for.clone() {
        WaitingFor::DiscardToHandSize { player, cards, .. } => {
            assert_eq!(player, P0, "P0 owns the cleanup discard");
            *cards.first().expect("the discard prompt offers P0's hand")
        }
        other => panic!("expected cleanup's discard prompt, got {other:?}"),
    };
    r.act(GameAction::SelectCards {
        cards: vec![discarded],
    })
    .expect("discard down to hand size");

    // CR 514.3a: the printed Buccaneer trigger is the ability that opened this
    // priority window — it is the only stack entry and its source is the
    // Buccaneer, so the window cannot be attributed to anything else.
    assert_eq!(
        r.state().stack.len(),
        1,
        "cleanup's first priority window must hold exactly the Buccaneer trigger"
    );
    assert!(
        matches!(
            &r.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == buccaneer
        ),
        "the stack entry must be Glint-Horn Buccaneer's discard trigger, got {:?}",
        r.state().stack[0].kind
    );
    let opponent_life = r.state().players[1].life;

    // CR 514.3a + CR 514.2: the discard trigger opens cleanup's first priority
    // window, and the until-end-of-turn permission has already ended.
    assert_eq!(
        (r.state().phase, r.state().turn_number),
        (Phase::Cleanup, turn),
        "the cleanup priority window still belongs to the ending turn"
    );
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the cleanup trigger must open a priority window for P0; got {:?}",
        r.state().waiting_for
    );
    assert!(
        !has_transient_activate_as_instant(r.state()),
        "CR 514.2: the UntilEndOfTurn ActivateAsInstant grant must be pruned at cleanup"
    );
    assert!(
        !offered(&r, jace_token, m3),
        "CR 514.2: Jace token [−3] must NOT be offered at cleanup's first priority window"
    );
    assert!(
        r.act(activation(jace_token, m3)).is_err(),
        "CR 514.2: direct activation of Jace token must fail at cleanup's first priority window"
    );

    // Finish the cleanup (resolve the Buccaneer trigger and run the repeated
    // cleanup) so the test also proves the trigger resolved and the turn
    // changes afterwards.
    for _ in 0..16 {
        if r.state().turn_number != turn {
            break;
        }
        r.act(GameAction::PassPriority)
            .expect("pass priority to finish cleanup");
    }
    assert_eq!(r.state().turn_number, turn + 1, "cleanup ends the turn");
    assert_eq!(r.state().active_player, P1);
    assert_eq!(
        r.state().players[1].life,
        opponent_life - 1,
        "the Buccaneer trigger resolved for 1 damage before the turn changed"
    );
}

/// R7 (CR 702.61a + CR 304.5 + CR 606.3): the instant-timing permission must
/// not let a submitted loyalty activation bypass split second. While Sudden
/// Shock is on the stack the activation is refused; after Shock resolves in the
/// same turn the same activation is accepted.
#[test]
fn jaces_machinations_loyalty_activation_is_refused_under_split_second() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Card A", "Card B"]);
    let machinations = s
        .add_spell_to_hand_from_oracle(P0, "Jace's Machinations", true, JACES_MACHINATIONS)
        .id();
    let mut shock = s.add_spell_to_hand(P1, "Sudden Shock", true);
    shock
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .from_oracle_text_with_keywords(&["Split second"], SUDDEN_SHOCK);
    let sudden_shock = shock.id();
    s.with_mana_pool(
        P1,
        [ManaType::Red, ManaType::Red]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, Vec::new()))
            .to_vec(),
    );
    let mut r = s.build();

    // P1's main phase, P0 holds priority: Jace's Machinations resolves and
    // installs the instant-timing permission on P0's Jace token.
    set_window(&mut r, P1, Phase::PreCombatMain, P0);
    r.cast(machinations).resolve();
    assert!(has_transient_activate_as_instant(r.state()));
    // P1's turn, P0 holding priority (as R1's window does).
    set_window(&mut r, P1, Phase::PreCombatMain, P0);
    let jace_token = jace_tokens(r.state(), P0)[0];
    let m3 = loyalty_ability_index(&r, jace_token, -3);
    assert!(
        offered(&r, jace_token, m3),
        "reach-guard: the permission is live before split second"
    );

    // P0 passes to P1, who casts Sudden Shock ({1}{R}) targeting P0.
    r.act(GameAction::PassPriority)
        .expect("pass priority to P1");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to cast Sudden Shock; got {:?}",
        r.state().waiting_for
    );
    {
        // CR 117.3c: the caster holds priority with the spell on the stack.
        // Hand it back to P0 so the refused activation is attributable to split
        // second, not to priority ownership.
        let mut commit = r.cast(sudden_shock).target_player(P0).commit();
        commit
            .act(GameAction::PassPriority)
            .expect("pass priority back to P0 under split second");
    }
    assert_eq!(r.state().stack.len(), 1, "Sudden Shock is on the stack");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority under split second; got {:?}",
        r.state().waiting_for
    );

    // CR 702.61a: the submitted activation is rejected while Sudden Shock is on
    // the stack — the loyalty fast path must consult the shared guard.
    assert!(
        !offered(&r, jace_token, m3),
        "CR 702.61a: split second must suppress the offered loyalty activation"
    );
    let loyalty_before = loyalty(&r, jace_token);
    assert!(
        r.act(activation(jace_token, m3)).is_err(),
        "CR 702.61a: a submitted loyalty activation must be rejected under split second"
    );
    assert_eq!(loyalty(&r, jace_token), loyalty_before, "loyalty unchanged");
    assert_eq!(
        r.state().stack.len(),
        1,
        "the rejected activation left the stack unchanged"
    );

    // Resolve Sudden Shock (2 damage to P0) and hand priority back to P0; the
    // turn does not change.
    let turn = r.state().turn_number;
    let active = r.state().active_player;
    for _ in 0..6 {
        if r.state().stack.is_empty()
            && matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        r.act(GameAction::PassPriority)
            .expect("pass priority to resolve Sudden Shock");
    }
    assert!(r.state().stack.is_empty(), "Sudden Shock resolved");
    assert_eq!(r.state().players[0].life, 18, "Sudden Shock dealt 2 to P0");
    assert_eq!(r.state().turn_number, turn, "still the same turn");
    assert_eq!(r.state().active_player, active, "still P1's turn");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority once Shock is gone; got {:?}",
        r.state().waiting_for
    );

    // Same turn, split second gone: the permission accepts the activation.
    assert!(
        offered(&r, jace_token, m3),
        "reach-guard: [−3] is offered again once split second is gone"
    );
    r.act(activation(jace_token, m3))
        .expect("activation accepted after Sudden Shock resolves");
    assert_eq!(r.state().stack.len(), 1, "loyalty ability uses the stack");
    pass_until_stack_empty(&mut r);
    assert_eq!(loyalty(&r, jace_token), Some(5), "loyalty cost −3 paid");
}
