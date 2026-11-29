//! A printed "…Role token attached to up to one target creature" host is an
//! OPTIONAL announced target: the spell or ability may be announced with no
//! host, and the rest of its instructions still happen. When the host is
//! declined the token is not created at all — the token seam drops an Aura with
//! no bound host before the replacement pipeline, so no creation event exists —
//! and no Role token may exist in ANY zone AND no created-token row may be left
//! behind: a token created and then swept by the unattached-Aura state-based
//! action would otherwise pass a battlefield-only check.
//!
//! Every row is driven through the real cast/activation pipeline with the
//! printed Oracle text; the negative row of each pair is the discriminating
//! assertion (declining used to be impossible because the host slot was
//! mandatory, which made the driver fail its required-slot check), and the
//! positive row is the reach guard proving the host slot still accepts a target.
//!
//! Not claimed: Ratatwotwo's ETB host selection is parser-lifted here, but its
//! attacks-or-blocks trigger is Unknown and Chef Role abilities are unsupported.

use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim Oracle text (reminder text included) from
// `crates/engine/tests/fixtures/integration_cards/`.
const CUT_IN_ORACLE: &str = "Cut In deals 4 damage to target creature.\nCreate a Young Hero Role token attached to up to one target creature you control. (If you control another Role on it, put that one into the graveyard. Enchanted creature has \"Whenever this creature attacks, if its toughness is 3 or less, put a +1/+1 counter on it.\")";
// Peregrin Took's printed Oracle text, verbatim from
// `crates/engine/tests/fixtures/integration_cards/p.jsonl` (reminder text
// included).
const PEREGRIN_TOOK_ORACLE: &str = "If one or more tokens would be created under your control, those tokens plus an additional Food token are created instead. (It's an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\nSacrifice three Foods: Draw a card.";
const ERIETTES_WHISPER_ORACLE: &str = "Target opponent discards two cards. Create a Wicked Role token attached to up to one target creature you control. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1. When this token is put into a graveyard, each opponent loses 1 life.)";
const LIVING_LECTERN_ORACLE: &str = "{1}, Sacrifice this creature: Draw a card. Create a Sorcerer Role token attached to up to one other target creature you control. Activate only as a sorcery. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1 and has \"Whenever this creature attacks, scry 1.\")";
const SHATTER_THE_OATH_ORACLE: &str = "Destroy target creature or enchantment. Create a Wicked Role token attached to up to one target creature you control. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1. When this token is put into a graveyard, each opponent loses 1 life.)";
const TWISTED_FEALTY_ORACLE: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn.\nCreate a Wicked Role token attached to up to one target creature. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1. When this token is put into a graveyard, each opponent loses 1 life.)";
const WITCHS_MARK_ORACLE: &str = "You may discard a card. If you do, draw two cards.\nCreate a Wicked Role token attached to up to one target creature you control. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1. When this token is put into a graveyard, each opponent loses 1 life.)";

fn floating_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn assert_resolved(outcome: &Outcome) {
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty(), "the spell fully resolved");
}

/// Every Role token in the game, in EVERY zone on purpose: the failure mode is
/// a token created and then swept, which a battlefield-only query cannot see.
fn role_tokens(state: &GameState) -> Vec<ObjectId> {
    state
        .objects
        .iter()
        .filter(|(_, object)| {
            object.is_token && object.card_types.subtypes.iter().any(|s| s == "Role")
        })
        .map(|(id, _)| *id)
        .collect()
}

/// No Role anywhere, and no created-token row for later anaphors to read.
fn assert_no_role(state: &GameState, context: &str) {
    assert!(
        role_tokens(state).is_empty(),
        "{context}: a declined optional host creates no Role token in any zone"
    );
    assert!(
        state.last_created_token_ids.is_empty(),
        "{context}: no created-token row may be left behind, got {:?}",
        state.last_created_token_ids
    );
}

fn assert_one_role_attached_to(state: &GameState, host: ObjectId, context: &str) {
    let roles = role_tokens(state);
    assert_eq!(roles.len(), 1, "{context}: exactly one Role token");
    let role = &state.objects[&roles[0]];
    assert_eq!(role.zone, Zone::Battlefield, "{context}");
    assert_eq!(
        role.attached_to,
        Some(AttachTarget::Object(host)),
        "{context}: the Role enters attached to the chosen host"
    );
}

/// Every Food token in EVERY zone: a replacement's output is observable even if
/// a later effect moves it, so the declined row's zero is not zone-luck.
fn food_tokens(state: &GameState) -> usize {
    state
        .objects
        .values()
        .filter(|object| object.is_token && object.card_types.subtypes.iter().any(|s| s == "Food"))
        .count()
}

// ---------------------------------------------------------------------------
// Cut In: "deals 4 damage to target creature. Create a Young Hero Role token
// attached to up to one target creature you control."
// ---------------------------------------------------------------------------

fn cut_in_cast(choose_host: bool) -> (Outcome, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cut In", false, CUT_IN_ORACLE)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    scenario.with_mana_pool(P0, floating_mana(4));
    let mut runner = scenario.build();
    let cast = runner.cast(spell).target_object(victim);
    let cast = if choose_host {
        cast.target_object(host)
    } else {
        cast
    };
    (cast.resolve(), victim, host)
}

#[test]
fn cut_in_declined_host_deals_damage_and_creates_no_role() {
    let (outcome, victim, _host) = cut_in_cast(false);
    assert_resolved(&outcome);
    // Reach guard: the first instruction happened, so the spell got past its
    // target declaration and resolved.
    assert_eq!(
        outcome.zone_of(victim),
        Zone::Graveyard,
        "4 damage destroys the 2/2"
    );
    assert_no_role(outcome.state(), "Cut In");
}

#[test]
fn cut_in_chosen_host_creates_one_role_attached_to_it() {
    let (outcome, victim, host) = cut_in_cast(true);
    assert_resolved(&outcome);
    assert_eq!(outcome.zone_of(victim), Zone::Graveyard);
    assert_one_role_attached_to(outcome.state(), host, "Cut In");
}

// ---------------------------------------------------------------------------
// Cut In + Peregrin Took: the denied Role must not give a replacement that
// appends tokens an event to act on (CR 303.4i + CR 614.7).
// ---------------------------------------------------------------------------

fn peregrin_cut_in_cast(choose_host: bool) -> (Outcome, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    scenario.add_creature_from_oracle(P0, "Peregrin Took", 2, 3, PEREGRIN_TOOK_ORACLE);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cut In", false, CUT_IN_ORACLE)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    scenario.with_mana_pool(P0, floating_mana(4));
    let mut runner = scenario.build();
    let cast = runner.cast(spell).target_object(victim);
    let cast = if choose_host {
        cast.target_object(host)
    } else {
        cast
    };
    (cast.resolve(), victim, host)
}

/// CR 303.4i + CR 614.7: declining the host means the Aura token is never
/// created, so Peregrin Took's replacement ("those tokens plus an additional
/// Food token are created instead") has no event to replace. No Role, no Food,
/// and no token-creation event — while Cut In's damage still happens.
#[test]
fn cut_in_declined_host_with_peregrin_took_creates_no_role_and_no_food() {
    let (outcome, victim, _host) = peregrin_cut_in_cast(false);
    assert_resolved(&outcome);
    // Reach guard: the first instruction happened, so the spell got past its
    // target declaration and resolved.
    assert_eq!(
        outcome.zone_of(victim),
        Zone::Graveyard,
        "4 damage destroys the 2/2"
    );
    assert_no_role(outcome.state(), "Cut In + Peregrin Took");
    assert_eq!(
        food_tokens(outcome.state()),
        0,
        "CR 614.7: the replacement has no creation event to append to"
    );
    assert!(
        !outcome
            .events()
            .iter()
            .any(|event| matches!(event, GameEvent::TokenCreated { .. })),
        "no token-creation event may be emitted for the denied Role"
    );
}

/// The reach guard for the row above, on the same board: with a chosen host the
/// Role is created and Peregrin's replacement does apply — exactly one Role on
/// the host and exactly one Food.
#[test]
fn cut_in_chosen_host_with_peregrin_took_creates_one_role_and_one_food() {
    let (outcome, victim, host) = peregrin_cut_in_cast(true);
    assert_resolved(&outcome);
    assert_eq!(outcome.zone_of(victim), Zone::Graveyard);
    assert_one_role_attached_to(outcome.state(), host, "Cut In + Peregrin Took");
    assert_eq!(
        food_tokens(outcome.state()),
        1,
        "reach guard: Peregrin's replacement applies on this board"
    );
}

// ---------------------------------------------------------------------------
// Eriette's Whisper / Shatter the Oath / Twisted Fealty / Living Lectern.
// ---------------------------------------------------------------------------

#[test]
fn eriettes_whisper_declined_host_still_discards_and_creates_no_role() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_card_to_hand(P1, "Filler One");
    let second = scenario.add_card_to_hand(P1, "Filler Two");
    scenario.add_creature(P0, "Host", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Eriette's Whisper", false, ERIETTES_WHISPER_ORACLE)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    scenario.with_mana_pool(P0, floating_mana(4));
    let mut runner = scenario.build();
    let outcome = runner
        .cast(spell)
        .target_player(P1)
        .discard(&[first, second])
        .resolve();
    assert_resolved(&outcome);
    // Reach guard: the opponent discarded two cards.
    outcome.assert_hand_drawn(P1, -2);
    outcome.assert_zone(&[first, second], Zone::Graveyard);
    assert_no_role(outcome.state(), "Eriette's Whisper");
}

#[test]
fn shatter_the_oath_declined_host_still_destroys_and_creates_no_role() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    scenario.add_creature(P0, "Host", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter the Oath", false, SHATTER_THE_OATH_ORACLE)
        .with_mana_cost(ManaCost::generic(5))
        .id();
    scenario.with_mana_pool(P0, floating_mana(5));
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_object(victim).resolve();
    assert_resolved(&outcome);
    assert_eq!(outcome.zone_of(victim), Zone::Graveyard);
    assert_no_role(outcome.state(), "Shatter the Oath");
}

#[test]
fn twisted_fealty_declined_host_still_steals_and_creates_no_role() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let theirs = scenario.add_creature(P1, "Their Creature", 2, 2).id();
    scenario.add_creature(P0, "Host", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Twisted Fealty", false, TWISTED_FEALTY_ORACLE)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    scenario.with_mana_pool(P0, floating_mana(3));
    let mut runner = scenario.build();
    // Start tapped so the untap instruction is observable.
    runner.state_mut().objects.get_mut(&theirs).unwrap().tapped = true;
    let outcome = runner.cast(spell).target_object(theirs).resolve();
    assert_resolved(&outcome);
    // Reach guard: control changed and the creature untapped.
    assert_eq!(outcome.state().objects[&theirs].controller, P0);
    assert!(
        !outcome.state().objects[&theirs].tapped,
        "Twisted Fealty untaps the stolen creature"
    );
    assert_no_role(outcome.state(), "Twisted Fealty");
}

#[test]
fn twisted_fealty_chosen_host_creates_one_role_attached_to_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let theirs = scenario.add_creature(P1, "Their Creature", 2, 2).id();
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Twisted Fealty", false, TWISTED_FEALTY_ORACLE)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    scenario.with_mana_pool(P0, floating_mana(3));
    let mut runner = scenario.build();
    // Start tapped so the untap instruction is observable on this row too.
    runner.state_mut().objects.get_mut(&theirs).unwrap().tapped = true;
    let outcome = runner.cast(spell).target_objects(&[theirs, host]).resolve();
    assert_resolved(&outcome);
    assert_eq!(outcome.state().objects[&theirs].controller, P0);
    assert!(
        !outcome.state().objects[&theirs].tapped,
        "Twisted Fealty untaps the stolen creature"
    );
    assert_one_role_attached_to(outcome.state(), host, "Twisted Fealty");
}

fn living_lectern_activate(choose_host: bool) -> (Outcome, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Drawn Card"]);
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    let lectern = scenario
        .add_creature_from_oracle(P0, "Living Lectern", 0, 4, LIVING_LECTERN_ORACLE)
        .id();
    scenario.with_mana_pool(P0, floating_mana(1));
    let mut runner = scenario.build();
    let index = runner.state().objects[&lectern]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Living Lectern's activated ability");
    let activation = runner.activate(lectern, index).pay_with(&[lectern]);
    let activation = if choose_host {
        activation.target_object(host)
    } else {
        activation
    };
    (activation.resolve(), host)
}

#[test]
fn living_lectern_declined_host_still_draws_and_creates_no_role() {
    let (outcome, _host) = living_lectern_activate(false);
    assert_resolved(&outcome);
    // Reach guard: the sacrificed source's first instruction drew a card.
    outcome.assert_hand_drawn(P0, 1);
    assert_no_role(outcome.state(), "Living Lectern");
}

#[test]
fn living_lectern_chosen_host_creates_one_role_attached_to_it() {
    let (outcome, host) = living_lectern_activate(true);
    assert_resolved(&outcome);
    outcome.assert_hand_drawn(P0, 1);
    assert_one_role_attached_to(outcome.state(), host, "Living Lectern");
}

// ---------------------------------------------------------------------------
// Witch's Mark: the discard is accepted, the Role host is declined.
// The complementary row (discard declined, host chosen) is the phase-7 gate
// witness `witchs_mark_declined_still_creates_the_role_on_the_declared_creature`.
// ---------------------------------------------------------------------------

/// Open the raw cast pipeline instead of the fluent `SpellCast` driver: the
/// driver answers the announcement-time `TargetSelection` for an optional slot
/// with `None`, so a `.resolve()` row could never observe the host being offered.
fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast begins and stops at its announcement-time target prompt");
}

/// CR 601.2c: the "up to one target creature you control" host is announced as
/// the spell is cast. The slot must be optional and the legal creature must be
/// a candidate — otherwise the row is testing an empty candidate pool, not a
/// declined optional target.
fn assert_cast_prompt_offers_optional_host(runner: &GameRunner, host: ObjectId, context: &str) {
    let (target_slots, selection) = match &runner.state().waiting_for {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } => (target_slots, selection),
        other => panic!(
            "{context}: expected the announcement-time TargetSelection prompt, got {other:?}"
        ),
    };
    let slot = target_slots
        .get(selection.current_slot)
        .unwrap_or_else(|| panic!("{context}: no slot at {}", selection.current_slot));
    assert!(
        slot.optional,
        "{context}: the announced host slot must be optional"
    );
    assert!(
        slot.legal_targets.contains(&TargetRef::Object(host)),
        "{context}: the legal host must be a candidate, got {:?}",
        slot.legal_targets
    );
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player must exist")
        .hand
        .len()
}

fn assert_at_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the spell fully resolved");
}

/// Accept the optional discard and finish Witch's Mark, collecting every event
/// the resolution emits.
fn resolve_witchs_mark(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            // CR 608.2d: "You may discard a card" — accept.
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            // CR 701.9b: discard the offered card.
            WaitingFor::DiscardChoice { count, cards, .. } => GameAction::SelectCards {
                cards: cards.into_iter().take(count).collect(),
            },
            other => panic!("Witch's Mark resolution reached an unexpected {other:?}"),
        };
        events.extend(
            runner
                .act(action)
                .expect("the resolution action is accepted")
                .events,
        );
    }
    panic!("Witch's Mark resolution did not settle at a priority window");
}

#[test]
fn witchs_mark_accepted_discard_with_declined_host_draws_two_and_creates_no_role() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let discard = scenario.add_card_to_hand(P0, "Discard Fodder");
    // A legal host under the caster's control, so the decline is a declined
    // optional target rather than an empty candidate pool.
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    scenario.with_library_top(P0, &["L1", "L2"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Witch's Mark", false, WITCHS_MARK_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    scenario.with_mana_pool(P0, floating_mana(2));
    let mut runner = scenario.build();

    begin_cast(&mut runner, spell);
    assert_cast_prompt_offers_optional_host(&runner, host, "Witch's Mark (declined)");
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("the optional host slot accepts a decline");

    let hand_at_commit = hand_size(&runner, P0);
    let events = resolve_witchs_mark(&mut runner);

    // Reach guard: discard one, draw two => net +1 card in hand.
    assert_eq!(
        hand_size(&runner, P0) as i64 - hand_at_commit as i64,
        1,
        "discard one, draw two: net +1 card in hand"
    );
    assert_eq!(runner.state().objects[&discard].zone, Zone::Graveyard);
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0)
            })
            .count(),
        2,
        "the accepted discard draws two separate cards"
    );
    assert_at_priority(&runner);
    assert_no_role(runner.state(), "Witch's Mark");
}

/// The reach guard for the row above: the same board, with the offered host
/// selected through the same announcement-time prompt, proves the slot was both
/// offered and legal before the Role is created and attached.
#[test]
fn witchs_mark_accepted_discard_with_chosen_host_creates_one_role_attached_to_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_hand(P0, "Discard Fodder");
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    scenario.with_library_top(P0, &["L1", "L2"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Witch's Mark", false, WITCHS_MARK_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    scenario.with_mana_pool(P0, floating_mana(2));
    let mut runner = scenario.build();

    begin_cast(&mut runner, spell);
    assert_cast_prompt_offers_optional_host(&runner, host, "Witch's Mark (chosen)");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        })
        .expect("the optional host slot accepts the legal host");

    let hand_at_commit = hand_size(&runner, P0);
    resolve_witchs_mark(&mut runner);

    assert_eq!(
        hand_size(&runner, P0) as i64 - hand_at_commit as i64,
        1,
        "discard one, draw two: net +1 card in hand"
    );
    assert_at_priority(&runner);
    assert_one_role_attached_to(runner.state(), host, "Witch's Mark");
}
