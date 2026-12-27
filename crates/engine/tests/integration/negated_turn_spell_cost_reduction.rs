//! CR 604.1 + CR 601.2f regression (runtime cast pipeline): a "During turns other
//! than yours, spells you cast cost {N} less" reducer (Geyser Drake, Naiad of
//! Hidden Coves) must reduce the controller's spells ONLY on turns that are not
//! the controller's — the leading negated-turn clause maps to
//! `StaticCondition::Not(DuringYourTurn)`.
//!
//! Before the fix, the leading "During turns other than yours," clause was not
//! recognized by the cost-modifier scope stripper, so the static parsed with
//! `condition: None` and the reducer applied on EVERY turn (including the
//! controller's own). CR 102.1: the active player is the player whose turn it is;
//! the gate is evaluated against the source permanent's controller.
//!
//! Drives the real cost pipeline: `GameAction::CastSpell` computes the
//! battlefield-modified cost at `WaitingFor::TargetSelection` (before payment),
//! so `pending_cast.cost.mana_value()` reads the actual reduction the resolver
//! applied. On revert the reduction applies on the controller's own turn too and
//! the "not reduced on your turn" assertion (mv == 2) fails.
//!
//! Defense Grid's "except during its controller's turn" is the caster-relative
//! sibling (CR 112.2: "its" is the spell, whose controller is the caster): it
//! spares whoever casts on their own turn, whoever controls Defense Grid. Those
//! rows build the printed cards from raw MTGJSON
//! (`fixtures/defense_grid_atomic.json`) and count the Islands a cast taps.

use std::path::Path;
use std::sync::OnceLock;

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle_static::parse_static_line;
use engine::types::ability::{
    ControllerRef, StaticCondition, TargetFilter, TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{CostModifyMode, StaticMode};
use engine::types::zones::Zone;

const GEYSER: &str = "During turns other than yours, spells you cast cost {1} less to cast.";
const HURKYLS_FINAL_MEDITATION: &str =
    "During turns other than yours, this spell costs {3} more to cast.";
const DEFENSE_GRID: &str = "Each spell costs {3} more to cast except during its controller's turn.";
const THALIA_TAX: &str = "Noncreature spells cost {1} more to cast.";

const P2: PlayerId = PlayerId(2);

/// Begin casting P0's {2}-generic instant and return the total mana value of the
/// battlefield-modified cost the engine resolved (surfaced at `TargetSelection`
/// before payment). No reduction → 2; the {1} reduction → 1.
fn resolved_cost_mana_value(runner: &mut GameRunner, spell_id: ObjectId) -> u32 {
    let card_id = runner.state().objects[&spell_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the instant should begin (cost is checked at payment, not here)");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { pending_cast, .. } => pending_cast.cost.mana_value(),
        other => panic!("expected TargetSelection after casting the instant, got {other:?}"),
    }
}

fn scenario_with_geyser() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain); // active player = P0
    scenario
        .add_creature(P0, "Geyser Source", 2, 2)
        .with_static_definition(parse_static_line(GEYSER).expect("Geyser static should parse"));
    let spell_id = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Test Blast",
            true,
            "Test Blast deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::generic(2))
        .id();
    (scenario, spell_id)
}

/// Cast the real Hurkyl's Final Meditation self-cost static from hand and read
/// the locked pending-cast cost at the mana-payment boundary. This is the
/// production path that requires the static's self-spell active zones; a
/// battlefield-only generic reducer cannot exercise it.
fn hurkyls_pending_cost_mana_value(active_player: PlayerId) -> u32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell_id = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Hurkyl's Final Meditation",
            true,
            HURKYLS_FINAL_MEDITATION,
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Blue,
                ManaCostShard::Blue,
            ],
        })
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = active_player;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let card_id = runner.state().objects[&spell_id].card_id;
    // Manual payment mode surfaces `WaitingFor::ManaPayment` and pauses at the
    // locked-cost boundary WITHOUT auto-tapping; the pending cast retains the
    // battlefield-modified cost so we can read its mana value before payment.
    // Auto mode would instead try to pay immediately and fail here because this
    // scenario seeds no mana sources ("Cannot pay mana cost").
    runner
        .act(GameAction::CastSpell {
            object_id: spell_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("casting Hurkyl's Final Meditation should begin");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    runner
        .state()
        .pending_cast
        .as_ref()
        .expect("ManaPayment must retain the pending Hurkyl's cast")
        .cost
        .mana_value()
}

#[test]
fn geyser_static_parses_with_not_during_your_turn_condition() {
    // CR 604.1: the leading "During turns other than yours," clause must lower to
    // `Not(DuringYourTurn)` — not be silently dropped (which left condition: None).
    let def = parse_static_line(GEYSER).expect("Geyser static should parse");
    assert_eq!(
        def.condition,
        Some(StaticCondition::Not {
            condition: Box::new(StaticCondition::DuringYourTurn),
        }),
        "\"During turns other than yours,\" must gate the reducer, got {:?}",
        def.condition,
    );
}

#[test]
fn geyser_does_not_reduce_on_its_controllers_own_turn() {
    // On P0's OWN turn, Not(DuringYourTurn) is false → no reduction → full {2}.
    // Before the fix the dropped gate reduced it on every turn (mv would be 1).
    let (scenario, spell_id) = scenario_with_geyser();
    let mut runner = scenario.build();
    assert_eq!(
        resolved_cost_mana_value(&mut runner, spell_id),
        2,
        "on the controller's own turn the reducer is OFF; the {{2}} spell stays {{2}}",
    );
}

#[test]
fn geyser_reduces_during_turns_other_than_the_controllers() {
    // On P1's turn, Not(DuringYourTurn) is true → the {2} spell is reduced to {1}.
    let (scenario, spell_id) = scenario_with_geyser();
    let mut runner = scenario.build();
    // Move to P1's turn and hand P0 priority to cast its instant.
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    assert_eq!(
        resolved_cost_mana_value(&mut runner, spell_id),
        1,
        "during a turn that is not the controller's, the {{2}} spell is reduced to {{1}}",
    );
}

/// CR 601.2f: Hurkyl's Final Meditation is a real self-spell cost modifier,
/// not a battlefield reducer. Its `SelfRef` static must be active from hand
/// while the engine locks the pending cast cost.
#[test]
fn hurkyls_final_meditation_self_cost_tracks_controller_turn() {
    assert_eq!(
        hurkyls_pending_cost_mana_value(P0),
        7,
        "on its controller's turn, Hurkyl's keeps its printed {{4}}{{U}}{{U}}{{U}} cost",
    );
    assert_eq!(
        hurkyls_pending_cost_mana_value(P1),
        10,
        "on another player's turn, Hurkyl's self modifier adds {{3}} to the pending cast cost",
    );
}

// ===== Defense Grid =====

/// Defense Grid, Reach Through Mists ({U} instant, "Draw a card."), Island and
/// Sapphire Medallion as raw MTGJSON, so the printed text runs through the parser.
fn grid_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/defense_grid_atomic.json"),
        )
        .expect("the raw MTGJSON fixture parses")
    })
}

/// P0's main phase with one Defense Grid under each of `grid_controllers`.
fn grid_game(grid_controllers: &[PlayerId]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_permanents(&mut scenario, "Defense Grid", grid_controllers);
    scenario
}

fn add_permanents(scenario: &mut GameScenario, name: &str, controllers: &[PlayerId]) {
    for &player in controllers {
        scenario.add_real_card(player, name, Zone::Battlefield, grid_db());
    }
}

/// `player` gets `islands` untapped Islands, `N` Reach Through Mists in hand and
/// enough library for every draw of a test.
fn deal_mists<const N: usize>(
    scenario: &mut GameScenario,
    player: PlayerId,
    islands: usize,
) -> [ObjectId; N] {
    add_permanents(scenario, "Island", &vec![player; islands]);
    scenario.with_library_top(player, &["Island"; 8]);
    std::array::from_fn(|_| {
        scenario.add_real_card(player, "Reach Through Mists", Zone::Hand, grid_db())
    })
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn holds_priority(state: &GameState, player: PlayerId) -> bool {
    state.waiting_for == WaitingFor::Priority { player }
}

/// Play on by priority passes until `reached`.
fn pass_until(runner: &mut GameRunner, reached: impl Fn(&GameState) -> bool) {
    for _ in 0..64 {
        if reached(runner.state()) {
            return;
        }
        runner
            .pass_holding_team()
            .expect("the holding team passes priority");
    }
    panic!("never reached: {:?}", runner.state().waiting_for);
}

fn tapped_islands(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.controller == player
                && object.name == "Island"
                && object.tapped
        })
        .count()
}

/// Resolve `caster`'s Reach Through Mists off the stack and check that it drew.
fn resolve_mists(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) {
    let hand = |runner: &GameRunner| runner.state().players[caster.0 as usize].hand.len();
    let hand_before = hand(runner);
    pass_until(runner, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(
        hand(runner),
        hand_before + 1,
        "Reach Through Mists drew its card"
    );
}

/// `caster`, holding priority, casts `spell` with automatic payment and it
/// resolves. Returns how many Islands this cast tapped.
fn islands_paid(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) -> usize {
    assert!(
        holds_priority(runner.state(), caster),
        "{caster:?} casts with priority, found {:?}",
        runner.state().waiting_for
    );
    let tapped_before = tapped_islands(runner, caster);
    runner
        .act(cast_action(runner, spell))
        .expect("the caster can pay for Reach Through Mists");
    let paid = tapped_islands(runner, caster) - tapped_before;
    resolve_mists(runner, caster, spell);
    paid
}

fn is_offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

#[test]
fn defense_grid_spares_a_player_casting_on_their_own_turn() {
    for grid_controller in [P0, P1] {
        let mut scenario = grid_game(&[grid_controller]);
        let [mists] = deal_mists(&mut scenario, P0, 4);
        let mut runner = scenario.build();
        assert_eq!(
            islands_paid(&mut runner, P0, mists),
            1,
            "P0 casts on their own turn under {grid_controller:?}'s Defense Grid: {{U}}",
        );
    }
}

#[test]
fn defense_grid_taxes_a_player_casting_on_another_players_turn() {
    for grid_controller in [P0, P1] {
        let mut scenario = grid_game(&[grid_controller]);
        let [mists] = deal_mists(&mut scenario, P1, 4);
        let mut runner = scenario.build();
        pass_until(&mut runner, |state| holds_priority(state, P1));
        assert_eq!(
            islands_paid(&mut runner, P1, mists),
            4,
            "P1 casts on P0's turn under {grid_controller:?}'s Defense Grid: {{3}}{{U}}",
        );
    }
}

/// CR 102.1: the exempt player changes with the active player.
#[test]
fn defense_grid_follows_the_turn() {
    let mut scenario = grid_game(&[P0]);
    let [p0_first, p0_second] = deal_mists(&mut scenario, P0, 5);
    let [p1_first, p1_second] = deal_mists(&mut scenario, P1, 4);
    let mut runner = scenario.build();

    assert_eq!(islands_paid(&mut runner, P0, p0_first), 1, "P0, P0's turn");
    pass_until(&mut runner, |state| holds_priority(state, P1));
    assert_eq!(islands_paid(&mut runner, P1, p1_first), 4, "P1, P0's turn");

    pass_until(&mut runner, |state| {
        state.active_player == P1
            && state.phase == Phase::PreCombatMain
            && holds_priority(state, P1)
    });
    assert_eq!(islands_paid(&mut runner, P1, p1_second), 1, "P1, P1's turn");
    pass_until(&mut runner, |state| holds_priority(state, P0));
    assert_eq!(islands_paid(&mut runner, P0, p0_second), 4, "P0, P1's turn");
}

/// The offered casts follow the same cost as the payment.
#[test]
fn defense_grid_cost_decides_which_casts_are_offered() {
    let mut scenario = grid_game(&[P1]);
    let [own_turn] = deal_mists(&mut scenario, P0, 1);
    assert!(
        is_offered(&scenario.build(), own_turn),
        "one Island pays for a cast on the caster's own turn"
    );

    for (islands, offered) in [(1, false), (4, true)] {
        let mut scenario = grid_game(&[P1]);
        let [mists] = deal_mists(&mut scenario, P1, islands);
        let mut runner = scenario.build();
        pass_until(&mut runner, |state| holds_priority(state, P1));
        assert_eq!(
            is_offered(&runner, mists),
            offered,
            "P1 with {islands} Island(s) on P0's turn, where the cast costs {{3}}{{U}}",
        );
    }
}

/// CR 805.4a: the turn belongs to the whole active team, so the teammate of the
/// `active_player` seat is exempt too.
#[test]
fn defense_grid_spares_both_members_of_the_active_team() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 9071);
    scenario.at_phase(Phase::PreCombatMain);
    add_permanents(&mut scenario, "Defense Grid", &[P2]);
    let [p1_mists] = deal_mists(&mut scenario, P1, 4);
    let [p2_mists] = deal_mists(&mut scenario, P2, 4);
    let mut runner = scenario.build();

    assert_eq!(runner.state().active_player, P0);
    assert!(holds_priority(runner.state(), P0));
    // P0 holds the team's priority window, so P1 submits under their own seat.
    let action = cast_action(&runner, p1_mists);
    apply(runner.state_mut(), P1, action).expect("P1 casts in the team's priority window");
    let cast = runner.state().stack.last().expect("the spell is cast");
    assert_eq!((cast.id, cast.controller), (p1_mists, P1));
    assert_eq!(
        tapped_islands(&runner, P1),
        1,
        "P1 casts on their team's turn"
    );
    resolve_mists(&mut runner, P1, p1_mists);

    pass_until(&mut runner, |state| holds_priority(state, P2));
    assert_eq!(
        islands_paid(&mut runner, P2, p2_mists),
        4,
        "P2 casts on the other team's turn"
    );
}

/// CR 601.2f: cost reductions apply after the increase.
#[test]
fn defense_grid_increase_can_be_reduced() {
    let mut scenario = grid_game(&[P0]);
    add_permanents(&mut scenario, "Sapphire Medallion", &[P1]);
    let [mists] = deal_mists(&mut scenario, P1, 4);
    let mut runner = scenario.build();
    pass_until(&mut runner, |state| holds_priority(state, P1));
    assert_eq!(
        islands_paid(&mut runner, P1, mists),
        3,
        "{{U}} + {{3}} - {{1}}"
    );
}

#[test]
fn two_defense_grids_add_up_only_off_turn() {
    let mut scenario = grid_game(&[P0, P1]);
    let [p0_mists] = deal_mists(&mut scenario, P0, 7);
    let [p1_mists] = deal_mists(&mut scenario, P1, 7);
    let mut runner = scenario.build();
    assert_eq!(islands_paid(&mut runner, P0, p0_mists), 1, "P0's own turn");
    pass_until(&mut runner, |state| holds_priority(state, P1));
    assert_eq!(islands_paid(&mut runner, P1, p1_mists), 7, "P1, P0's turn");
}

/// SHAPE: the exception is the spell filter's caster scope, not a condition on
/// Defense Grid's controller; a tax without an exception keeps its filter.
#[test]
fn defense_grid_exception_parses_into_the_spell_filter() {
    let caster_on_own_turn =
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::ActivePlayer));
    let noncreature = TypeFilter::Non(Box::new(TypeFilter::Creature));
    for (text, expected) in [
        (
            DEFENSE_GRID,
            TargetFilter::Not {
                filter: Box::new(caster_on_own_turn),
            },
        ),
        (
            THALIA_TAX,
            TargetFilter::Typed(TypedFilter::new(noncreature)),
        ),
    ] {
        let def = parse_static_line(text).expect("the tax parses");
        let StaticMode::ModifyCost {
            mode: CostModifyMode::Raise,
            spell_filter,
            ..
        } = &def.mode
        else {
            panic!("expected a cost increase, got {:?}", def.mode);
        };
        assert_eq!(spell_filter.as_ref(), Some(&expected), "{text}");
        assert_eq!(def.condition, None, "{text}");
    }
}

/// SHAPE: a cost modifier whose exception cannot be read is declined, not
/// charged without the exception. No printed card has such a line; the nearest
/// is Defense Grid.
#[test]
fn cost_modifier_with_an_unread_exception_is_declined() {
    assert!(
        parse_static_line("Each spell costs {3} more to cast.").is_some(),
        "the same tax without an exception parses"
    );
    assert_eq!(
        parse_static_line("Each spell costs {3} more to cast except during combat."),
        None
    );
}
