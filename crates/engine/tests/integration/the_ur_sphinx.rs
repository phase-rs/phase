//! The Ur-Sphinx (FRC) production-path coverage: real-card characteristics,
//! Eminence cost reduction, batched attack trigger and mill, per-player
//! milled-batch free cast, and the existing resolution-cast rule matrix.
//!
//! Oracle text (verbatim):
//! "Eminence — As long as The Ur-Sphinx is in the command zone or on the
//! battlefield, other Sphinx spells you cast cost {1} less to cast.
//! Flying
//! Whenever one or more Sphinxes you control attack, each player mills that
//! many cards. For each player, you may cast a card that player milled this
//! way without paying its mana cost."

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{
    extract_target_filter_from_effect, graveyard_destination_rider, CardPlayMode,
    CastFromZoneDriver, CastingPermission, CastingRestriction, ControllerRef, Effect, EffectKind,
    FilterProp, PlayerFilter, QuantityExpr, SpellStackToGraveyardReplacement, StaticCondition,
    SubAbilityLink, TargetChoiceTiming, TargetFilter, TargetRef, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastOfferKind, GameState, PayCostKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::{ResolutionStateWire, RESOLUTION_STATE_WIRE_VERSION};
use engine::types::statics::{CostModifyMode, StaticMode};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const SPHINX_OF_FORESIGHT_ORACLE: &str = "You may reveal this card from your opening hand. If you do, scry 3 at the beginning of your first upkeep.\nFlying\nAt the beginning of your upkeep, scry 1.";

fn shared_db() -> &'static CardDatabase {
    shared_card_db().expect("integration fixture must include the referenced real cards")
}

fn helper_sphinx(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Helper Sphinx", 4, 4)
        .with_subtypes(vec!["Sphinx"])
        .id()
}

fn sphinx_of_foresight(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Sphinx of Foresight", 4, 4)
        .with_subtypes(vec!["Sphinx"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .from_oracle_text_with_keywords(&["Flying"], SPHINX_OF_FORESIGHT_ORACLE)
        .id()
}

fn add_library_cards(
    scenario: &mut GameScenario,
    player: PlayerId,
    names_top_first: &[&str],
    db: &CardDatabase,
) -> Vec<ObjectId> {
    names_top_first
        .iter()
        .map(|name| scenario.add_real_card(player, name, Zone::Library, db))
        .collect()
}

fn add_lands(
    scenario: &mut GameScenario,
    player: PlayerId,
    color: ManaColor,
    count: usize,
) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(player, color))
        .collect()
}

fn two_player_attack_board(
    db: &CardDatabase,
    p0_library: &[&str],
    p1_library: &[&str],
) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    add_library_cards(&mut scenario, P0, p0_library, db);
    add_library_cards(&mut scenario, P1, p1_library, db);
    (scenario, ur, helper)
}

fn cast_and_count_tapped(runner: &mut GameRunner, spell: ObjectId, lands: &[ObjectId]) -> usize {
    let outcome = runner.cast(spell).resolve();
    lands
        .iter()
        .filter(|&&land| outcome.is_tapped(land))
        .count()
}

fn same_cards(actual: &[ObjectId], expected: &[ObjectId], context: &str) {
    let mut actual = actual.to_vec();
    let mut expected = expected.to_vec();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{context}");
}

fn declare_attacks(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let result = runner
        .declare_attackers(attacks)
        .expect("attack declaration must be legal");
    let mut events = result.events;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        let share = runner
            .declare_attackers(&[])
            .expect("empty teammate attack share must be legal");
        events.extend(share.events);
    }
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        drain_order_triggers_with_identity(runner.state_mut());
    }
    events
}

fn pass_until(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    mut done: impl FnMut(&GameState) -> bool,
) {
    for _ in 0..240 {
        if done(runner.state()) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state while draining priority: {other:?}"),
        }
    }
    panic!(
        "condition not reached within pass budget; waiting_for={:?}",
        runner.state().waiting_for
    );
}

fn pass_to_empty_priority(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    pass_until(runner, events, |state| {
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty()
    });
}

fn pass_until_offer(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..240 {
        if matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }) {
            return;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            panic!("trigger finished without opening a CastOffer");
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state before CastOffer: {other:?}"),
        }
    }
    panic!(
        "CastOffer not reached; waiting_for={:?}",
        runner.state().waiting_for
    );
}

fn drain_to_empty_priority(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..300 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            WaitingFor::ScryChoice { cards, .. } => {
                let result = runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep scry cards on top");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state while draining to priority: {other:?}"),
        }
    }
    panic!(
        "empty-stack priority not reached; waiting_for={:?} stack={}",
        runner.state().waiting_for,
        runner.state().stack.len()
    );
}

fn resolve_top_collecting_events(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    let before = runner.state().stack.len();
    for _ in 0..64 {
        if runner.state().stack.len() < before {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state while resolving top: {other:?}"),
        }
    }
    panic!("top of stack did not resolve");
}

fn expect_cast_offer(runner: &GameRunner, expected_player: PlayerId) -> Vec<ObjectId> {
    match runner.state().waiting_for.clone() {
        WaitingFor::CastOffer {
            player,
            kind:
                CastOfferKind::FreeCastWindow {
                    candidates,
                    remaining_casts,
                    ..
                },
        } => {
            assert_eq!(
                player, expected_player,
                "CastOffer actor must be the printed controller"
            );
            assert!(
                remaining_casts.is_some_and(|remaining| remaining > 0),
                "the resolution window must still offer a positive per-pool cast bound, got {remaining_casts:?}"
            );
            candidates
        }
        other => panic!("expected CastOffer for {expected_player:?}, got {other:?}"),
    }
}

fn answer_offer(runner: &mut GameRunner, selection: Option<ObjectId>) -> Vec<GameEvent> {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "expected CastOffer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::FreeCastWindowChoice { selection })
        .expect("answer the FreeCastWindow offer")
        .events
}

fn milled_players(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Milled { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn milled_cards(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Milled { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

fn assert_spell_on_stack_with_spent(runner: &GameRunner, card: ObjectId, expected_spent: u32) {
    assert_eq!(
        runner.state().objects[&card].zone,
        Zone::Stack,
        "card {card:?} must be on the stack"
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == card)
        .unwrap_or_else(|| {
            panic!(
                "no stack entry for {card:?}; stack={:?}",
                runner
                    .state()
                    .stack
                    .iter()
                    .map(|entry| (entry.source_id, entry.kind.clone()))
                    .collect::<Vec<_>>()
            )
        });
    match &entry.kind {
        StackEntryKind::Spell {
            actual_mana_spent, ..
        } => assert_eq!(
            *actual_mana_spent, expected_spent,
            "unexpected mana spent for {card:?}"
        ),
        other => panic!("expected Spell stack entry for {card:?}, got {other:?}"),
    }
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map_or(0, |p| p.hand.len())
}

fn chain_contains_unimplemented(def: &engine::types::ability::AbilityDefinition) -> bool {
    matches!(def.effect.as_ref(), Effect::Unimplemented { .. })
        || def
            .sub_ability
            .as_deref()
            .is_some_and(chain_contains_unimplemented)
        || def
            .else_ability
            .as_deref()
            .is_some_and(chain_contains_unimplemented)
}

fn save_via_resolution_wire(runner: &mut GameRunner) -> serde_json::Value {
    runner.state_mut().capture_rng_word_pos();
    serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
        .expect("paused game serializes")
}

fn restore_from_resolution_wire(runner: &mut GameRunner, wire: serde_json::Value) {
    let restored: ResolutionStateWire = serde_json::from_value(wire).expect("paused game restores");
    *runner.state_mut() = restored.into_game_state();
    runner.state_mut().rehydrate_rng();
}

fn count_original_controller_cast_from_zone(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let here = map.get("type").and_then(|v| v.as_str()) == Some("CastFromZone")
                && map.get("caster") == Some(&serde_json::json!({"type": "OriginalController"}));
            usize::from(here)
                + map
                    .values()
                    .map(count_original_controller_cast_from_zone)
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => items
            .iter()
            .map(count_original_controller_cast_from_zone)
            .sum(),
        _ => 0,
    }
}

/// CR 207.2c + CR 113.6b: The Ur-Sphinx's exported real-card face carries the
/// printed name, cost, types, base 10/10, Flying, Eminence static and batched
/// attack trigger, with no `Effect::Unimplemented` in the execute chain.
#[test]
fn ur_sphinx_real_card_characteristics() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let runner = scenario.build();
    let obj = &runner.state().objects[&ur];
    assert_eq!(obj.name, "The Ur-Sphinx");
    assert_eq!(obj.mana_cost, parse_mtgjson_mana_cost("{6}{W}{U}{B}"));
    assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
    assert!(obj.card_types.core_types.contains(&CoreType::Creature));
    assert!(obj.card_types.subtypes.iter().any(|s| s == "Sphinx"));
    assert!(obj.card_types.subtypes.iter().any(|s| s == "Avatar"));
    assert_eq!(obj.copiable_base_power(Reader::Outside), Some(10));
    assert_eq!(obj.copiable_base_toughness(Reader::Outside), Some(10));
    assert!(obj.has_keyword(&Keyword::Flying));
    let eminence = obj
        .static_definitions
        .iter_all()
        .find(|definition| {
            matches!(
                &definition.mode,
                StaticMode::ModifyCost {
                    mode: CostModifyMode::Reduce,
                    ..
                }
            ) && definition.active_zones.contains(&Zone::Command)
                && definition.active_zones.contains(&Zone::Battlefield)
        })
        .unwrap_or_else(|| {
            panic!(
                "The Ur-Sphinx must carry the Eminence ModifyCost static: {:?}",
                obj.static_definitions
            )
        });
    assert!(matches!(
        &eminence.mode,
        StaticMode::ModifyCost {
            amount,
            mode: CostModifyMode::Reduce,
            ..
        } if *amount == parse_mtgjson_mana_cost("{1}")
    ));
    assert!(matches!(
        &eminence.condition,
        Some(StaticCondition::Or { conditions })
            if conditions.contains(&StaticCondition::SourceInZone { zone: Zone::Command })
                && conditions.contains(&StaticCondition::SourceInZone {
                    zone: Zone::Battlefield
                })
    ));
    let attack_trigger = obj
        .trigger_definitions
        .iter_all()
        .find(|entry| {
            entry.definition.mode == engine::types::triggers::TriggerMode::YouAttack
                && entry.definition.batched
        })
        .unwrap_or_else(|| {
            panic!(
                "The Ur-Sphinx must carry the batched YouAttack trigger: {:?}",
                obj.trigger_definitions
            )
        });
    let execute = attack_trigger
        .definition
        .execute
        .as_deref()
        .expect("trigger execute chain");
    assert!(
        !chain_contains_unimplemented(execute),
        "The Ur-Sphinx execute chain must contain no Effect::Unimplemented: {execute:?}"
    );
}

/// CR 113.6b + CR 601.2f + CR 118.7a + CR 702.73a: Eminence reduces other
/// Sphinx spells by {1} from the command zone or battlefield, not non-Sphinx
/// spells, not its own cast, and treats a changeling as a Sphinx.
#[test]
fn eminence_active_command_zone_and_battlefield() {
    let db = shared_db();

    // Command zone: Sphinx of Foresight {2}{U}{U} -> {1}{U}{U}: 3 of 4 Islands.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    scenario.with_commander(ur);
    let spell = sphinx_of_foresight(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_eq!(cast_and_count_tapped(&mut runner, spell, &islands), 3);

    // Battlefield: same reduction.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let spell = sphinx_of_foresight(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_eq!(cast_and_count_tapped(&mut runner, spell, &islands), 3);

    // Non-Sphinx: Grizzly Bears {1}{G} still taps both lands.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forests = add_lands(&mut scenario, P0, ManaColor::Green, 2);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    scenario.with_commander(ur);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    assert_eq!(cast_and_count_tapped(&mut runner, bears, &forests), 2);

    // Changeling: Universal Automaton {1} is a Sphinx spell (CR 702.73a) and is
    // reduced to {0}; all_creature_types must name Sphinx for changeling matching.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let islands = add_lands(&mut scenario, P0, ManaColor::Blue, 1);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    scenario.with_commander(ur);
    let automaton = scenario.add_real_card(P0, "Universal Automaton", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        vec!["Bear".into(), "Shapeshifter".into(), "Sphinx".into()];
    assert_eq!(cast_and_count_tapped(&mut runner, automaton, &islands), 0);

    // Self-cast: The Ur-Sphinx in the command zone is excluded by Another and
    // pays full {6}{W}{U}{B}: all 9 lands tap.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut lands = add_lands(&mut scenario, P0, ManaColor::White, 3);
    lands.extend(add_lands(&mut scenario, P0, ManaColor::Blue, 3));
    lands.extend(add_lands(&mut scenario, P0, ManaColor::Black, 3));
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    scenario.with_commander(ur);
    let mut runner = scenario.build();
    runner.state_mut().format_config.command_zone = true;
    assert_eq!(cast_and_count_tapped(&mut runner, ur, &lands), 9);
}

/// CR 113.6b + CR 601.2f: Eminence is inactive in hand, library, graveyard, and
/// exile; command zone and battlefield are the paired active controls.
#[test]
fn eminence_inactive_outside_command_zone_and_battlefield() {
    let db = shared_db();
    for zone in [Zone::Hand, Zone::Library, Zone::Graveyard, Zone::Exile] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
        scenario.add_real_card(P0, "The Ur-Sphinx", zone, db);
        let spell = sphinx_of_foresight(&mut scenario, P0);
        let mut runner = scenario.build();
        assert_eq!(
            cast_and_count_tapped(&mut runner, spell, &islands),
            4,
            "Eminence must not function in {zone:?}"
        );
    }

    for command in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
        let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
        if command {
            scenario.with_commander(ur);
        }
        let spell = sphinx_of_foresight(&mut scenario, P0);
        let mut runner = scenario.build();
        assert_eq!(
            cast_and_count_tapped(&mut runner, spell, &islands),
            3,
            "active control ({command}): command-zone/battlefield reduces to 3"
        );
    }
}

/// CR 109.5 + CR 601.2f: Eminence is controller-relative; each player's own
/// Ur-Sphinx only reduces that player's Sphinx spells.
#[test]
fn eminence_is_controller_relative() {
    let db = shared_db();

    // P0 controls Ur-Sphinx; P1 casts a Sphinx: no reduction.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let p1_islands = add_lands(&mut scenario, P1, ManaColor::Blue, 4);
    let p1_spell = sphinx_of_foresight(&mut scenario, P1);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    assert_eq!(
        cast_and_count_tapped(&mut runner, p1_spell, &p1_islands),
        4,
        "P0's Ur-Sphinx must not reduce P1's Sphinx spell"
    );

    // P1 controls Ur-Sphinx; P0 casts a Sphinx: no reduction.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "The Ur-Sphinx", Zone::Battlefield, db);
    let p0_islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    let p0_spell = sphinx_of_foresight(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_eq!(
        cast_and_count_tapped(&mut runner, p0_spell, &p0_islands),
        4,
        "P1's Ur-Sphinx must not reduce P0's Sphinx spell"
    );

    // Reach guard: P0 controls Ur-Sphinx and casts a Sphinx: 3 lands.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let p0_islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    let p0_spell = sphinx_of_foresight(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_eq!(cast_and_count_tapped(&mut runner, p0_spell, &p0_islands), 3);
}

/// CR 601.2f + CR 118.7a: two Eminence sources stack on generic mana, colored
/// costs floor at {0}, and cost increases combine with the reductions.
#[test]
fn eminence_stacks_floors_and_orders_cost_increases() {
    let db = shared_db();

    let tapped_with_sources = |sources: usize,
                               sphere: bool,
                               land_colors: &[ManaColor],
                               add_spell: &dyn Fn(&mut GameScenario, &CardDatabase) -> ObjectId|
     -> usize {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let lands: Vec<_> = land_colors
            .iter()
            .map(|&color| scenario.add_basic_land(P0, color))
            .collect();
        if sources >= 1 {
            let commander = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
            scenario.with_commander(commander);
        }
        if sources >= 2 {
            scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
        }
        if sphere {
            scenario.add_real_card(P0, "Sphere of Resistance", Zone::Battlefield, db);
        }
        let spell = add_spell(&mut scenario, db);
        let mut runner = scenario.build();
        cast_and_count_tapped(&mut runner, spell, &lands)
    };

    let add_jelenn = |scenario: &mut GameScenario, db: &CardDatabase| {
        scenario.add_real_card(P0, "Jelenn Sphinx", Zone::Hand, db)
    };
    let add_sphinx_of_foresight =
        |scenario: &mut GameScenario, _db: &CardDatabase| sphinx_of_foresight(scenario, P0);
    let add_new_prahv = |scenario: &mut GameScenario, db: &CardDatabase| {
        scenario.add_real_card(P0, "Sphinx of New Prahv", Zone::Hand, db)
    };
    let add_raffine = |scenario: &mut GameScenario, db: &CardDatabase| {
        scenario.add_real_card(P0, "Raffine, Scheming Seer", Zone::Hand, db)
    };

    let jelenn_lands = [
        ManaColor::White,
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
    ];
    assert_eq!(
        tapped_with_sources(2, false, &jelenn_lands, &add_jelenn),
        3,
        "Jelenn Sphinx {{3}}{{W}}{{U}} with two reducers -> {{1}}{{W}}{{U}}"
    );
    assert_eq!(
        tapped_with_sources(1, false, &jelenn_lands, &add_jelenn),
        4,
        "one reducer intermediate -> {{2}}{{W}}{{U}}"
    );
    assert_eq!(
        tapped_with_sources(0, false, &jelenn_lands, &add_jelenn),
        5,
        "zero reducers base cost -> 5 lands"
    );

    let four_islands = [ManaColor::Blue; 4];
    assert_eq!(
        tapped_with_sources(2, false, &four_islands, &add_sphinx_of_foresight),
        2,
        "Sphinx of Foresight {{2}}{{U}}{{U}} with two reducers -> {{U}}{{U}}"
    );
    assert_eq!(
        tapped_with_sources(1, false, &four_islands, &add_sphinx_of_foresight),
        3
    );
    assert_eq!(
        tapped_with_sources(0, false, &four_islands, &add_sphinx_of_foresight),
        4
    );

    let new_prahv_lands = [
        ManaColor::White,
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
    ];
    assert_eq!(
        tapped_with_sources(2, false, &new_prahv_lands, &add_new_prahv),
        4,
        "Sphinx of New Prahv {{W}}{{W}}{{U}}{{U}} has no generic to reduce"
    );
    assert_eq!(
        tapped_with_sources(2, true, &new_prahv_lands, &add_new_prahv),
        4,
        "Sphere {{1}} plus two reductions floors at {{W}}{{W}}{{U}}{{U}}"
    );

    let raffine_lands = [
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Blue,
    ];
    assert_eq!(
        tapped_with_sources(1, true, &raffine_lands, &add_raffine),
        3,
        "Raffine {{W}}{{U}}{{B}} under Sphere + one Eminence -> {{W}}{{U}}{{B}}"
    );
    assert_eq!(
        tapped_with_sources(0, true, &raffine_lands, &add_raffine),
        4,
        "Sphere alone -> {{1}}{{W}}{{U}}{{B}} costs 4 lands"
    );
    assert_eq!(
        tapped_with_sources(0, false, &raffine_lands, &add_raffine),
        3,
        "zero reducers base Raffine -> {{W}}{{U}}{{B}}"
    );
}

/// CR 603.2c + CR 508.1m + CR 109.5: the batched attack trigger fires once,
/// counts only P0-controlled Sphinxes among the declared attackers, includes
/// the source when it attacks, and does not require the source to attack.
#[test]
fn attack_trigger_batch_count_and_filter_scope() {
    let db = shared_db();
    let library = ["Island", "Island", "Island", "Island"];

    // Ur-Sphinx alone attacks: each player mills 1.
    let (scenario, ur, _helper) = two_player_attack_board(db, &library, &library);
    let mut runner = scenario.build();
    let mut events = declare_attacks(&mut runner, &[(ur, AttackTarget::Player(P1))]);
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P1]);
    assert_eq!(milled_cards(&events).len(), 2);

    // Ur-Sphinx + helper Sphinx + Bear attack: one trigger, each player mills 2.
    let (mut scenario, ur, helper) = two_player_attack_board(db, &library, &library);
    let bear = scenario.add_creature(P0, "Attacking Bear", 2, 2).id();
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
            (bear, AttackTarget::Player(P1)),
        ],
    );
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1]);

    // Two other Sphinxes attack while Ur-Sphinx stays back: one trigger entry,
    // each player mills 2.
    let (mut scenario, ur, _helper) = two_player_attack_board(db, &library, &library);
    let other = helper_sphinx(&mut scenario, P0);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (_helper, AttackTarget::Player(P1)),
            (other, AttackTarget::Player(P1)),
        ],
    );
    let trigger_entries = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == ur && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count();
    assert_eq!(
        trigger_entries, 1,
        "non-attacking Ur-Sphinx still triggers once"
    );
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1]);

    // Non-Sphinx attackers only: no trigger and no mill.
    let (mut scenario, ur, _helper) = two_player_attack_board(db, &library, &library);
    let bear = scenario.add_creature(P0, "Only Bear", 2, 2).id();
    let mut runner = scenario.build();
    let events = declare_attacks(&mut runner, &[(bear, AttackTarget::Player(P1))]);
    assert!(milled_cards(&events).is_empty());
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| !(entry.source_id == ur
            && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))));
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer { .. }
    ));
}

/// CR 508.1 + CR 109.5: an opponent's Sphinx attacking on their own turn does
/// not trigger P0's Ur-Sphinx, while P0's own Ur-Sphinx attack does.
#[test]
fn opponent_sphinx_attack_does_not_trigger() {
    let db = shared_db();

    // Negative: P1's Sphinx attacks on P1's turn; P0 controls Ur-Sphinx.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let p1_sphinx = helper_sphinx(&mut scenario, P1);
    let p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Island", "Island"], db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let events = declare_attacks(&mut runner, &[(p1_sphinx, AttackTarget::Player(P0))]);
    assert!(milled_cards(&events).is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer { .. }
    ));
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Library);
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Library);

    // Positive control: P0's Ur-Sphinx attacks on P0's turn -> mills 1 each.
    let (scenario, ur, _helper) = two_player_attack_board(
        db,
        &["Island", "Island", "Island"],
        &["Island", "Island", "Island"],
    );
    let mut runner = scenario.build();
    let mut events = declare_attacks(&mut runner, &[(ur, AttackTarget::Player(P1))]);
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P1]);
}

/// CR 805.10a + CR 508.1 + CR 109.5: in Two-Headed Giant a teammate's
/// co-attacking Sphinx is excluded; only P0's Sphinx is counted.
#[test]
fn two_headed_giant_co_attacker_counts_only_p0_sphinx() {
    let db = shared_db();
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let teammate_sphinx = helper_sphinx(&mut scenario, P1);
    let mut libraries = Vec::new();
    for player in [P0, P1, P2, P3] {
        libraries.push(add_library_cards(
            &mut scenario,
            player,
            &["Island", "Island"],
            db,
        ));
    }
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P2)),
            (teammate_sphinx, AttackTarget::Player(P2)),
        ],
    );
    let trigger_entries = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == ur && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count();
    assert_eq!(trigger_entries, 1);
    pass_to_empty_priority(&mut runner, &mut events);
    let milled = milled_players(&events);
    assert_eq!(
        milled.len(),
        4,
        "one mill event per player, not two: {milled:?}"
    );
    for (player, library) in [P0, P1, P2, P3].into_iter().zip(libraries.iter()) {
        assert_eq!(
            milled.iter().filter(|&&p| p == player).count(),
            1,
            "player {player:?} must mill 1 (teammate Sphinx excluded)"
        );
        assert_eq!(runner.state().objects[&library[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&library[1]].zone, Zone::Library);
    }
}

/// CR 508.4: a Sphinx put onto the battlefield attacking did not attack and
/// does not trigger Ur-Sphinx; a normal declaration with the same Sphinxes does.
#[test]
fn entering_attacking_does_not_trigger() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let ilharg = scenario.add_real_card(P0, "Ilharg, the Raze-Boar", Zone::Battlefield, db);
    let hand_sphinx = scenario
        .add_creature_to_hand(P0, "Hand Sphinx", 2, 2)
        .with_subtypes(vec!["Sphinx"])
        .id();
    let p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Island", "Island"], db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(&[(ilharg, AttackTarget::Player(P1))])
        .expect("Ilharg attacks")
        .events;
    for _ in 0..80 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            break;
        }
        assert!(
            runner
                .state()
                .stack
                .iter()
                .all(|entry| !(entry.source_id == ur
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))),
            "Ur-Sphinx must not trigger for a Sphinx entering attacking"
        );
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while resolving Ilharg");
                events.extend(result.events);
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                let result = runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Ilharg's may ability");
                events.extend(result.events);
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&hand_sphinx));
                let result = runner
                    .act(GameAction::SelectCards {
                        cards: vec![hand_sphinx],
                    })
                    .expect("put the Sphinx from hand");
                events.extend(result.events);
            }
            WaitingFor::DigChoice { .. } => {
                let result = runner
                    .act(GameAction::SelectCards {
                        cards: vec![hand_sphinx],
                    })
                    .expect("put the Sphinx from hand");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt while resolving Ilharg: {other:?}"),
        }
    }
    assert!(
        milled_cards(&events).is_empty(),
        "no mill from entering attacking"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer { .. }
    ));
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Library);
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Library);
    let sphinx = &runner.state().objects[&hand_sphinx];
    assert_eq!(sphinx.zone, Zone::Battlefield, "Sphinx must have entered");
    assert!(sphinx.tapped, "entered tapped and attacking");
    assert!(runner.state().combat.as_ref().is_some_and(|combat| combat
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == hand_sphinx)));

    // Positive control: a normal declaration with Ur-Sphinx + helper Sphinx mills 2 each.
    let library = ["Island", "Island", "Island"];
    let (scenario, ur, helper) = two_player_attack_board(db, &library, &library);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1]);
}

/// CR 608.2h + CR 603.2c: the batched subject count is captured at declaration;
/// removing both Sphinx attackers before the trigger resolves still mills 2.
#[test]
fn attacker_removal_preserves_batched_count() {
    let db = shared_db();
    let library = ["Island", "Island", "Island"];
    let (mut scenario, ur, helper) = two_player_attack_board(db, &library, &library);
    let _swamps = add_lands(&mut scenario, P0, ManaColor::Black, 8);
    let murder_a = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let murder_b = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1, "Ur-Sphinx trigger on stack");

    runner.cast(murder_a).target_object(helper).commit();
    runner.cast(murder_b).target_object(ur).commit();
    resolve_top_collecting_events(&mut runner, &mut events);
    resolve_top_collecting_events(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&helper].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&ur].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the Ur-Sphinx trigger remains after both Murders resolve"
    );

    events.clear();
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(
        milled_players(&events),
        [P0, P0, P1, P1],
        "removed attackers still counted two in the captured batched count"
    );
}

/// CR 101.4 + CR 608.2f + CR 701.17a: each player mills in APNAP order; exact
/// milled card identities are observable through GameEvent::Milled.
#[test]
fn each_player_mills_in_apnap_order() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(&mut scenario, P0, &["Island", "Forest", "Plains"], db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Plains", "Swamp", "Mountain"], db);
    let p2_library = add_library_cards(&mut scenario, P2, &["Mountain", "Island", "Forest"], db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_to_empty_priority(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1, P2, P2]);
    let expected_cards = [
        p0_library[0],
        p0_library[1],
        p1_library[0],
        p1_library[1],
        p2_library[0],
        p2_library[1],
    ];
    assert_eq!(milled_cards(&events), expected_cards);
    for (player, library) in [P0, P1, P2]
        .into_iter()
        .zip([p0_library, p1_library, p2_library])
    {
        assert_eq!(runner.state().graveyard_of(player).len(), 2);
        assert_eq!(runner.state().library_of(player).len(), 1);
        assert_eq!(runner.state().objects[&library[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&library[1]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&library[2]].zone, Zone::Library);
    }
}

/// CR 701.17b: a short or empty library mills as many cards as possible without
/// causing a loss; pools with no castable card contribute nothing to the
/// combined offer.
#[test]
fn short_and_empty_libraries_mill_as_many_as_possible() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(&mut scenario, P0, &["Island"], db);
    let p2_library = add_library_cards(&mut scenario, P2, &["Opt", "Island"], db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P2, P2]);
    assert_eq!(runner.state().graveyard_of(P0).len(), 1);
    assert_eq!(runner.state().graveyard_of(P1).len(), 0);
    assert_eq!(runner.state().graveyard_of(P2).len(), 2);
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_library[1]].zone, Zone::Graveyard);
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { .. }
    ));
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[p2_library[0]],
        "P0/P1 seats skip synchronously; P2's milled Opt is the first/only offer",
    );
    let events = answer_offer(&mut runner, None);
    let mut all_events = events;
    drain_to_empty_priority(&mut runner, &mut all_events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

/// CR 701.17c + CR 614.1a: Rest in Peace redirects milling to public exile,
/// yet those cards remain "milled this way" and P0's milled spell is castable.
#[test]
fn milled_cards_redirected_to_exile_remain_castable() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let _plains = add_lands(&mut scenario, P0, ManaColor::White, 2);
    let rest_in_peace = scenario.add_real_card(P0, "Rest in Peace", Zone::Hand, db);
    let old_graveyard_card = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Divination", "Island", "Forest", "Plains"],
        db,
    );
    let p1_library = add_library_cards(&mut scenario, P1, &["Mountain", "Swamp"], db);
    let mut runner = scenario.build();
    runner.cast(rest_in_peace).resolve();
    let mut setup_events = Vec::new();
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        || !runner.state().stack.is_empty()
    {
        drain_to_empty_priority(&mut runner, &mut setup_events);
    }
    assert_eq!(
        runner.state().objects[&rest_in_peace].zone,
        Zone::Battlefield
    );
    assert_eq!(
        runner.state().objects[&old_graveyard_card].zone,
        Zone::Exile
    );
    assert!(runner.state().graveyard_of(P0).is_empty());
    assert!(runner.state().graveyard_of(P1).is_empty());

    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1]);
    for card in [p0_library[0], p0_library[1], p1_library[0], p1_library[1]] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "milled card must be redirected to public exile"
        );
    }
    assert!(runner.state().graveyard_of(P0).is_empty());
    assert!(runner.state().graveyard_of(P1).is_empty());
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[p0_library[0]],
        "only P0's milled Divination is offered; preexisting exiled Concentrate is not",
    );
    assert!(!candidates.contains(&old_graveyard_card));

    let hand_before = hand_len(&runner, P0);
    let mut cast_events = answer_offer(&mut runner, Some(p0_library[0]));
    events.append(&mut cast_events);
    assert_spell_on_stack_with_spent(&runner, p0_library[0], 0);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(
        hand_len(&runner, P0) - hand_before,
        2,
        "Divination draws two"
    );
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Exile);
    assert_eq!(
        runner.state().objects[&old_graveyard_card].zone,
        Zone::Exile
    );
}

/// CR 108.3 + CR 400.3 + CR 608.2g: the combined offer contains only each
/// player's milled castable batch (no lands or preexisting graveyard spells),
/// and after one owner casts, that owner's remaining cards leave the offer
/// while every other pool stays available.
#[test]
fn per_player_offers_only_each_players_milled_batch() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper_a = helper_sphinx(&mut scenario, P0);
    let helper_b = helper_sphinx(&mut scenario, P0);
    let p0_preexisting = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Concentrate", "Forest", "Opt", "Island", "Island", "Island"],
        db,
    );
    let p1_library = add_library_cards(&mut scenario, P1, &["Opt", "Mind Spring", "Island"], db);
    let p2_library = add_library_cards(
        &mut scenario,
        P2,
        &["Concentrate", "Island", "Divination"],
        db,
    );
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper_a, AttackTarget::Player(P1)),
            (helper_b, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(
        milled_players(&events),
        [P0, P0, P0, P1, P1, P1, P2, P2, P2]
    );
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[
            p0_library[0],
            p0_library[2],
            p1_library[0],
            p1_library[1],
            p2_library[0],
            p2_library[2],
        ],
        "the combined offer contains every owner's milled castable batch",
    );
    assert!(!candidates.contains(&p0_preexisting));
    assert!(
        !candidates.contains(&p0_library[1]),
        "milled land Forest excluded"
    );

    let mut events = answer_offer(&mut runner, Some(p0_library[0]));
    let next_candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &next_candidates,
        &[p1_library[0], p1_library[1], p2_library[0], p2_library[2]],
        "after P0 casts once, P0's remaining Opt is gone while P1/P2 stay offered",
    );
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p0_library[2]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p0_library[1]].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&p0_preexisting].zone,
        Zone::Graveyard
    );

    let mut decline_events = answer_offer(&mut runner, None);
    events.append(&mut decline_events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "declining the remaining combined offer finishes the instruction"
    );
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p0_library[2]].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&p0_preexisting].zone,
        Zone::Graveyard
    );
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_library[1]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_library[2]].zone, Zone::Graveyard);
}

/// CR 608.2c: a player with two milled castable spells may cast only one;
/// the leftover stays in the graveyard while the other owner's pool remains
/// in the next combined offer.
#[test]
fn at_most_one_card_per_player() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Opt", "Concentrate", "Island", "Island", "Island"],
        db,
    );
    let p1_library = add_library_cards(&mut scenario, P1, &["Divination", "Island"], db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[p0_library[0], p0_library[1], p1_library[0]],
        "the combined offer contains P0's two spells and P1's milled Divination",
    );
    let hand_before = hand_len(&runner, P0);
    let mut cast_events = answer_offer(&mut runner, Some(p0_library[1]));
    events.append(&mut cast_events);
    let p1_candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &p1_candidates,
        &[p1_library[0]],
        "after P0's one cast the next offer is P1's seat, not a second P0 offer",
    );
    assert_eq!(runner.state().objects[&p0_library[1]].zone, Zone::Stack);
    assert_eq!(
        runner.state().objects[&p0_library[0]].zone,
        Zone::Graveyard,
        "P0's second milled spell stays in the graveyard"
    );
    let mut decline_events = answer_offer(&mut runner, None);
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(
        hand_len(&runner, P0) - hand_before,
        3,
        "Concentrate draws three"
    );
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p0_library[1]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Graveyard);
}

/// CR 601.2b + CR 601.2h + CR 608.2c + CR 701.17c: the combined offer names
/// the cards each player milled this way. Casting a milled Gorex, the Tombshell
/// in P0's pool and exiling a creature card for its optional additional cost
/// publishes a new "exiled this way" set; P1's pool must still be offered
/// exactly its castable milled card, Concentrate.
#[test]
fn milled_gorex_additional_cost_keeps_next_players_offer() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Gorex, the Tombshell", "Grizzly Bears"],
        db,
    );
    let p1_library = add_library_cards(&mut scenario, P1, &["Concentrate", "Island"], db);
    let gorex = p0_library[0];
    let bears = p0_library[1];
    let concentrate = p1_library[0];
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1]);
    assert_eq!(
        milled_cards(&events),
        vec![gorex, bears, concentrate, p1_library[1]]
    );
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[gorex, bears, concentrate],
        "the combined offer contains Gorex, Grizzly Bears, and P1's Concentrate",
    );

    let mut cast_events = answer_offer(&mut runner, Some(gorex));
    events.append(&mut cast_events);
    let mut saw_optional_cost = false;
    let mut exiled_for_cost = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } | WaitingFor::Priority { .. } => break,
            WaitingFor::OptionalCostChoice { player, cost, .. } => {
                assert_eq!(player, P0);
                assert!(
                    matches!(
                        cost,
                        engine::types::ability::AdditionalCost::Optional { .. }
                    ),
                    "Gorex's optional additional cost must prompt: {cost:?}"
                );
                saw_optional_cost = true;
                let result = runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("accept Gorex's optional exile cost");
                events.extend(result.events);
            }
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::ExileFromZone { .. },
                choices,
                ..
            } => {
                assert_eq!(player, P0);
                assert!(
                    choices.contains(&bears),
                    "Grizzly Bears must be eligible for Gorex's exile cost: {choices:?}"
                );
                exiled_for_cost = true;
                let result = runner
                    .act(GameAction::SelectCards { cards: vec![bears] })
                    .expect("exile Grizzly Bears for Gorex's cost");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state while casting Gorex: {other:?}"),
        }
    }
    assert!(saw_optional_cost, "Gorex's optional cost must be offered");
    assert!(
        exiled_for_cost,
        "the exile selection prompt must be answered"
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "Grizzly Bears must be exiled to pay Gorex's optional additional cost"
    );
    assert_eq!(
        runner.state().objects[&gorex].zone,
        Zone::Stack,
        "Gorex must be on the stack"
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == gorex)
        .expect("Gorex stack entry");
    assert_eq!(entry.controller, P0);
    assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));

    let next_candidates = expect_cast_offer(&runner, P0);
    assert_eq!(
        next_candidates,
        vec![concentrate],
        "P1's seat must offer exactly P1's castable milled card Concentrate"
    );
    let mut decline_events = answer_offer(&mut runner, None);
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&concentrate].zone, Zone::Graveyard);
}

/// CR 109.5 + CR 608.2d/f/g + CR 118.9: the printed controller P0 is the cast
/// actor for every pool, choices are independent, P1/P2 never see prompts, and
/// P0 may cast from any remaining pool order, controlling the resulting
/// permanents while each owner's pool is consumed independently.
#[test]
fn per_player_cast_actor_and_independent_choices() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(&mut scenario, P0, &["Divination", "Island"], db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Universal Automaton", "Island"], db);
    let p2_library = add_library_cards(&mut scenario, P2, &["Grizzly Bears", "Island"], db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    let offers_expected = [p0_library[0], p1_library[0], p2_library[0]];

    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &offers_expected,
        "the combined offer names all three owners' milled spells",
    );
    let mut observed_offers = 1usize;
    let actions = legal_actions(runner.state());
    for offered in offers_expected {
        assert!(actions
            .iter()
            .any(|action| matches!(action, GameAction::FreeCastWindowChoice { selection } if *selection == Some(offered))));
    }
    assert!(actions
        .iter()
        .any(|action| matches!(action, GameAction::FreeCastWindowChoice { selection } if selection.is_none())));
    assert!(actions.iter().all(|action| !matches!(
        action,
        GameAction::CastSpell { object_id, .. }
            if [p0_library[0], p1_library[0], p2_library[0]].contains(object_id)
    )));

    // Cast P1's card first even though P0's pool is also eligible; only P1's
    // pool is consumed, so P0 and P2 remain in the next offer.
    let mut action_events = answer_offer(&mut runner, Some(p1_library[0]));
    events.append(&mut action_events);
    let remaining = expect_cast_offer(&runner, P0);
    same_cards(
        &remaining,
        &[offers_expected[0], offers_expected[2]],
        "after P1 casts once, P0 and P2 pools remain available",
    );
    observed_offers += 1;
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p1_library[0]].owner, P1);
    let p1_spell_entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == p1_library[0])
        .expect("cast P1 spell is on the stack");
    assert_eq!(p1_spell_entry.controller, P0);
    assert!(matches!(p1_spell_entry.kind, StackEntryKind::Spell { .. }));

    // Cast P2's card, leaving only P0's own pool; then decline it.
    let mut action_events = answer_offer(&mut runner, Some(p2_library[0]));
    events.append(&mut action_events);
    let p0_only = expect_cast_offer(&runner, P0);
    same_cards(
        &p0_only,
        &[offers_expected[0]],
        "after P2 casts once, only P0's remaining pool is offered",
    );
    observed_offers += 1;
    let mut action_events = answer_offer(&mut runner, None);
    events.append(&mut action_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(
        observed_offers, 3,
        "three combined offers observed, all to P0"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    for (card, owner) in [(p1_library[0], P1), (p2_library[0], P2)] {
        let obj = &runner.state().objects[&card];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.owner, owner);
        assert_eq!(obj.controller, P0);
    }
    assert_eq!(
        runner.state().objects[&p0_library[0]].zone,
        Zone::Graveyard,
        "declined P0 card remains in P0's graveyard"
    );
}

struct R12Board {
    runner: GameRunner,
    ur: ObjectId,
    helper: ObjectId,
    p0_milled: Vec<ObjectId>,
    p1_batch: Vec<ObjectId>,
    battlefield_islands: Vec<ObjectId>,
}

fn r12_board<F: FnOnce(&mut GameScenario, &CardDatabase)>(
    p1_cards: &[&str],
    p0_filler: usize,
    floating_mana: bool,
    configure: F,
) -> R12Board {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let battlefield_islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    if floating_mana {
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ],
        );
    }
    let mut p0_library = vec!["Island", "Forest"];
    p0_library.resize(p0_library.len() + p0_filler, "Island");
    let p0_cards = add_library_cards(&mut scenario, P0, &p0_library, db);
    let p0_milled = p0_cards[..2].to_vec();
    let p1_batch = add_library_cards(&mut scenario, P1, p1_cards, db);
    configure(&mut scenario, db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    R12Board {
        runner,
        ur,
        helper,
        p0_milled,
        p1_batch,
        battlefield_islands,
    }
}

fn assert_no_battlefield_islands_tapped(board: &R12Board) {
    for &island in &board.battlefield_islands {
        assert!(
            !board.runner.state().objects[&island].tapped,
            "base mana must not be paid; battlefield Island {island:?} is tapped"
        );
    }
}

fn assert_offer_excludes_lands_and_preexisting(board: &R12Board, candidates: &[ObjectId]) {
    for &milled in &board.p0_milled {
        assert!(
            !candidates.contains(&milled),
            "P0 milled land must not be offered"
        );
    }
    if board.p1_batch.len() > 1 {
        assert!(
            !candidates.contains(&board.p1_batch[1]),
            "second milled land must not be offered"
        );
    }
}

fn drive_cast_prompts(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    mut answer: impl FnMut(&mut GameRunner, &WaitingFor, &mut Vec<GameEvent>) -> bool,
) -> Vec<&'static str> {
    let mut seen = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => return seen,
            WaitingFor::CastOffer { .. } => {
                panic!("unexpected CastOffer while casting a spell")
            }
            other => {
                let kind = match &other {
                    WaitingFor::ModalFaceChoice { .. } => "ModalFaceChoice",
                    WaitingFor::TargetSelection { .. } => "TargetSelection",
                    WaitingFor::OptionalCostChoice { .. } => "OptionalCostChoice",
                    WaitingFor::PayCost { .. } => "PayCost",
                    WaitingFor::CastingVariantChoice { .. } => "CastingVariantChoice",
                    WaitingFor::AlternativeCastChoice { .. } => "AlternativeCastChoice",
                    WaitingFor::ChooseXValue { .. } => "ChooseXValue",
                    other => panic!("unexpected prompt while casting: {other:?}"),
                };
                seen.push(kind);
                let acted = answer(runner, &other, events);
                assert!(acted, "unhandled prompt {kind}");
            }
        }
    }
    panic!("cast prompts did not settle to Priority");
}

fn r12_concentrate() {
    let mut board = r12_board(&["Concentrate", "Island"], 4, false, |_, _| {});
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Concentrate offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let hand_before = hand_len(&board.runner, P0);
    let library_before = board.runner.state().library_of(P0).len();
    let mut events = answer_offer(&mut board.runner, Some(spell));
    assert_spell_on_stack_with_spent(&board.runner, spell, 0);
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(hand_len(&board.runner, P0) - hand_before, 3);
    assert_eq!(
        board.runner.state().library_of(P0).len(),
        library_before - 3
    );
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(board.runner.state().objects[&spell].owner, P1);
}

fn r12_mind_spring() {
    let mut board = r12_board(&["Mind Spring", "Island"], 2, false, |_, _| {});
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Mind Spring offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let hand_before = hand_len(&board.runner, P0);
    let library_before = board.runner.state().library_of(P0).len();
    let mut events = answer_offer(&mut board.runner, Some(spell));
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::ChooseXValue { .. }
        ),
        "an X spell cast for free must choose X = 0 without prompting: {:?}",
        board.runner.state().waiting_for
    );
    assert_spell_on_stack_with_spent(&board.runner, spell, 0);
    assert_eq!(
        board.runner.state().stack_paid_facts[&spell].x_value,
        Some(0)
    );
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(hand_len(&board.runner, P0), hand_before, "X = 0 draws zero");
    assert_eq!(board.runner.state().library_of(P0).len(), library_before);
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
}

fn r12_altars_reap_with_creature() {
    let mut board = r12_board(&["Altar's Reap", "Island"], 4, false, |_, _| {});
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Altar's Reap offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let hand_before = hand_len(&board.runner, P0);
    let helper_id = board.helper;
    let ur_id = board.ur;
    let mut events = answer_offer(&mut board.runner, Some(spell));
    let mut sacrificed = None;
    let seen = drive_cast_prompts(
        &mut board.runner,
        &mut events,
        |runner, waiting, _| match waiting {
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } => {
                assert_eq!(*player, P0);
                assert!(choices.contains(&helper_id));
                assert!(choices.contains(&ur_id));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![helper_id],
                    })
                    .expect("sacrifice a creature for Altar's Reap");
                sacrificed = Some(helper_id);
                true
            }
            WaitingFor::OptionalCostChoice { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("pay the mandatory additional cost");
                true
            }
            _ => false,
        },
    );
    assert!(
        seen.contains(&"PayCost"),
        "mandatory sacrifice must prompt: {seen:?}"
    );
    assert_eq!(sacrificed, Some(board.helper));
    assert_eq!(
        board.runner.state().objects[&board.helper].zone,
        Zone::Graveyard,
        "the sacrificed creature left the battlefield"
    );
    assert_spell_on_stack_with_spent(&board.runner, spell, 0);
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(hand_len(&board.runner, P0) - hand_before, 2);
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
}

fn r12_altars_reap_without_creature() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let _islands = add_lands(&mut scenario, P0, ManaColor::Blue, 4);
    let _swamps = add_lands(&mut scenario, P0, ManaColor::Black, 8);
    let murder_a = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let murder_b = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Forest"], db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Altar's Reap", "Opt"], db);
    let altar = p1_library[0];
    let opt = p1_library[1];
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner.cast(murder_a).target_object(helper).commit();
    runner.cast(murder_b).target_object(ur).commit();
    resolve_top_collecting_events(&mut runner, &mut events);
    resolve_top_collecting_events(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&helper].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&ur].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "Ur-Sphinx trigger remains");
    pass_until_offer(&mut runner, &mut events);
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &[opt],
        "Altar's Reap without a creature is excluded; Opt is the reach guard",
    );
    let actions = legal_actions(runner.state());
    assert!(actions.iter().all(|action| !matches!(
        action,
        GameAction::FreeCastWindowChoice { selection: Some(selected) } if *selected == altar
    )));
    assert_eq!(runner.state().objects[&altar].zone, Zone::Graveyard);
    let mut decline_events = answer_offer(&mut runner, None);
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&altar].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&opt].zone, Zone::Graveyard);
}

fn r12_into_the_roil(accept_kicker: bool) {
    let mut target = ObjectId(0);
    let mut board = r12_board(&["Into the Roil", "Island"], 2, false, |scenario, _| {
        target = scenario.add_creature(P1, "Roil Target", 2, 2).id();
    });
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Into the Roil offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let hand_before = hand_len(&board.runner, P0);
    let library_before = board.runner.state().library_of(P0).len();
    let mut events = answer_offer(&mut board.runner, Some(spell));
    let seen = drive_cast_prompts(
        &mut board.runner,
        &mut events,
        |runner, waiting, _| match waiting {
            WaitingFor::OptionalCostChoice { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::DecideOptionalCost {
                        index: if accept_kicker { 0 } else { 1 },
                    })
                    .expect("answer the kicker choice");
                true
            }
            WaitingFor::TargetSelection { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("target Into the Roil's nonland permanent");
                true
            }
            _ => false,
        },
    );
    assert!(
        seen.contains(&"OptionalCostChoice"),
        "kicker prompt: {seen:?}"
    );
    assert!(seen.contains(&"TargetSelection"), "target prompt: {seen:?}");
    assert_spell_on_stack_with_spent(&board.runner, spell, if accept_kicker { 2 } else { 0 });
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
    let tapped_lands = board
        .battlefield_islands
        .iter()
        .filter(|&&island| board.runner.state().objects[&island].tapped)
        .count();
    assert_eq!(
        tapped_lands,
        if accept_kicker { 2 } else { 0 },
        "only the accepted kicker taps two lands; the waived base cost taps none"
    );
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(
        board.runner.state().objects[&target].zone,
        Zone::Hand,
        "target nonland permanent is returned to P1's hand"
    );
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
    let expected_draw = if accept_kicker { 1 } else { 0 };
    assert_eq!(
        hand_len(&board.runner, P0) - hand_before,
        expected_draw,
        "kicked Into the Roil draws one"
    );
    assert_eq!(
        board.runner.state().library_of(P0).len(),
        library_before - expected_draw
    );
}

fn r12_delirium() {
    let mut board = r12_board(&["Delirium", "Opt"], 2, false, |_, _| {});
    let delirium = board.p1_batch[0];
    let opt = board.p1_batch[1];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(
        &candidates,
        &[opt],
        "Delirium is excluded on P0's turn; Opt is the reach guard",
    );
    for milled in &board.p0_milled {
        assert!(
            !candidates.contains(milled),
            "P0 milled land must not be offered"
        );
    }
    let object = &board.runner.state().objects[&delirium];
    assert!(
        object
            .casting_restrictions
            .contains(&CastingRestriction::DuringOpponentsTurn),
        "Delirium must carry DuringOpponentsTurn: {:?}",
        object.casting_restrictions
    );
    let filter = object
        .abilities
        .iter()
        .find_map(|ability| extract_target_filter_from_effect(&ability.effect))
        .expect("Delirium's parsed spell ability must expose a target filter");
    let ctx = FilterContext::from_source_with_controller(delirium, P0);
    assert!(
        matches_target_filter(board.runner.state(), board.ur, filter, &ctx),
        "Delirium's parsed target (ControllerRef::You) must be legal from P0's attacking Sphinx: {filter:?}"
    );
    let mut events = answer_offer(&mut board.runner, None);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(
        board.runner.state().objects[&delirium].zone,
        Zone::Graveyard
    );
    assert_eq!(board.runner.state().objects[&opt].zone, Zone::Graveyard);
}

fn r12_cyclonic_rift() {
    let mut bounce = ObjectId(0);
    let mut keep = ObjectId(0);
    let mut board = r12_board(&["Cyclonic Rift", "Island"], 2, false, |scenario, _| {
        bounce = scenario.add_creature(P1, "Rift Bounce Target", 2, 2).id();
        keep = scenario.add_creature(P1, "Rift Keep Target", 2, 2).id();
    });
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Cyclonic Rift offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let mut events = answer_offer(&mut board.runner, Some(spell));
    let seen = drive_cast_prompts(
        &mut board.runner,
        &mut events,
        |runner, waiting, _| match waiting {
            WaitingFor::TargetSelection { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bounce)),
                    })
                    .expect("target one P1 nonland permanent");
                true
            }
            _ => false,
        },
    );
    assert_eq!(
        seen,
        ["TargetSelection"],
        "no overload/alternative-cost prompt may appear during a free resolution cast"
    );
    assert_spell_on_stack_with_spent(&board.runner, spell, 0);
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(board.runner.state().objects[&bounce].zone, Zone::Hand);
    assert_eq!(
        board.runner.state().objects[&keep].zone,
        Zone::Battlefield,
        "normal-mode Cyclonic Rift bounces only the targeted permanent"
    );
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
}

fn r12_extus_modal_dfc() {
    let mut board = r12_board(&["Extus, Oriq Overlord", "Island"], 2, false, |_, _| {});
    let extus = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[extus], "Extus offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let mut events = answer_offer(&mut board.runner, Some(extus));
    let seen = drive_cast_prompts(
        &mut board.runner,
        &mut events,
        |runner, waiting, _| match waiting {
            WaitingFor::ModalFaceChoice {
                player, object_id, ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(*object_id, extus);
                runner
                    .act(GameAction::ChooseModalFace { back_face: true })
                    .expect("elect Awaken the Blood Avatar");
                true
            }
            WaitingFor::OptionalCostChoice { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::DecideOptionalCost { index: 1 })
                    .expect("decline the optional sacrifice");
                true
            }
            _ => false,
        },
    );
    assert!(
        seen.contains(&"ModalFaceChoice"),
        "modal face prompt: {seen:?}"
    );
    assert!(
        seen.contains(&"OptionalCostChoice"),
        "optional sacrifice prompt: {seen:?}"
    );
    assert_spell_on_stack_with_spent(&board.runner, extus, 0);
    assert_eq!(
        board.runner.state().objects[&extus].name,
        "Awaken the Blood Avatar"
    );
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(board.runner.state().objects[&extus].zone, Zone::Graveyard);
    assert!(
        board.runner.state().objects.values().any(|object| {
            object.zone == Zone::Battlefield
                && object.controller == P0
                && object.is_token
                && object.card_types.subtypes.iter().any(|s| s == "Avatar")
        }),
        "Awaken the Blood Avatar must resolve and create the Avatar token"
    );
}

fn r12_wear_tear_split() {
    let mut artifact = ObjectId(0);
    let mut other_artifact = ObjectId(0);
    let mut enchantment = ObjectId(0);
    let mut board = r12_board(&["Wear", "Island"], 2, false, |scenario, _| {
        artifact = scenario
            .add_artifact_from_oracle(P1, "Wear Test Artifact", "")
            .id();
        other_artifact = scenario
            .add_artifact_from_oracle(P1, "Wear Second Artifact", "")
            .id();
        enchantment = scenario
            .add_enchantment_from_oracle(P1, "Wear Test Enchantment", "")
            .id();
    });
    let spell = board.p1_batch[0];
    let candidates = expect_cast_offer(&board.runner, P0);
    same_cards(&candidates, &[spell], "Wear // Tear offer");
    assert_offer_excludes_lands_and_preexisting(&board, &candidates);
    let mut events = answer_offer(&mut board.runner, Some(spell));
    let seen = drive_cast_prompts(
        &mut board.runner,
        &mut events,
        |runner, waiting, _| match waiting {
            WaitingFor::ModalFaceChoice {
                player, object_id, ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(*object_id, spell);
                runner
                    .act(GameAction::ChooseModalFace { back_face: false })
                    .expect("elect Wear");
                true
            }
            WaitingFor::TargetSelection { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(artifact)),
                    })
                    .expect("target the artifact with Wear");
                true
            }
            _ => false,
        },
    );
    assert!(
        seen.contains(&"ModalFaceChoice"),
        "split face prompt: {seen:?}"
    );
    assert!(
        seen.contains(&"TargetSelection"),
        "Wear target prompt: {seen:?}"
    );
    assert_eq!(seen.len(), 2, "one half cast only: {seen:?}");
    assert_spell_on_stack_with_spent(&board.runner, spell, 0);
    assert_no_battlefield_islands_tapped(&board);
    drain_to_empty_priority(&mut board.runner, &mut events);
    assert_eq!(
        board.runner.state().objects[&artifact].zone,
        Zone::Graveyard
    );
    assert_eq!(
        board.runner.state().objects[&other_artifact].zone,
        Zone::Battlefield,
        "Wear destroys only the targeted artifact"
    );
    assert_eq!(
        board.runner.state().objects[&enchantment].zone,
        Zone::Battlefield,
        "Tear's effect must not occur on a Wear-only cast"
    );
    assert_eq!(board.runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// CR 118.9 + CR 118.9d + CR 608.2g + CR 107.3b + CR 601.2b/f/h + CR 701.18b
/// + CR 702.33a + CR 709.3a + CR 712.8c + CR 601.3: the resolution free cast
///   uses the existing cast rules for the concrete printed-card matrix.
#[test]
fn per_player_cast_uses_existing_resolution_cast_rules() {
    r12_concentrate();
    r12_mind_spring();
    r12_altars_reap_with_creature();
    r12_altars_reap_without_creature();
    r12_into_the_roil(true);
    r12_into_the_roil(false);
    r12_delirium();
    r12_cyclonic_rift();
    r12_extus_modal_dfc();
    r12_wear_tear_split();
}

/// CR 608.2g: declining the combined per-owner offer leaves all milled cards in
/// their graveyards with no lingering cast permission after the trigger and
/// after a turn passes.
#[test]
fn decline_all_leaves_no_free_cast_permission() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Divination", "Island", "Island", "Island"],
        db,
    );
    let p1_library = add_library_cards(
        &mut scenario,
        P1,
        &["Concentrate", "Island", "Island", "Island"],
        db,
    );
    let p2_library = add_library_cards(
        &mut scenario,
        P2,
        &["Jace's Ingenuity", "Island", "Island", "Island"],
        db,
    );
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    let expected = [p0_library[0], p1_library[0], p2_library[0]];
    let candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &candidates,
        &expected,
        "one combined offer names every owner's milled spell",
    );
    let mut action_events = answer_offer(&mut runner, None);
    events.append(&mut action_events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "declining the combined offer finishes every pool without another prompt"
    );
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    for (player, card) in [(P0, expected[0]), (P1, expected[1]), (P2, expected[2])] {
        let obj = &runner.state().objects[&card];
        assert_eq!(obj.zone, Zone::Graveyard);
        assert_eq!(obj.owner, player);
        assert!(
            obj.casting_permissions.is_empty(),
            "declined milled card must carry no cast permission: {:?}",
            obj.casting_permissions
        );
    }
    let actions = legal_actions(runner.state());
    assert!(actions.iter().all(|action| !matches!(
        action,
        GameAction::CastSpell { object_id, .. } if expected.contains(object_id)
    )));

    // Advance to P1's next turn; every player's library was seeded above so the
    // next draw is deterministic.
    let start_turn = runner.state().turn_number;
    let mut advanced = false;
    for _ in 0..800 {
        if runner.state().active_player != P0
            && runner.state().turn_number > start_turn
            && runner.state().phase == Phase::PreCombatMain
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            advanced = true;
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to advance the turn");
                events.extend(result.events);
            }
            WaitingFor::DeclareBlockers { .. } => {
                let result = runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers");
                events.extend(result.events);
            }
            WaitingFor::DeclareAttackers { .. } => {
                let result = runner.declare_attackers(&[]).expect("declare no attackers");
                events.extend(result.events);
            }
            WaitingFor::GameOver { .. } => panic!("game must not end"),
            other => panic!("unexpected prompt while advancing the turn: {other:?}"),
        }
    }
    assert!(advanced, "the turn must advance to P1's precombat main");
    {
        let state = runner.state();
        for (player, card) in [(P0, expected[0]), (P1, expected[1]), (P2, expected[2])] {
            let obj = &state.objects[&card];
            assert_eq!(obj.zone, Zone::Graveyard);
            assert_eq!(obj.owner, player);
            assert!(obj.casting_permissions.is_empty());
        }
        let actions = legal_actions(state);
        assert!(actions.iter().all(|action| !matches!(
            action,
            GameAction::CastSpell { object_id, .. } if expected.contains(object_id)
        )));
    }
}

/// CR 608.2c + CR 608.2d + CR 109.5 + CR 608.2g: the combined pool offer, the
/// parked coordinator's owner pools, and the v38 wire's
/// `caster: {"type":"OriginalController"}` survive save/reload; after P0 casts
/// P1's card, P1's consumed pool stays gone while P0 and P2 remain offered.
#[test]
fn per_player_sequence_survives_save_reload() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Divination", "Island", "Island", "Island", "Island"],
        db,
    );
    let p1_library = add_library_cards(&mut scenario, P1, &["Concentrate", "Island"], db);
    let p2_library = add_library_cards(&mut scenario, P2, &["Jace's Ingenuity", "Island"], db);
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(RESOLUTION_STATE_WIRE_VERSION, 38);
    let first_candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &first_candidates,
        &[p0_library[0], p1_library[0], p2_library[0]],
        "combined pool offer before save",
    );

    let wire = save_via_resolution_wire(&mut runner);
    assert_eq!(wire["resolution_state_version"], serde_json::json!(38));
    let parked_casters = count_original_controller_cast_from_zone(&wire);
    assert!(
        parked_casters >= 1,
        "the parked scoped cast template must serialize caster OriginalController: count={parked_casters}"
    );
    restore_from_resolution_wire(&mut runner, wire);
    let first_candidates = expect_cast_offer(&runner, P0);
    same_cards(
        &first_candidates,
        &[p0_library[0], p1_library[0], p2_library[0]],
        "combined pool offer after reload",
    );

    let mut cast_events = answer_offer(&mut runner, Some(p1_library[0]));
    events.append(&mut cast_events);
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p1_library[0]].owner, P1);
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == p1_library[0])
        .expect("cast P1 spell on stack");
    assert_eq!(entry.controller, P0);
    let remaining = expect_cast_offer(&runner, P0);
    same_cards(
        &remaining,
        &[p0_library[0], p2_library[0]],
        "P1's consumed pool leaves P0 and P2 offered after casting",
    );

    let wire = save_via_resolution_wire(&mut runner);
    assert_eq!(wire["resolution_state_version"], serde_json::json!(38));
    restore_from_resolution_wire(&mut runner, wire);
    let remaining = expect_cast_offer(&runner, P0);
    same_cards(
        &remaining,
        &[p0_library[0], p2_library[0]],
        "the remaining pool set survives the second reload",
    );

    let mut decline_events = answer_offer(&mut runner, None);
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(hand_len(&runner, P0), 3, "Concentrate draws three for P0");
    assert_eq!(runner.state().library_of(P0).len(), 0);
    assert_eq!(runner.state().objects[&p0_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_library[0]].zone, Zone::Graveyard);
}

/// CR 608.2g + CR 608.2d: the resolving caster chooses the order of owner
/// pools. Concentrate is the only initially legal card because Counterspell
/// has no target; once Concentrate is announced, rechecking the still-available
/// P0 pool makes Counterspell legal targeting it, and the caster can cast both
/// before priority resumes.
#[test]
fn ur_sphinx_can_cast_concentrate_then_counterspell_after_recheck() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ur = scenario.add_real_card(P0, "The Ur-Sphinx", Zone::Battlefield, db);
    let helper = helper_sphinx(&mut scenario, P0);
    let p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Counterspell", "Island", "Island", "Island"],
        db,
    );
    let p1_library = add_library_cards(
        &mut scenario,
        P1,
        &["Concentrate", "Island", "Island", "Island"],
        db,
    );
    let _p2_library = add_library_cards(&mut scenario, P2, &["Island", "Island", "Island"], db);
    let counterspell = p0_library[0];
    let concentrate = p1_library[0];
    let mut runner = scenario.build();
    let mut events = declare_attacks(
        &mut runner,
        &[
            (ur, AttackTarget::Player(P1)),
            (helper, AttackTarget::Player(P1)),
        ],
    );
    pass_until_offer(&mut runner, &mut events);
    assert_eq!(
        milled_cards(&events).len(),
        6,
        "two Sphinxes mill two cards from each of three players"
    );
    assert_eq!(runner.state().objects[&concentrate].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&counterspell].zone, Zone::Graveyard);
    assert_eq!(milled_players(&events), [P0, P0, P1, P1, P2, P2]);

    let first = expect_cast_offer(&runner, P0);
    same_cards(
        &first,
        &[concentrate],
        "only Concentrate is initially castable; Counterspell has no legal target",
    );

    let mut cast_events = answer_offer(&mut runner, Some(concentrate));
    events.append(&mut cast_events);
    assert_eq!(
        runner.state().objects[&concentrate].zone,
        Zone::Stack,
        "Concentrate is announced onto the stack before the next pool offer"
    );

    let second = expect_cast_offer(&runner, P0);
    same_cards(
        &second,
        &[counterspell],
        "rechecking the remaining P0 pool offers Counterspell targeting Concentrate",
    );
    let mut answers = answer_offer(&mut runner, Some(counterspell));
    events.append(&mut answers);
    match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(player, P0);
            assert!(
                target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(concentrate)),
                "Counterspell must be able to target the announced Concentrate"
            );
            let mut target_events = runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(concentrate)),
                })
                .expect("choose Concentrate as Counterspell's target")
                .events;
            events.append(&mut target_events);
        }
        WaitingFor::Priority { .. } => {
            let entry = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.source_id == counterspell)
                .expect("Counterspell is on the stack");
            let StackEntryKind::Spell {
                ability: Some(ability),
                ..
            } = &entry.kind
            else {
                panic!("expected resolved Counterspell ability on the stack");
            };
            assert!(
                ability.targets.contains(&TargetRef::Object(concentrate)),
                "Counterspell's chosen target must be Concentrate: {:?}",
                ability.targets
            );
        }
        other => {
            panic!("unexpected state after selecting Counterspell from the second offer: {other:?}")
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "both milled pools are resolved before priority resumes: {:?}",
        runner.state().waiting_for
    );
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&concentrate].zone,
        Zone::Graveyard,
        "countered Concentrate goes to its owner's graveyard"
    );
    assert_eq!(
        runner.state().objects[&counterspell].zone,
        Zone::Graveyard,
        "Counterspell resolves into its owner's graveyard"
    );
}

const JETSAM_ORACLE: &str = "Each opponent mills three cards, then you may cast a spell from each opponent's graveyard without paying its mana cost. If a spell cast this way would be put into a graveyard, exile it instead.";
const JETSAM_MANA_COST: &str = "{4}{U/B}{U/B}";

fn expect_zone_choice(runner: &GameRunner, expected_player: PlayerId) -> Vec<ObjectId> {
    match runner.state().waiting_for.clone() {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            zone,
            effect_kind,
            count,
            min_count,
            up_to,
            ..
        } => {
            assert_eq!(
                player, expected_player,
                "EffectZoneChoice actor must be the printed controller"
            );
            assert_eq!(zone, Zone::Graveyard, "EffectZoneChoice zone");
            assert_eq!(effect_kind, EffectKind::CastFromZone);
            assert_eq!(count, 1);
            assert_eq!(min_count, 0);
            assert!(up_to, "per-seat graveyard cast is an up-to-one choice");
            cards
        }
        other => panic!("expected EffectZoneChoice for {expected_player:?}, got {other:?}"),
    }
}

fn pass_to_zone_choice(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..240 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state before EffectZoneChoice: {other:?}"),
        }
    }
    panic!(
        "EffectZoneChoice not reached; waiting_for={:?}",
        runner.state().waiting_for
    );
}

fn cast_jetsam_from_hand(runner: &mut GameRunner, jetsam: ObjectId) -> Vec<GameEvent> {
    let commit = runner.cast(jetsam).modal_back_face(false).commit();
    let mut events = commit.events().to_vec();
    assert_eq!(
        commit.state().objects[&jetsam].name,
        "Jetsam",
        "back_face: false keeps the live Jetsam face"
    );
    assert_eq!(
        commit.state().objects[&jetsam].zone,
        Zone::Stack,
        "Jetsam must be committed to the stack before priority passes"
    );
    drop(commit);
    pass_to_zone_choice(runner, &mut events);
    events
}

fn filter_typed_leaves_owned_scoped_player_in_graveyard(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => {
            tf.properties.contains(&FilterProp::Owned {
                controller: ControllerRef::ScopedPlayer,
            }) && tf.properties.contains(&FilterProp::InZone {
                zone: Zone::Graveyard,
            })
        }
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            !filters.is_empty()
                && filters
                    .iter()
                    .all(filter_typed_leaves_owned_scoped_player_in_graveyard)
        }
        TargetFilter::Not { filter } => {
            filter_typed_leaves_owned_scoped_player_in_graveyard(filter)
        }
        _ => false,
    }
}

fn filter_has_card_type(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.type_filters.contains(&TypeFilter::Card),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_has_card_type)
        }
        TargetFilter::Not { filter } => filter_has_card_type(filter),
        _ => false,
    }
}

/// CR 113.6b + CR 207.2c + CR 709.3a + CR 109.5 + CR 608.2c/f/g + CR 614.1a:
/// the real Flotsam // Jetsam sibling face `Jetsam` exports with the printed
/// name, cost, Sorcery type, and its typed Shape B chain: each-opponent mill
/// three, then scoped DuringResolution CastFromZone with OriginalController
/// and graveyard-owned Every-leaf filter, then the cast-this-way Exile rider.
#[test]
fn jetsam_real_card_characteristics_and_supported_parse() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    let runner = scenario.build();

    assert_eq!(
        shared_db()
            .get_face_by_name("Jetsam")
            .and_then(|face| face.oracle_text.as_deref()),
        Some(JETSAM_ORACLE),
        "fixture face must carry the verbatim Jetsam Oracle text"
    );
    assert!(
        shared_db().get_face_by_name("Flotsam").is_some(),
        "Flotsam // Jetsam sibling face must also be in the fixture"
    );
    let obj = &runner.state().objects[&jetsam];
    assert_eq!(obj.name, "Jetsam");
    assert_eq!(obj.mana_cost, parse_mtgjson_mana_cost(JETSAM_MANA_COST));
    assert!(obj.card_types.core_types.contains(&CoreType::Sorcery));
    assert!(
        obj.parse_warnings.is_empty(),
        "Jetsam must parse with zero warnings: {:?}",
        obj.parse_warnings
    );
    assert_eq!(obj.abilities.len(), 1);
    let root = &obj.abilities[0];
    assert_eq!(root.player_scope, Some(PlayerFilter::Opponent));
    assert!(
        matches!(
            root.effect.as_ref(),
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Controller,
                ..
            }
        ),
        "expected each-opponent mill three, got {:?}",
        root.effect
    );
    let cast = root
        .sub_ability
        .as_deref()
        .expect("Shape B cast sub-ability");
    assert_eq!(cast.player_scope, Some(PlayerFilter::Opponent));
    assert!(!cast.optional);
    assert_eq!(cast.target_choice_timing, TargetChoiceTiming::Resolution);
    let Effect::CastFromZone {
        target,
        without_paying_mana_cost,
        mode,
        cast_transformed,
        alt_ability_cost,
        constraint,
        duration,
        driver,
        mana_spend_permission,
        cast_cost_modifier,
        additional_cost,
        caster,
    } = cast.effect.as_ref()
    else {
        panic!("expected Shape B CastFromZone, got {:?}", cast.effect);
    };
    assert!(*without_paying_mana_cost);
    assert_eq!(*mode, CardPlayMode::Cast);
    assert!(!*cast_transformed);
    assert!(alt_ability_cost.is_none());
    assert!(constraint.is_none());
    assert!(duration.is_none());
    assert_eq!(*driver, CastFromZoneDriver::DuringResolution);
    assert!(mana_spend_permission.is_none());
    assert!(cast_cost_modifier.is_none());
    assert!(additional_cost.is_none());
    assert_eq!(*caster, TargetFilter::OriginalController);
    assert!(filter_has_card_type(target), "{target:?}");
    assert!(
        filter_typed_leaves_owned_scoped_player_in_graveyard(target),
        "{target:?}"
    );

    let rider = cast
        .sub_ability
        .as_deref()
        .expect("exile rider sub-ability");
    assert!(
        matches!(
            rider.effect.as_ref(),
            Effect::ChangeZone {
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "{:?}",
        rider.effect
    );
    assert_eq!(rider.sub_link, SubAbilityLink::SequentialSibling);
    assert!(rider.condition.is_none());
    assert!(rider.player_scope.is_none());
    assert!(rider.sub_ability.is_none());
    assert_eq!(
        graveyard_destination_rider(&rider.effect, rider.condition.as_ref()),
        Some(SpellStackToGraveyardReplacement::Exile)
    );
    assert!(
        !chain_contains_unimplemented(root),
        "Jetsam's real face must have no Effect::Unimplemented"
    );
}

/// CR 109.5 + CR 108.3 + CR 400.1/400.2/400.3 + CR 404.1 + CR 608.2c/d/f/g +
/// CR 118.9 + CR 614.1a + CR 614.6 + CR 701.17c + CR 101.4 + CR 601.3 +
/// CR 608.2n: 3-player Jetsam main flow. The combined offer excludes lands and
/// P0's own graveyard; P0 casts P1's Divination for free, consuming P1's pool
/// while P2's pool remains offered with Divination on the stack. Declining the
/// remaining offer leaves all uncast cards in their owners' graveyards, and
/// Divination resolves (P0 draws two) into Exile.
#[test]
fn jetsam_per_player_graveyard_cast() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    let _p0_library = add_library_cards(
        &mut scenario,
        P0,
        &["Island", "Island", "Island", "Island"],
        db,
    );
    let p0_grave = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p1_pre = scenario.add_real_card(P1, "Concentrate", Zone::Graveyard, db);
    let p1_lib = add_library_cards(&mut scenario, P1, &["Divination", "Island", "Opt"], db);
    let p2_lib = add_library_cards(
        &mut scenario,
        P2,
        &["Jace's Ingenuity", "Island", "Opt"],
        db,
    );
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);
    let hand_before = hand_len(&runner, P0);
    let mut offers = 0usize;

    let p1_candidates = expect_zone_choice(&runner, P0);
    offers += 1;
    same_cards(
        &p1_candidates,
        &[p1_pre, p1_lib[0], p1_lib[2], p2_lib[0], p2_lib[2]],
        "combined opponent-graveyard offer: P1 preexisting/milled spells + P2 milled spells, no lands or P0 cards",
    );
    assert!(
        !p1_candidates.contains(&p1_lib[1]),
        "milled P1 Island excluded"
    );
    assert!(
        !p1_candidates.contains(&p0_grave),
        "P0's own graveyard excluded"
    );
    assert!(
        !p1_candidates.contains(&p2_lib[1]),
        "milled P2 Island excluded"
    );
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::SelectCards { cards }
                if cards.len() == 1 && cards[0] == p1_lib[0]
        )),
        "Divination must be a legal selection: {actions:?}"
    );
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::SelectCards { cards } if cards.is_empty()
        )),
        "empty decline must be a legal selection: {actions:?}"
    );

    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![p1_lib[0]],
        })
        .expect("select P1's Divination")
        .events;
    events.append(&mut select_events);
    assert_eq!(runner.state().objects[&p1_lib[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p1_lib[0]].owner, P1);
    assert_spell_on_stack_with_spent(&runner, p1_lib[0], 0);
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == p1_lib[0])
        .expect("Divination on stack");
    assert_eq!(entry.controller, P0);

    let p2_candidates = expect_zone_choice(&runner, P0);
    offers += 1;
    same_cards(
        &p2_candidates,
        &[p2_lib[0], p2_lib[2]],
        "P2 graveyard offer: milled spells only, no Island/P1/P0 cards",
    );
    assert!(!p2_candidates.contains(&p2_lib[1]));
    assert!(!p2_candidates.contains(&p0_grave));
    assert!(
        !p2_candidates
            .iter()
            .any(|id| *id == p1_pre || p1_lib.contains(id)),
        "P1 cards must not appear in P2's offer"
    );
    assert_eq!(
        runner.state().objects[&p1_lib[0]].zone,
        Zone::Stack,
        "P2's offer appears while Divination is still on the stack"
    );

    let mut decline_events = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the combined offer")
        .events;
    events.append(&mut decline_events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        offers, 2,
        "the combined offer and the remaining P2 pool offer"
    );
    assert_eq!(
        hand_len(&runner, P0) - hand_before,
        2,
        "Divination draws two"
    );
    assert_eq!(
        runner.state().objects[&p1_lib[0]].zone,
        Zone::Exile,
        "cast-this-way spell is exiled instead of going to the graveyard"
    );
    assert_eq!(runner.state().objects[&p1_lib[0]].owner, P1);
    assert_eq!(runner.state().objects[&p0_grave].zone, Zone::Graveyard);
    for card in [p1_pre, p1_lib[1], p1_lib[2]] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&card].owner, P1);
    }
    for card in p2_lib.iter() {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[card].owner, P2);
    }
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer { .. }
    ));
    for card in [
        p1_pre, p1_lib[1], p1_lib[2], p2_lib[0], p2_lib[1], p2_lib[2],
    ] {
        assert_ne!(runner.state().objects[&card].zone, Zone::Exile);
    }
}

/// CR 608.2c/d/g + CR 118.9 + CR 614.1a + CR 601.2c + CR 608.2n + CR 734.1:
/// the initial combined offer contains P1's Murder/Opt and P2's Opt/Concentrate.
/// Selecting P1's Murder pauses on TargetSelection; choosing the victim consumes
/// P1's pool and opens the remaining P2 offer while Murder is on the stack.
/// After P2 declines and priority drains, only the chosen creature dies and
/// Murder resolves into Exile.
#[test]
fn jetsam_target_pausing_cast_resumes_next_opponents_offer() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    add_library_cards(
        &mut scenario,
        P0,
        &["Island", "Island", "Island", "Island"],
        db,
    );
    let p0_grave = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p1_lib = add_library_cards(&mut scenario, P1, &["Murder", "Island", "Opt"], db);
    let p2_lib = add_library_cards(&mut scenario, P2, &["Opt", "Island", "Concentrate"], db);
    let victim = scenario.add_creature(P2, "Jetsam Target Bear", 2, 2).id();
    let bystander = scenario
        .add_creature(P2, "Jetsam Bystander Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);

    let p1_candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &p1_candidates,
        &[p1_lib[0], p1_lib[2], p2_lib[0], p2_lib[2]],
        "combined offer: P1 Murder/Opt and P2 Opt/Concentrate, no Islands",
    );
    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![p1_lib[0]],
        })
        .expect("select P1's Murder")
        .events;
    events.append(&mut select_events);

    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TargetSelection after selecting Murder, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(victim)));
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(bystander)));
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "P2's offer cannot appear while Murder sits at TargetSelection"
    );

    let mut choose_events = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("choose Murder's target")
        .events;
    events.append(&mut choose_events);

    let p2_candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &p2_candidates,
        &[p2_lib[0], p2_lib[2]],
        "P2 offer after the target pause: Opt + Concentrate, no Island",
    );
    assert_eq!(runner.state().objects[&p1_lib[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p1_lib[0]].owner, P1);
    assert_spell_on_stack_with_spent(&runner, p1_lib[0], 0);
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == p1_lib[0])
        .expect("Murder on stack");
    assert_eq!(entry.controller, P0);

    let mut decline_events = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline P2's offer")
        .events;
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bystander].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p1_lib[0]].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&p1_lib[0]].owner, P1);
    assert_eq!(runner.state().objects[&p1_lib[1]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_lib[2]].zone, Zone::Graveyard);
    for card in p2_lib.iter() {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[card].owner, P2);
    }
    assert_eq!(runner.state().objects[&p0_grave].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 734.1 + CR 608.2c/d/g + CR 118.9 + CR 614.1a: cancelling the cast at
/// TargetSelection reverses it - Murder returns to P1's graveyard (not Exile),
/// no pool was consumed, and the next combined offer still contains both P1's
/// and P2's spells. Declining it drains with no Exile card and all cards in
/// their owners' graveyards.
#[test]
fn jetsam_cancelled_cast_still_resumes_next_opponents_offer() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    add_library_cards(
        &mut scenario,
        P0,
        &["Island", "Island", "Island", "Island"],
        db,
    );
    let p0_grave = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p1_lib = add_library_cards(&mut scenario, P1, &["Murder", "Island", "Opt"], db);
    let p2_lib = add_library_cards(&mut scenario, P2, &["Opt", "Island", "Concentrate"], db);
    let victim = scenario.add_creature(P2, "Jetsam Target Bear", 2, 2).id();
    let bystander = scenario
        .add_creature(P2, "Jetsam Bystander Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);

    let p1_candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &p1_candidates,
        &[p1_lib[0], p1_lib[2], p2_lib[0], p2_lib[2]],
        "combined offer: P1 Murder/Opt and P2 Opt/Concentrate, no Islands",
    );
    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![p1_lib[0]],
        })
        .expect("select P1's Murder")
        .events;
    events.append(&mut select_events);
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TargetSelection after selecting Murder, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(victim)));
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(bystander)));

    let mut cancel_events = runner
        .act(GameAction::CancelCast)
        .expect("CancelCast must be accepted at TargetSelection")
        .events;
    events.append(&mut cancel_events);
    let p2_candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &p2_candidates,
        &[p1_lib[0], p1_lib[2], p2_lib[0], p2_lib[2]],
        "cancelled cast consumes neither opponent pool, so both remain offered",
    );
    assert_eq!(runner.state().objects[&p1_lib[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_lib[0]].owner, P1);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bystander].zone, Zone::Battlefield);

    let mut decline_events = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline P2's offer")
        .events;
    events.append(&mut decline_events);
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bystander].zone, Zone::Battlefield);
    for card in p2_lib.iter() {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[card].owner, P2);
    }
    for card in [
        p1_lib[0], p1_lib[1], p1_lib[2], p2_lib[0], p2_lib[1], p2_lib[2],
    ] {
        assert_ne!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "cancelled/declined game must exile no card"
        );
    }
    assert_eq!(runner.state().objects[&p1_lib[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p0_grave].zone, Zone::Graveyard);
}

/// CR 608.2d + CR 608.2g + CR 701.17a/b + CR 108.3 + CR 400.1/400.3 +
/// CR 614.1a: P1's empty graveyard after an empty-library mill skips without
/// prompting; P2's offer is the first/only offer, casting P2's Divination
/// works free and exiles it, and no second offer exists.
#[test]
fn jetsam_empty_graveyard_skips_to_next_seat() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    add_library_cards(
        &mut scenario,
        P0,
        &["Island", "Island", "Island", "Island"],
        db,
    );
    let p0_grave = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p2_lib = add_library_cards(&mut scenario, P2, &["Divination", "Island", "Opt"], db);
    let mut runner = scenario.build();
    assert!(runner.state().library_of(P1).is_empty());
    assert!(runner.state().graveyard_of(P1).is_empty());

    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);
    let hand_before = hand_len(&runner, P0);
    assert!(
        runner.state().graveyard_of(P1).is_empty(),
        "P1's empty library mills nothing"
    );
    let p2_candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &p2_candidates,
        &[p2_lib[0], p2_lib[2]],
        "P1's empty seat skips synchronously to P2's offer",
    );
    assert!(!p2_candidates.contains(&p2_lib[1]));
    assert!(!p2_candidates.contains(&p0_grave));

    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![p2_lib[0]],
        })
        .expect("select P2's Divination")
        .events;
    events.append(&mut select_events);
    assert_eq!(runner.state().objects[&p2_lib[0]].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&p2_lib[0]].owner, P2);
    assert_spell_on_stack_with_spent(&runner, p2_lib[0], 0);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "last seat casts with no further EffectZoneChoice: {:?}",
        runner.state().waiting_for
    );
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        hand_len(&runner, P0) - hand_before,
        2,
        "Divination draws two"
    );
    assert_eq!(
        runner.state().objects[&p2_lib[0]].zone,
        Zone::Exile,
        "cast-this-way Divination is exiled"
    );
    assert_eq!(runner.state().objects[&p2_lib[0]].owner, P2);
    assert_eq!(runner.state().objects[&p2_lib[1]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_lib[2]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p0_grave].zone, Zone::Graveyard);
    assert!(runner.state().graveyard_of(P1).is_empty());
}

/// CR 608.2c/d/g + CR 109.5 + CR 118.12 + CR 614.1a + CR 701.17c +
/// CR 108.3 + CR 400.1/400.3 + CR 101.4: the initial offer contains both
/// opponents' graveyard spells; declining it once drains with every card still
/// in its owner's graveyard, no Exile card, and exactly one combined offer.
#[test]
fn jetsam_declined_combined_offer_leaves_all_graveyards_untouched() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    add_library_cards(
        &mut scenario,
        P0,
        &["Island", "Island", "Island", "Island"],
        db,
    );
    let p0_grave = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let p1_pre = scenario.add_real_card(P1, "Concentrate", Zone::Graveyard, db);
    let p1_lib = add_library_cards(&mut scenario, P1, &["Divination", "Island", "Opt"], db);
    let p2_lib = add_library_cards(
        &mut scenario,
        P2,
        &["Jace's Ingenuity", "Island", "Opt"],
        db,
    );
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);
    let mut offers = 0usize;

    let candidates = expect_zone_choice(&runner, P0);
    offers += 1;
    same_cards(
        &candidates,
        &[p1_pre, p1_lib[0], p1_lib[2], p2_lib[0], p2_lib[2]],
        "the combined offer contains both opponents' graveyard spells",
    );
    assert_eq!(runner.state().objects[&p2_lib[0]].name, "Jace's Ingenuity");
    assert!(!candidates.contains(&p2_lib[1]));
    assert!(!candidates.contains(&p0_grave));

    let mut decline = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the combined opponent-graveyard offer")
        .events;
    events.append(&mut decline);
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(offers, 1, "one combined EffectZoneChoice offer observed");
    for card in [p1_pre, p1_lib[0], p1_lib[1], p1_lib[2]] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&card].owner, P1);
    }
    for card in p2_lib.iter() {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[card].owner, P2);
    }
    assert_eq!(runner.state().objects[&p0_grave].zone, Zone::Graveyard);
    for card in [
        p1_pre, p1_lib[0], p1_lib[1], p1_lib[2], p2_lib[0], p2_lib[1], p2_lib[2],
    ] {
        assert_ne!(runner.state().objects[&card].zone, Zone::Exile);
    }
}

/// CR 608.2g + CR 608.2d: the first opponent's graveyard holds Counterspell
/// and the second's holds Concentrate. The resolving caster may choose
/// Concentrate's pool first even though the first opponent's pool would be
/// offered by APNAP; after Concentrate is announced, rechecking the remaining
/// first pool makes Counterspell legal targeting it, so both are cast before
/// priority resumes.
#[test]
fn jetsam_can_cast_concentrate_then_counterspell_after_recheck() {
    let db = shared_db();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 8);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Graveyard, db);
    let p1_library = add_library_cards(&mut scenario, P1, &["Island", "Island", "Island"], db);
    let concentrate = scenario.add_real_card(P2, "Concentrate", Zone::Graveyard, db);
    let p2_library = add_library_cards(&mut scenario, P2, &["Island", "Island", "Island"], db);
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);

    let first = expect_zone_choice(&runner, P0);
    same_cards(
        &first,
        &[counterspell, concentrate],
        "both opponent pools are offered together; the caster may choose Concentrate first",
    );
    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![concentrate],
        })
        .expect("select P2's Concentrate from the combined offer")
        .events;
    events.append(&mut select_events);
    assert_eq!(
        runner.state().objects[&concentrate].zone,
        Zone::Stack,
        "Concentrate is announced before the remaining pool is rechecked"
    );

    let second = expect_zone_choice(&runner, P0);
    same_cards(
        &second,
        &[counterspell],
        "after P2's pool is consumed, P1's Counterspell is the remaining offer",
    );
    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![counterspell],
        })
        .expect("select P1's Counterspell")
        .events;
    events.append(&mut select_events);
    match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(player, P0);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(concentrate)));
            let mut target_events = runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(concentrate)),
                })
                .expect("choose Concentrate as Counterspell's target")
                .events;
            events.append(&mut target_events);
        }
        WaitingFor::Priority { .. } => {
            let entry = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.source_id == counterspell)
                .expect("Counterspell is on the stack");
            let StackEntryKind::Spell {
                ability: Some(ability),
                ..
            } = &entry.kind
            else {
                panic!("expected resolved Counterspell ability on the stack");
            };
            assert!(
                ability.targets.contains(&TargetRef::Object(concentrate)),
                "Counterspell's chosen target must be Concentrate: {:?}",
                ability.targets
            );
        }
        other => {
            panic!("unexpected state after selecting Counterspell from the second offer: {other:?}")
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "both opponent pools are resolved before priority resumes: {:?}",
        runner.state().waiting_for
    );
    drain_to_empty_priority(&mut runner, &mut events);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&concentrate].zone,
        Zone::Exile,
        "Concentrate was cast this way and is exiled on leaving the stack"
    );
    assert_eq!(
        runner.state().objects[&counterspell].zone,
        Zone::Exile,
        "Counterspell was cast this way and is exiled after resolving"
    );
    for card in p1_library.into_iter().chain(p2_library) {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Graveyard,
            "milled Islands remain in their owners' graveyards"
        );
    }
}

/// CR 608.2n + CR 702.27a + CR 616.1e/f: public-action setup for casting P1's
/// milled Whispers of the Muse through Jetsam, paying buyback {5}, and leaving
/// the cast spell on the stack with P0 holding priority. `with_cancel` gives
/// P1 Cancel and the mana to cast it.
fn jetsam_whispers_with_buyback(
    with_cancel: bool,
    with_rod: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Jetsam costs {4}{U/B}{U/B}; after casting it, at least {5} remains for
    // Whispers of the Muse's buyback cost.
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    if with_rod {
        scenario.add_real_card(P0, "Rod of Absorption", Zone::Battlefield, db);
    }
    let p1_library = add_library_cards(
        &mut scenario,
        P1,
        &[
            "Whispers of the Muse",
            "Island",
            "Island",
            "Island",
            "Island",
            "Island",
        ],
        db,
    );
    let whispers = p1_library[0];
    let cancel = with_cancel.then(|| {
        let _p1_lands = add_lands(&mut scenario, P1, ManaColor::Blue, 3);
        scenario.add_real_card(P1, "Cancel", Zone::Hand, db)
    });
    let mut runner = scenario.build();
    let mut events = cast_jetsam_from_hand(&mut runner, jetsam);
    let candidates = expect_zone_choice(&runner, P0);
    same_cards(
        &candidates,
        &[whispers],
        "Jetsam must offer P1's milled Whispers of the Muse",
    );

    let mut select_events = runner
        .act(GameAction::SelectCards {
            cards: vec![whispers],
        })
        .expect("select P1's milled Whispers of the Muse")
        .events;
    events.append(&mut select_events);

    let mut paid_buyback = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice { player, cost, .. } => {
                assert_eq!(player, P0, "the free cast's controller pays buyback");
                assert!(
                    matches!(
                        cost,
                        engine::types::ability::AdditionalCost::Optional { .. }
                    ),
                    "Whispers' buyback must be offered as its optional cost: {cost:?}"
                );
                paid_buyback = true;
                let result = runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("pay Whispers of the Muse's buyback cost");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected waiting state while casting Whispers: {other:?}"),
        }
    }
    assert!(paid_buyback, "buyback {{5}} must be offered and paid");
    assert_eq!(
        runner.state().objects[&whispers].zone,
        Zone::Stack,
        "Whispers of the Muse must be on the stack after the free cast"
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == whispers)
        .expect("Whispers stack entry");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        panic!("Whispers must have a resolved spell ability on the stack");
    };
    assert!(
        ability.context.additional_cost_paid,
        "the paid buyback cost must be recorded on the spell"
    );
    (runner, whispers, cancel)
}

/// CR 616.1e/f: run priority until the resolving spell's stack-exit move asks
/// for the replacement order, and return the prompted candidates.
fn pass_to_spell_exit_replacement_choice(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    expected_count: usize,
) -> Vec<engine::types::game_state::ReplacementCandidateSummary> {
    for _ in 0..240 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidate_count,
                candidates,
                ..
            } => {
                assert_eq!(player, P0, "the resolving spell's controller chooses");
                assert_eq!(
                    candidate_count, expected_count,
                    "every applicable stack-exit replacement must be offered"
                );
                assert_eq!(candidates.len(), expected_count);
                return candidates;
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("Whispers left the stack without a replacement-ordering choice");
                }
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected waiting state before replacement choice: {other:?}"),
        }
    }
    panic!(
        "replacement choice not reached; waiting_for={:?}",
        runner.state().waiting_for
    );
}

fn choose_spell_exit_replacement(
    runner: &mut GameRunner,
    candidates: &[engine::types::game_state::ReplacementCandidateSummary],
    description_suffix: &str,
) -> Vec<GameEvent> {
    let index = candidates
        .iter()
        .position(|candidate| candidate.description.ends_with(description_suffix))
        .unwrap_or_else(|| {
            panic!(
                "no replacement candidate ending with {description_suffix:?}: {:?}",
                candidates
                    .iter()
                    .map(|candidate| candidate.description.as_str())
                    .collect::<Vec<_>>()
            )
        });
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the stack-exit replacement")
        .events
}

/// CR 608.2n + CR 702.27a + CR 614.15 + CR 616.1e/f: paying Whispers of the
/// Muse's buyback while casting it through Jetsam offers both stack-exit
/// replacements; choosing exile sends P1's card to exile, not its owner's hand.
#[test]
fn jetsam_bought_back_whispers_chooses_exile() {
    let (mut runner, whispers, _) = jetsam_whispers_with_buyback(false, false);
    let mut events = Vec::new();
    let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
    let mut choice_events =
        choose_spell_exit_replacement(&mut runner, &candidates, "exile it instead.");
    events.append(&mut choice_events);
    drain_to_empty_priority(&mut runner, &mut events);

    let state = runner.state();
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Exile,
        "choosing Jetsam's rider must exile the spell"
    );
    assert_eq!(state.objects[&whispers].owner, P1);
    assert!(
        !state.players[1].hand.contains(&whispers),
        "the exiled spell must not also return to its owner's hand"
    );
    assert!(
        !state.players[0].hand.contains(&whispers),
        "exile is not the controller's hand"
    );
    assert!(state.stack.is_empty());
    assert_eq!(
        hand_len(&runner, P0),
        1,
        "Whispers still resolves and draws its controller a card before leaving the stack"
    );
}

/// CR 608.2n + CR 702.27a + CR 616.1e/f: choosing buyback's replacement sends
/// the spell to its owner's hand instead of Jetsam's exile rider.
#[test]
fn jetsam_bought_back_whispers_returns_to_owners_hand() {
    let (mut runner, whispers, _) = jetsam_whispers_with_buyback(false, false);
    let mut events = Vec::new();
    let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
    assert_eq!(candidates.len(), 2);
    let wire = save_via_resolution_wire(&mut runner);
    assert!(
        wire.get("pending_replacement")
            .is_some_and(|pending| !pending.is_null()),
        "the stack-exit replacement choice must serialize its pending replacement"
    );
    restore_from_resolution_wire(&mut runner, wire);
    let candidates = match runner.state().waiting_for.clone() {
        WaitingFor::ReplacementChoice {
            player,
            candidate_count,
            candidates,
            ..
        } => {
            assert_eq!(player, P0);
            assert_eq!(candidate_count, 2);
            candidates
        }
        other => panic!("replacement choice did not survive save/reload: {other:?}"),
    };
    let mut choice_events = choose_spell_exit_replacement(
        &mut runner,
        &candidates,
        "return it to its owner's hand instead.",
    );
    events.append(&mut choice_events);
    drain_to_empty_priority(&mut runner, &mut events);

    let state = runner.state();
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Hand,
        "choosing buyback must return the spell to its owner's hand"
    );
    assert_eq!(state.objects[&whispers].owner, P1);
    assert!(
        state.players[1].hand.contains(&whispers),
        "Whispers must be in its owner P1's hand"
    );
    assert!(
        !state.players[0].hand.contains(&whispers),
        "buyback returns the spell to its owner, not its controller"
    );
    assert!(state.stack.is_empty());
    assert_eq!(
        hand_len(&runner, P0),
        1,
        "Whispers still resolves and draws its controller a card"
    );
}

/// CR 701.6a + CR 608.2b + CR 702.27a: a countered bought-back spell never
/// resolves, so buyback does not apply; Jetsam's cast-this-way rider exiles it
/// with no replacement-ordering choice.
#[test]
fn jetsam_countered_bought_back_whispers_exiles_without_buyback_choice() {
    let (mut runner, whispers, cancel) = jetsam_whispers_with_buyback(true, false);
    let cancel = cancel.expect("Cancel setup");
    let mut events = Vec::new();
    let pass = runner
        .act(GameAction::PassPriority)
        .expect("give P1 priority to counter Whispers");
    events.extend(pass.events);
    let commit = runner.cast(cancel).target_object(whispers).commit();
    events.extend(commit.events().iter().cloned());
    drop(commit);
    assert_eq!(
        runner.state().objects[&whispers].zone,
        Zone::Stack,
        "Whispers must still be on the stack when Cancel is cast"
    );

    for _ in 0..240 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should be accepted");
                events.extend(result.events);
            }
            WaitingFor::ReplacementChoice { candidates, .. } => panic!(
                "countered bought-back spell must not offer buyback: {:?}",
                candidates
                    .iter()
                    .map(|candidate| candidate.description.as_str())
                    .collect::<Vec<_>>()
            ),
            other => panic!("unexpected waiting state while countering Whispers: {other:?}"),
        }
    }

    let state = runner.state();
    assert!(state.stack.is_empty(), "Cancel and Whispers left the stack");
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Exile,
        "Jetsam's cast-this-way rider exiles the countered spell"
    );
    assert_eq!(state.objects[&whispers].owner, P1);
    assert!(!state.players[1].hand.contains(&whispers));
    assert!(!state.players[0].hand.contains(&whispers));
    assert_eq!(
        hand_len(&runner, P0),
        0,
        "the countered spell never resolves and draws no card"
    );
    assert_eq!(
        state.objects[&cancel].zone,
        Zone::Graveyard,
        "Cancel resolves into its owner's graveyard"
    );
}

/// CR 702.27a + CR 614.1a + CR 616.1e/f: Rod of Absorption's cast trigger
/// resolves over P1's Whispers of the Muse, cast by P0 through Jetsam with
/// buyback paid. Choosing buyback's replacement returns the spell to P1's
/// hand and never records it among the cards exiled with Rod.
#[test]
fn jetsam_bought_back_whispers_with_rod_returns_to_hand_without_rod_link() {
    let (mut runner, whispers, _) = jetsam_whispers_with_buyback(false, true);
    let rod = runner
        .state()
        .objects
        .iter()
        .find_map(|(id, object)| (object.name == "Rod of Absorption").then_some(*id))
        .expect("Rod of Absorption is on the battlefield");
    let mut events = Vec::new();
    let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 3);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ExileResolvingSpellInsteadOfGraveyard,
                ..
            }
        )),
        "Rod of Absorption's cast trigger must have resolved before Whispers"
    );
    let mut choice_events = choose_spell_exit_replacement(
        &mut runner,
        &candidates,
        "return it to its owner's hand instead.",
    );
    events.append(&mut choice_events);
    drain_to_empty_priority(&mut runner, &mut events);

    let state = runner.state();
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Hand,
        "choosing paid buyback must return the spell to its owner's hand"
    );
    assert!(
        state.players[1].hand.contains(&whispers),
        "Whispers must be in its owner P1's hand"
    );
    assert!(
        !engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == whispers),
        "the buyback return must not record Whispers as exiled with Rod of Absorption"
    );
}

/// CR 702.27a + CR 614.1a + CR 616.1e/f: Rod of Absorption and paid buyback
/// both compete for Whispers of the Muse; choosing Rod's exile replacement
/// sends the spell to exile and records it among Rod's linked-exile cards.
#[test]
fn rod_bought_back_whispers_exile_choice_links_the_card() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
    let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let rod = scenario.add_real_card(P0, "Rod of Absorption", Zone::Battlefield, db);
    let whispers = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&whispers].card_id;
    let cast = runner
        .act(GameAction::CastSpell {
            object_id: whispers,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Whispers of the Muse");
    let mut events = cast.events;
    let mut paid_buyback = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice { player, cost, .. } => {
                assert_eq!(player, P0);
                assert!(
                    matches!(
                        cost,
                        engine::types::ability::AdditionalCost::Optional { .. }
                    ),
                    "expected Whispers' buyback choice, got {cost:?}"
                );
                paid_buyback = true;
                let result = runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("pay buyback");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } => break,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected waiting state while casting Whispers: {other:?}"),
        }
    }
    assert!(paid_buyback, "buyback must be offered and paid");
    let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
    let mut choice_events =
        choose_spell_exit_replacement(&mut runner, &candidates, "exile it instead.");
    events.append(&mut choice_events);
    drain_to_empty_priority(&mut runner, &mut events);

    let state = runner.state();
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Exile,
        "choosing Rod's exile replacement must exile the spell"
    );
    assert!(
        engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == whispers),
        "the exiled spell must be recorded among the cards exiled with Rod"
    );
}

/// CR 614.1a + 607.2b + 616.1: Jetsam's cast-granted exile and Rod's linked
/// exile are distinct stack-exit replacements even though both exile the
/// spell. Both remain selectable, and only selecting Rod's replacement records
/// the exiled card among the cards exiled with Rod.
#[test]
fn jetsam_with_rod_exile_riders_remain_distinct_and_selectable() {
    for choose_rod in [true, false] {
        let (mut runner, whispers, _) = jetsam_whispers_with_buyback(false, true);
        let rod = runner
            .state()
            .objects
            .iter()
            .find_map(|(id, object)| (object.name == "Rod of Absorption").then_some(*id))
            .expect("Rod of Absorption is on the battlefield");
        let mut events = Vec::new();
        let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 3);
        let rod_index = candidates
            .iter()
            .position(|candidate| candidate.source_id == rod)
            .expect("Rod's linked exile rider must be offered");
        let jetsam_index = candidates
            .iter()
            .position(|candidate| {
                candidate.source_id != rod
                    && candidate
                        .description
                        .to_ascii_lowercase()
                        .ends_with("exile it instead.")
            })
            .expect("Jetsam's cast-granted exile rider must remain selectable separately");
        let index = if choose_rod { rod_index } else { jetsam_index };
        let choice = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose one of the competing exile riders");
        events.extend(choice.events);
        drain_to_empty_priority(&mut runner, &mut events);

        let state = runner.state();
        assert_eq!(state.objects[&whispers].zone, Zone::Exile);
        let linked = engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == whispers);
        assert_eq!(
            linked, choose_rod,
            "only Rod's own replacement may link the exiled card to Rod"
        );
    }
}

/// CR 614.1a + 607.2b + 616.1: Rest in Peace and Rod of Absorption are distinct
/// exile replacements for a resolving spell. Choosing Rest in Peace sends the
/// spell to exile without linking it to Rod; choosing Rod still links it.
#[test]
fn rod_with_rest_in_peace_attributes_exile_only_to_selected_replacement() {
    let db = shared_db();
    for choose_rod in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let _lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
        let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
        let rod = scenario.add_real_card(P0, "Rod of Absorption", Zone::Battlefield, db);
        let rip = scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
        let whispers = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(whispers).decline_optional().commit();
        let mut events = Vec::new();
        let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == rod));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == rip));
        let source = if choose_rod { rod } else { rip };
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == source)
            .unwrap();
        let choice = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the selected exile replacement");
        events.extend(choice.events);
        drain_to_empty_priority(&mut runner, &mut events);

        let state = runner.state();
        assert_eq!(state.objects[&whispers].zone, Zone::Exile);
        let linked = engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == whispers);
        assert_eq!(
            linked, choose_rod,
            "Rest in Peace's plain exile must not link the card to Rod"
        );
    }
}

const LILAH_RUNTIME_TEXT: &str = "Whenever you cast a multicolored instant or sorcery spell from \
     your hand, exile that spell instead of putting it into your graveyard as it resolves. If you \
     do, it becomes plotted.";
const INVOKE_CALAMITY_TEXT: &str = "You may cast up to two instant and/or sorcery spells with \
     total mana value 6 or less from your graveyard and/or hand without paying their mana costs. \
     If those spells would be put into your graveyard, exile them instead. Exile Invoke Calamity.";

fn object_named(state: &GameState, name: &str) -> ObjectId {
    state
        .objects
        .iter()
        .find_map(|(id, object)| (object.name == name).then_some(*id))
        .unwrap_or_else(|| panic!("{name} must be in the game"))
}

fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..32 {
        if runner.state().priority_player == player {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state while giving {player:?} priority: {other:?}"),
        }
    }
    panic!("priority never reached {player:?}");
}

fn drain_stack_to_priority(runner: &mut GameRunner) {
    for _ in 0..320 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while draining the stack");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            other => panic!("unexpected waiting state while draining the stack: {other:?}"),
        }
    }
    panic!(
        "stack did not drain; waiting_for={:?}",
        runner.state().waiting_for
    );
}

/// Cast P1's `spell_name` through P0's Jetsam, decline any buyback, and pass
/// priority until `marker_name`'s cast trigger has resolved over the spell.
/// The spell is left on the stack with P0 holding priority.
fn jetsam_cast_p1_spell_with_marker(
    marker_name: &str,
    spell_name: &str,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _p0_lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
    let _p1_blue = add_lands(&mut scenario, P1, ManaColor::Blue, 4);
    let _p1_black = add_lands(&mut scenario, P1, ManaColor::Black, 2);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db);
    let marker = scenario.add_real_card(P0, marker_name, Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let _cancel = scenario.add_real_card(P1, "Cancel", Zone::Hand, db);
    let _doom_blade = scenario.add_real_card(P1, "Doom Blade", Zone::Hand, db);
    let p1_library = add_library_cards(
        &mut scenario,
        P1,
        &[spell_name, "Island", "Island", "Island", "Island", "Island"],
        db,
    );
    let spell = p1_library[0];
    let mut runner = scenario.build();
    cast_jetsam_from_hand(&mut runner, jetsam);
    let candidates = expect_zone_choice(&runner, P0);
    assert!(
        candidates.contains(&spell),
        "Jetsam must offer P1's milled {spell_name}: {candidates:?}"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![spell] })
        .expect("select P1's milled spell");
    let mut stamped = false;
    for _ in 0..96 {
        let state = runner.state();
        if state.objects[&spell]
            .exile_from_stack_linked_source
            .is_some()
            && state.stack.len() == 1
            && state.stack[0].id == spell
        {
            stamped = true;
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bears)),
                    })
                    .expect("target P0's own creature");
            }
            WaitingFor::OptionalCostChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalCost { index: 1 })
                    .expect("decline buyback");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the cast trigger");
            }
            other => panic!("unexpected waiting state before marker resolves: {other:?}"),
        }
    }
    assert!(
        stamped,
        "{marker_name}'s cast trigger must resolve over {spell_name}"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    (runner, marker, spell, bears)
}

fn lilah_invoke_calamity_spell() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _p1_blue = add_lands(&mut scenario, P1, ManaColor::Blue, 4);
    let _p1_black = add_lands(&mut scenario, P1, ManaColor::Black, 2);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let lilah = scenario
        .add_creature(P0, "Lilah, Undefeated Slickshot", 2, 2)
        .from_oracle_text(LILAH_RUNTIME_TEXT)
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let helix = scenario.add_real_card(P0, "Lightning Helix", Zone::Hand, db);
    let _cancel = scenario.add_real_card(P1, "Cancel", Zone::Hand, db);
    let _doom_blade = scenario.add_real_card(P1, "Doom Blade", Zone::Hand, db);
    let invoke = scenario
        .add_spell_to_hand_from_oracle(P0, "Invoke Calamity", true, INVOKE_CALAMITY_TEXT)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&invoke].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: invoke,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Invoke Calamity");
    let mut window_open = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { .. },
                ..
            } => {
                window_open = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Invoke Calamity resolves");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Invoke Calamity's free casts");
            }
            other => panic!("unexpected waiting state while Invoke Calamity resolves: {other:?}"),
        }
    }
    assert!(
        window_open,
        "Invoke Calamity must open its free-cast window"
    );
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        unreachable!()
    };
    assert!(
        candidates.contains(&helix),
        "Lightning Helix must be offered: {candidates:?}"
    );
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(helix),
        })
        .expect("free-cast Lightning Helix from hand");
    let mut targeted = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bears)),
                    })
                    .expect("target P0's own creature with Lightning Helix");
                targeted = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the free cast finalizes");
            }
            other => panic!("unexpected waiting state before Lightning Helix targets: {other:?}"),
        }
    }
    assert!(targeted, "Lightning Helix must ask for its target");
    let mut stamped = false;
    for _ in 0..96 {
        let state = runner.state();
        if state.objects[&helix]
            .exile_from_stack_linked_source
            .is_some()
            && state.stack.len() == 1
            && state.stack[0].id == helix
        {
            stamped = true;
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward Lilah's trigger");
            }
            other => panic!("unexpected waiting state before Lilah's marker resolves: {other:?}"),
        }
    }
    assert!(
        stamped,
        "Lilah's cast trigger must resolve over Lightning Helix"
    );
    assert_eq!(runner.state().objects[&helix].zone, Zone::Stack);
    (runner, lilah, helix, bears)
}

fn plotted(runner: &GameRunner, card: ObjectId) -> bool {
    runner.state().objects[&card]
        .casting_permissions
        .iter()
        .any(|permission| matches!(permission, CastingPermission::Plotted { .. }))
}

#[test]
fn jetsam_countered_spell_with_rod_marker_does_not_link() {
    let (mut runner, rod, whispers, _) =
        jetsam_cast_p1_spell_with_marker("Rod of Absorption", "Whispers of the Muse");
    pass_priority_to(&mut runner, P1);
    let cancel = object_named(runner.state(), "Cancel");
    runner.cast(cancel).target_object(whispers).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&whispers].zone,
        Zone::Exile,
        "Jetsam's cast-this-way rider still exiles the countered spell"
    );
    assert!(
        !engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == whispers),
        "a countered Jetsam spell must not inherit Rod's link from the stale cast marker"
    );
    assert!(state.delayed_triggers.is_empty());
}

#[test]
fn jetsam_fizzled_spell_with_rod_marker_does_not_link() {
    let (mut runner, rod, bolt, bears) =
        jetsam_cast_p1_spell_with_marker("Rod of Absorption", "Lightning Bolt");
    pass_priority_to(&mut runner, P1);
    let doom_blade = object_named(runner.state(), "Doom Blade");
    runner.cast(doom_blade).target_object(bears).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&bolt].zone,
        Zone::Exile,
        "Jetsam's cast-this-way rider still exiles the fizzled spell"
    );
    assert!(
        !engine::game::players::linked_exile_cards_for_source(state, rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == bolt),
        "a fizzled Jetsam spell must not inherit Rod's link from the stale cast marker"
    );
}

#[test]
fn jetsam_countered_spell_with_feather_marker_does_not_arm_return() {
    let (mut runner, _feather, bolt, _) =
        jetsam_cast_p1_spell_with_marker("Feather, the Redeemed", "Lightning Bolt");
    assert!(runner.state().objects[&bolt]
        .exile_from_stack_rider
        .is_some());
    pass_priority_to(&mut runner, P1);
    let cancel = object_named(runner.state(), "Cancel");
    runner.cast(cancel).target_object(bolt).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&bolt].zone,
        Zone::Exile,
        "Jetsam's cast-this-way rider still exiles the countered spell"
    );
    assert!(
        state.delayed_triggers.is_empty(),
        "a countered Jetsam spell must not arm Feather's return from the stale cast marker"
    );
}

#[test]
fn jetsam_fizzled_spell_with_feather_marker_does_not_arm_return() {
    let (mut runner, _feather, bolt, bears) =
        jetsam_cast_p1_spell_with_marker("Feather, the Redeemed", "Lightning Bolt");
    assert!(runner.state().objects[&bolt]
        .exile_from_stack_rider
        .is_some());
    pass_priority_to(&mut runner, P1);
    let doom_blade = object_named(runner.state(), "Doom Blade");
    runner.cast(doom_blade).target_object(bears).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&bolt].zone,
        Zone::Exile,
        "Jetsam's cast-this-way rider still exiles the fizzled spell"
    );
    assert!(
        state.delayed_triggers.is_empty(),
        "a fizzled Jetsam spell must not arm Feather's return from the stale cast marker"
    );
}

#[test]
fn invoke_calamity_countered_spell_with_lilah_marker_is_not_plotted() {
    let (mut runner, _lilah, helix, _) = lilah_invoke_calamity_spell();
    assert!(runner.state().objects[&helix]
        .exile_from_stack_rider
        .is_some());
    pass_priority_to(&mut runner, P1);
    let cancel = object_named(runner.state(), "Cancel");
    runner.cast(cancel).target_object(helix).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&helix].zone,
        Zone::Exile,
        "Invoke Calamity's cast-this-way rider still exiles the countered spell"
    );
    assert!(
        !plotted(&runner, helix),
        "a countered cast-this-way spell must not become plotted from the stale Lilah marker"
    );
}

#[test]
fn invoke_calamity_fizzled_spell_with_lilah_marker_is_not_plotted() {
    let (mut runner, _lilah, helix, bears) = lilah_invoke_calamity_spell();
    assert!(runner.state().objects[&helix]
        .exile_from_stack_rider
        .is_some());
    pass_priority_to(&mut runner, P1);
    let doom_blade = object_named(runner.state(), "Doom Blade");
    runner.cast(doom_blade).target_object(bears).commit();
    drain_stack_to_priority(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&helix].zone,
        Zone::Exile,
        "Invoke Calamity's cast-this-way rider still exiles the fizzled spell"
    );
    assert!(
        !plotted(&runner, helix),
        "a fizzled cast-this-way spell must not become plotted from the stale Lilah marker"
    );
}

fn pass_to_post_marker_resolution_choice(
    runner: &mut GameRunner,
    spell: ObjectId,
) -> Vec<engine::types::game_state::ReplacementCandidateSummary> {
    let mut marked = false;
    for _ in 0..64 {
        let state = runner.state();
        if state.objects[&spell]
            .exile_from_stack_linked_source
            .is_some()
            && state.stack.len() == 1
            && state.stack[0].id == spell
        {
            marked = true;
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the cast trigger");
            }
            other => panic!("unexpected waiting state before marker resolves: {other:?}"),
        }
    }
    assert!(marked, "the exile marker must resolve over the spell");
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                candidate_count,
                candidates,
                ..
            } => {
                assert_eq!(
                    candidate_count, 2,
                    "the spell's own exile rule and the linked replacement must both be offered: {candidates:?}"
                );
                return candidates;
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the stack-exit choice");
            }
            other => panic!("unexpected waiting state before stack-exit choice: {other:?}"),
        }
    }
    panic!("stack-exit replacement choice not reached");
}

fn advance_through_combat_to_end_step(runner: &mut GameRunner) {
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
}

fn choose_rule_exile_or_linked_replacement(
    runner: &mut GameRunner,
    candidates: &[engine::types::game_state::ReplacementCandidateSummary],
    marker: ObjectId,
    choose_linked: bool,
) {
    let index = candidates
        .iter()
        .position(|candidate| (candidate.source_id == marker) == choose_linked)
        .unwrap_or_else(|| {
            panic!(
                "no candidate with linked={choose_linked}: {:?}",
                candidates
                    .iter()
                    .map(|candidate| (candidate.source_id, candidate.description.as_str()))
                    .collect::<Vec<_>>()
            )
        });
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the stack-exit replacement");
}

/// CR 702.88a + 614.1a + 616.1: a Rebound spell's own exile rule is a
/// self-scoped stack-exit replacement that competes with Feather's return
/// rider and Rod's linked exile; choosing the rule keeps the spell off
/// Feather/Rod, choosing the linked replacement arms/links it.
#[test]
fn feather_and_rod_rebound_exile_participates_in_stack_exit_choice() {
    let db = shared_db();
    for marker_name in ["Feather, the Redeemed", "Rod of Absorption"] {
        for choose_linked in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let _lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
            let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
            let marker = scenario.add_real_card(P0, marker_name, Zone::Battlefield, db);
            let bear = scenario.add_creature(P0, "Sturdy Bear", 3, 3).id();
            let spell = scenario.add_real_card(P0, "Distortion Strike", Zone::Hand, db);
            let mut runner = scenario.build();
            runner.cast(spell).target_object(bear).commit();
            let candidates = pass_to_post_marker_resolution_choice(&mut runner, spell);
            choose_rule_exile_or_linked_replacement(
                &mut runner,
                &candidates,
                marker,
                choose_linked,
            );
            assert_eq!(
                runner.state().objects[&spell].zone,
                Zone::Exile,
                "{marker_name} choose_linked={choose_linked}"
            );
            if marker_name == "Rod of Absorption" {
                let linked =
                    engine::game::players::linked_exile_cards_for_source(runner.state(), marker)
                        .iter()
                        .any(|snapshot| snapshot.exiled_id == spell);
                assert_eq!(
                    linked, choose_linked,
                    "only selecting Rod's own replacement may link the Rebound spell"
                );
                if choose_linked {
                    assert!(
                        runner.state().delayed_triggers.is_empty(),
                        "choosing Rod's replacement over Rebound must not arm Rebound's delayed trigger"
                    );
                } else {
                    assert_eq!(
                        runner.state().delayed_triggers.len(),
                        1,
                        "selecting Rebound's own replacement arms its delayed trigger"
                    );
                    assert_eq!(runner.state().delayed_triggers[0].source_id, spell);
                }
            } else {
                assert_eq!(
                    runner.state().delayed_triggers.len(),
                    1,
                    "Feather's return or Rebound's trigger, not both, follows the selected replacement"
                );
                assert_eq!(
                    runner.state().delayed_triggers[0].source_id,
                    if choose_linked { marker } else { spell },
                    "only the selected replacement owns its delayed consequence"
                );
                advance_through_combat_to_end_step(&mut runner);
                assert_eq!(
                    runner.state().objects[&spell].zone,
                    if choose_linked {
                        Zone::Hand
                    } else {
                        Zone::Exile
                    },
                    "Feather's return must fire only when her replacement was selected"
                );
            }
        }
    }
}

/// CR 716.3d + 614.1a + 616.1: an Adventure spell's own exile rule is a
/// self-scoped stack-exit replacement that competes with Feather's return
/// rider and Rod's linked exile; choosing the rule keeps the spell off
/// Feather/Rod, choosing the linked replacement arms/links it.
#[test]
fn feather_and_rod_adventure_exile_participates_in_stack_exit_choice() {
    let db = shared_db();
    for marker_name in ["Feather, the Redeemed", "Rod of Absorption"] {
        for choose_linked in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let _lands = add_lands(&mut scenario, P0, ManaColor::Red, 4);
            let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
            let marker = scenario.add_real_card(P0, marker_name, Zone::Battlefield, db);
            let bear = scenario.add_creature(P0, "Sturdy Bear", 3, 3).id();
            let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
            let mut runner = scenario.build();
            runner
                .cast(giant)
                .adventure_face(false)
                .target_object(bear)
                .commit();
            let candidates = pass_to_post_marker_resolution_choice(&mut runner, giant);
            choose_rule_exile_or_linked_replacement(
                &mut runner,
                &candidates,
                marker,
                choose_linked,
            );
            assert_eq!(
                runner.state().objects[&giant].zone,
                Zone::Exile,
                "{marker_name} choose_linked={choose_linked}"
            );
            assert_eq!(
                runner.state().objects[&giant].name,
                "Bonecrusher Giant",
                "the parked Adventure delivery must still restore the creature face"
            );
            let has_adventure_permission = runner.state().objects[&giant]
                .casting_permissions
                .iter()
                .any(|permission| matches!(permission, CastingPermission::AdventureCreature));
            assert_eq!(
                has_adventure_permission, !choose_linked,
                "only selecting the Adventure rule-exile replacement grants the Adventure creature permission"
            );
            if marker_name == "Rod of Absorption" {
                let linked =
                    engine::game::players::linked_exile_cards_for_source(runner.state(), marker)
                        .iter()
                        .any(|snapshot| snapshot.exiled_id == giant);
                assert_eq!(
                    linked, choose_linked,
                    "only selecting Rod's own replacement may link the Adventure spell"
                );
            } else {
                assert_eq!(
                    runner.state().delayed_triggers.len(),
                    if choose_linked { 1 } else { 0 },
                    "Feather's return is armed only when selected over the Adventure rule"
                );
                advance_through_combat_to_end_step(&mut runner);
                assert_eq!(
                    runner.state().objects[&giant].zone,
                    if choose_linked {
                        Zone::Hand
                    } else {
                        Zone::Exile
                    },
                    "Feather's return must fire only when her replacement was selected"
                );
            }
        }
    }
}

/// CR 702.88a + 702.27a + 616.1: Cast Through Time grants Whispers of the
/// Muse Rebound. Paying Buyback must offer both Rebound's own exile rule and
/// Buyback's return to hand; choosing the rule arms Rebound, choosing Hand
/// returns the card and arms no Rebound trigger.
#[test]
fn cast_through_time_buyback_offers_rebound_or_hand() {
    let db = shared_db();
    for choose_hand in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let _lands = add_lands(&mut scenario, P0, ManaColor::Blue, 12);
        let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
        let _cast_through_time =
            scenario.add_real_card(P0, "Cast Through Time", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(spell).accept_optional().commit();
        let mut events = Vec::new();
        let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
        let choice_events = choose_spell_exit_replacement(
            &mut runner,
            &candidates,
            if choose_hand {
                "return it to its owner's hand instead."
            } else {
                "(Rebound rule)."
            },
        );
        events.extend(choice_events);
        drain_to_empty_priority(&mut runner, &mut events);
        let state = runner.state();
        assert_eq!(
            state.objects[&spell].zone,
            if choose_hand { Zone::Hand } else { Zone::Exile },
            "choose_hand={choose_hand}"
        );
        if choose_hand {
            assert!(
                state.delayed_triggers.is_empty(),
                "choosing Buyback's Hand replacement must not arm Rebound"
            );
        } else {
            assert_eq!(
                state.delayed_triggers.len(),
                1,
                "choosing Rebound's rule must arm Rebound's delayed recast trigger"
            );
            assert_eq!(state.delayed_triggers[0].source_id, spell);
        }
    }
}

/// CR 702.88a + 614.1a + 616.1: Rebound's rule replacement and Invoke
/// Calamity's cast-granted exile rider are two distinct stack-exit choices on
/// the same spell. Choosing the Rebound rule arms the delayed recast trigger;
/// choosing the cast-granted rider leaves it unarmed.
#[test]
fn invoke_calamity_rebound_rule_and_cast_granted_exile_are_distinct() {
    let db = shared_db();
    for choose_rule in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
        let bear = scenario.add_creature(P0, "Sturdy Bear", 3, 3).id();
        let spell = scenario.add_real_card(P0, "Distortion Strike", Zone::Hand, db);
        let invoke = scenario
            .add_spell_to_hand_from_oracle(P0, "Invoke Calamity", true, INVOKE_CALAMITY_TEXT)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(
                ManaType::Colorless,
                ObjectId(0),
                false,
                vec![],
            )],
        );
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&invoke].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: invoke,
                card_id,
                targets: vec![],
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            })
            .expect("cast Invoke Calamity");
        let mut window_open = false;
        for _ in 0..64 {
            match runner.state().waiting_for.clone() {
                WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { .. },
                    ..
                } => {
                    window_open = true;
                    break;
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority while Invoke Calamity resolves");
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: true })
                        .expect("accept Invoke Calamity's free casts");
                }
                other => {
                    panic!("unexpected waiting state while Invoke Calamity resolves: {other:?}")
                }
            }
        }
        assert!(
            window_open,
            "Invoke Calamity must open its free-cast window"
        );
        runner
            .act(GameAction::FreeCastWindowChoice {
                selection: Some(spell),
            })
            .expect("free-cast Distortion Strike from hand");
        let mut ready_to_resolve = false;
        for _ in 0..64 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(bear)),
                        })
                        .expect("target Sturdy Bear with Distortion Strike");
                }
                WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { .. },
                    ..
                } => {
                    runner
                        .act(GameAction::FreeCastWindowChoice { selection: None })
                        .expect("decline any remaining free cast");
                }
                WaitingFor::Priority { .. }
                    if runner.state().objects[&invoke].zone == Zone::Exile
                        && runner.state().stack.len() == 1
                        && runner.state().stack[0].id == spell =>
                {
                    ready_to_resolve = true;
                    break;
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority after the free cast");
                }
                WaitingFor::OrderTriggers { .. } => {
                    drain_order_triggers_with_identity(runner.state_mut());
                }
                other => panic!("unexpected waiting state after the free cast: {other:?}"),
            }
        }
        assert!(
            ready_to_resolve,
            "Distortion Strike must be ready to resolve on the stack"
        );
        let candidates = loop {
            match runner.state().waiting_for.clone() {
                WaitingFor::ReplacementChoice {
                    candidate_count,
                    candidates,
                    ..
                } => {
                    assert_eq!(candidate_count, 2, "{candidates:?}");
                    break candidates;
                }
                WaitingFor::OrderTriggers { .. } => {
                    drain_order_triggers_with_identity(runner.state_mut());
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority toward the stack-exit choice");
                }
                other => panic!("unexpected waiting state before stack-exit choice: {other:?}"),
            }
        };
        let rule_index = candidates
            .iter()
            .position(|candidate| candidate.description.contains("Rebound rule"))
            .unwrap_or_else(|| {
                panic!(
                    "no Rebound rule candidate: {:?}",
                    candidates
                        .iter()
                        .map(|candidate| candidate.description.as_str())
                        .collect::<Vec<_>>()
                )
            });
        let cast_granted_index = candidates
            .iter()
            .position(|candidate| {
                !candidate.description.contains("Rebound rule")
                    && candidate
                        .description
                        .to_ascii_lowercase()
                        .ends_with("exile it instead.")
            })
            .unwrap_or_else(|| {
                panic!(
                    "no cast-granted exile candidate: {:?}",
                    candidates
                        .iter()
                        .map(|candidate| candidate.description.as_str())
                        .collect::<Vec<_>>()
                )
            });
        assert_ne!(rule_index, cast_granted_index);
        let index = if choose_rule {
            rule_index
        } else {
            cast_granted_index
        };
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the stack-exit exile replacement");
        let state = runner.state();
        assert_eq!(state.objects[&spell].zone, Zone::Exile);
        assert_eq!(
            state.delayed_triggers.len(),
            if choose_rule { 1 } else { 0 },
            "only selecting Rebound's own labeled rule replacement may arm Rebound"
        );
        if choose_rule {
            assert_eq!(state.delayed_triggers[0].source_id, spell);
        }
    }
}

/// CR 702.88a + CR 716.3d + CR 616.1e: Cast Through Time grants Stomp
/// (Bonecrusher Giant's Adventure) Rebound. Both the Adventure rule and the
/// Rebound rule are distinct stack-exit replacements with distinct follow-on
/// consequences: choosing the Adventure rule grants only the Adventure
/// creature cast permission, while choosing Rebound arms only its delayed
/// next-upkeep recast.
#[test]
fn cast_through_time_stomp_adventure_and_rebound_are_distinct_replacements() {
    let db = shared_db();
    for choose_adventure in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let _lands = add_lands(&mut scenario, P0, ManaColor::Red, 4);
        let _library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
        let _cast_through_time =
            scenario.add_real_card(P0, "Cast Through Time", Zone::Battlefield, db);
        let bear = scenario.add_creature(P0, "Sturdy Bear", 3, 3).id();
        let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
        let mut runner = scenario.build();
        runner
            .cast(giant)
            .adventure_face(false)
            .target_object(bear)
            .commit();
        let mut events = Vec::new();
        let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 2);
        let labels: Vec<_> = candidates
            .iter()
            .map(|candidate| candidate.description.as_str())
            .collect();
        assert!(
            labels
                .iter()
                .any(|label| label.ends_with("(Adventure rule).")),
            "the Adventure rule must be its own candidate: {labels:?}"
        );
        assert!(
            labels
                .iter()
                .any(|label| label.ends_with("(Rebound rule).")),
            "the Rebound rule must be its own candidate: {labels:?}"
        );
        let chosen = if choose_adventure {
            "(Adventure rule)."
        } else {
            "(Rebound rule)."
        };
        let choice_events = choose_spell_exit_replacement(&mut runner, &candidates, chosen);
        events.extend(choice_events);
        drain_to_empty_priority(&mut runner, &mut events);
        let state = runner.state();
        assert_eq!(
            state.objects[&giant].zone,
            Zone::Exile,
            "choose_adventure={choose_adventure}"
        );
        assert_eq!(
            state.objects[&giant].name, "Bonecrusher Giant",
            "the Adventure spell restores its creature face after leaving the stack"
        );
        let has_adventure_permission = state.objects[&giant]
            .casting_permissions
            .iter()
            .any(|permission| matches!(permission, CastingPermission::AdventureCreature));
        assert_eq!(
            has_adventure_permission,
            choose_adventure,
            "choosing {} must {} grant the Adventure creature permission",
            chosen,
            if choose_adventure { "" } else { "not" }
        );
        let rebound_triggers = state
            .delayed_triggers
            .iter()
            .filter(|trigger| trigger.source_id == giant)
            .count();
        assert_eq!(
            rebound_triggers,
            usize::from(!choose_adventure),
            "choosing {} must {} arm Rebound",
            chosen,
            if choose_adventure { "not" } else { "" }
        );
    }
}

/// CR 702.192a: Paradigm's second printed spell ability, "Exile this spell",
/// resolves through the spell-ability instruction path. Rest in Peace replaces
/// only graveyard moves, so it must not open a replacement question for the
/// first resolution of Decorum Dissertation.
#[test]
fn paradigm_explicit_exile_with_rest_in_peace_asks_no_replacement_question() {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _lands = add_lands(&mut scenario, P0, ManaColor::Black, 10);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island"; 10], db);
    let _p1_library = add_library_cards(&mut scenario, P1, &["Island"; 10], db);
    let _rest_in_peace = scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Decorum Dissertation", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Decorum Dissertation", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    for (index, cast_spell) in [spell, second].into_iter().enumerate() {
        runner.cast(cast_spell).target_player(P1).commit();
        for _ in 0..16 {
            if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                && runner.state().stack.is_empty()
            {
                break;
            }
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    let result = runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority while Decorum Dissertation resolves");
                    events.extend(result.events);
                }
                other => panic!(
                    "Rest in Peace must not open a replacement question for Paradigm's explicit exile ({index}): {other:?}"
                ),
            }
        }
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().objects[&cast_spell].zone,
            Zone::Exile,
            "Paradigm's explicit exile instruction moves the spell to exile ({index})"
        );
    }
    assert_eq!(
        runner
            .state()
            .paradigm_primed
            .iter()
            .filter(|prime| {
                prime.player == P0 && prime.card_name.eq_ignore_ascii_case("Decorum Dissertation")
            })
            .count(),
        1,
        "only the first resolution primes the Paradigm delayed trigger"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ReplacementApplied { source_id, .. }
                if *source_id == spell || *source_id == second
        )),
        "the explicit exile is not a replacement effect"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: engine::types::ability::EffectKind::ChangeZone,
                source_id,
                ..
            } if *source_id == spell
        )),
        "the explicit exile resolves through the spell-ability effect path"
    );
}

/// CR 616.1e + CR 616.1f + CR 607.2b + CR 603.7a + CR 702.88a: controlling both
/// Rod of Absorption and Feather, the Redeemed while casting Ephemerate from
/// hand targeting Feather presents three distinct stack-exit replacements (Rod,
/// Feather, Rebound) in both trigger-resolution orders, and selecting each
/// applies only the consequence owned by that replacement.
#[test]
fn rod_feather_and_ephemerate_rebound_preserve_each_linked_replacement() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Choice {
        Rod,
        Feather,
        Rebound,
    }

    let db = shared_db();
    for feather_resolves_first in [true, false] {
        for choice in [Choice::Rod, Choice::Feather, Choice::Rebound] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let _lands = add_lands(&mut scenario, P0, ManaColor::White, 4);
            let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
            let _p1_library = add_library_cards(&mut scenario, P1, &["Island", "Island"], db);
            let rod = scenario.add_real_card(P0, "Rod of Absorption", Zone::Battlefield, db);
            let feather =
                scenario.add_real_card(P0, "Feather, the Redeemed", Zone::Battlefield, db);
            let ephemerate = scenario.add_real_card(P0, "Ephemerate", Zone::Hand, db);
            let mut runner = scenario.build();

            let card_id = runner.state().objects[&ephemerate].card_id;
            runner
                .act(GameAction::CastSpell {
                    object_id: ephemerate,
                    card_id,
                    targets: vec![],
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                })
                .expect("cast Ephemerate");

            // Both cast triggers (Rod + Feather) fire on P0's Ephemerate; order
            // them explicitly so both trigger-resolution orders are exercised.
            // Remember stack is LIFO: the last trigger in `order` resolves first.
            let mut saw_trigger_order = false;
            let mut events = Vec::new();
            let candidates = loop {
                match runner.state().waiting_for.clone() {
                    WaitingFor::TargetSelection { .. } => {
                        let result = runner
                            .act(GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(feather)),
                            })
                            .expect("target Feather with Ephemerate");
                        events.extend(result.events);
                    }
                    WaitingFor::ManaPayment { .. } => {
                        let result = runner
                            .act(GameAction::PassPriority)
                            .expect("pay Ephemerate mana");
                        events.extend(result.events);
                    }
                    WaitingFor::OrderTriggers { triggers, .. } => {
                        assert_eq!(
                            triggers.len(),
                            2,
                            "both Rod and Feather must trigger on Ephemerate: {triggers:?}"
                        );
                        let feather_idx = triggers
                            .iter()
                            .position(|t| t.source_id == feather)
                            .expect("Feather trigger must be present");
                        let rod_idx = triggers
                            .iter()
                            .position(|t| t.source_id == rod)
                            .expect("Rod trigger must be present");
                        let order = if feather_resolves_first {
                            vec![rod_idx, feather_idx]
                        } else {
                            vec![feather_idx, rod_idx]
                        };
                        let result = runner
                            .act(GameAction::OrderTriggers { order })
                            .expect("order Rod and Feather cast triggers");
                        events.extend(result.events);
                        saw_trigger_order = true;
                    }
                    WaitingFor::ReplacementChoice {
                        candidates,
                        candidate_count,
                        ..
                    } => {
                        assert_eq!(
                            candidate_count, 3,
                            "Rod, Feather, and Rebound must all appear as distinct candidates \
                             (feather_resolves_first={feather_resolves_first}, choice={choice:?}): \
                             {candidates:?}"
                        );
                        break candidates;
                    }
                    WaitingFor::Priority { .. } => {
                        let result = runner
                            .act(GameAction::PassPriority)
                            .expect("pass priority toward Ephemerate's stack-exit choice");
                        events.extend(result.events);
                    }
                    other => panic!(
                        "unexpected waiting state before stack-exit choice \
                         (feather_resolves_first={feather_resolves_first}, choice={choice:?}): \
                         {other:?}"
                    ),
                }
            };
            assert!(
                saw_trigger_order,
                "Rod and Feather triggers must both fire simultaneously"
            );

            let rod_idx = candidates
                .iter()
                .position(|c| c.source_id == rod && c.source_name == "Rod of Absorption")
                .unwrap_or_else(|| panic!("Rod candidate missing: {candidates:?}"));
            let feather_idx = candidates
                .iter()
                .position(|c| c.source_id == feather && c.source_name == "Feather, the Redeemed")
                .unwrap_or_else(|| panic!("Feather candidate missing: {candidates:?}"));
            let rebound_idx = candidates
                .iter()
                .position(|c| c.description.ends_with("(Rebound rule)."))
                .unwrap_or_else(|| panic!("Rebound candidate missing: {candidates:?}"));
            assert_ne!(rod_idx, feather_idx);
            assert_ne!(rod_idx, rebound_idx);
            assert_ne!(feather_idx, rebound_idx);

            let selected_idx = match choice {
                Choice::Rod => rod_idx,
                Choice::Feather => feather_idx,
                Choice::Rebound => rebound_idx,
            };
            let result = runner
                .act(GameAction::ChooseReplacement {
                    index: selected_idx,
                })
                .expect("select stack-exit replacement");
            events.extend(result.events);
            drain_to_empty_priority(&mut runner, &mut events);

            let state = runner.state();
            assert_eq!(
                state.objects[&ephemerate].zone,
                Zone::Exile,
                "Ephemerate must end in Exile (feather_resolves_first={feather_resolves_first}, \
                 choice={choice:?})"
            );
            let linked_to_rod = engine::game::players::linked_exile_cards_for_source(state, rod)
                .iter()
                .any(|snapshot| snapshot.exiled_id == ephemerate);
            assert_eq!(
                linked_to_rod,
                choice == Choice::Rod,
                "only Rod's replacement may link Ephemerate to Rod \
                 (feather_resolves_first={feather_resolves_first}, choice={choice:?})"
            );
            let rebound_triggers = state
                .delayed_triggers
                .iter()
                .filter(|trigger| trigger.source_id == ephemerate)
                .count();
            assert_eq!(
                rebound_triggers,
                usize::from(choice == Choice::Rebound),
                "only Rebound's replacement may arm Rebound \
                 (feather_resolves_first={feather_resolves_first}, choice={choice:?})"
            );
            let feather_triggers = state
                .delayed_triggers
                .iter()
                .filter(|trigger| trigger.source_id == feather)
                .count();
            assert_eq!(
                feather_triggers,
                usize::from(choice == Choice::Feather),
                "only Feather's replacement may arm Feather's end-step return \
                 (feather_resolves_first={feather_resolves_first}, choice={choice:?})"
            );

            // Feather was flickered by Ephemerate (summoning sick), so P0 has
            // no eligible attackers; advance directly to this turn's end step.
            runner.advance_to_end_step();
            runner.advance_until_stack_empty();
            assert_eq!(
                runner.state().objects[&ephemerate].zone,
                if choice == Choice::Feather {
                    Zone::Hand
                } else {
                    Zone::Exile
                },
                "Ephemerate must return to hand at end step iff Feather was chosen \
                 (feather_resolves_first={feather_resolves_first}, choice={choice:?})"
            );
        }
    }
}

/// Build the real public-action board where P0 controls Rod of Absorption and
/// Feather, the Redeemed, casts Ephemerate from hand targeting Feather, and
/// stops either before either trigger resolves (`resolve_triggers == false`) or
/// right after both triggers have resolved in the chosen order, while
/// Ephemerate is still on the stack.
fn rod_feather_ephemerate_mid_stack(
    feather_resolves_first: bool,
    resolve_triggers: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _lands = add_lands(&mut scenario, P0, ManaColor::White, 4);
    let _p0_library = add_library_cards(&mut scenario, P0, &["Island", "Island"], db);
    let _p1_library = add_library_cards(&mut scenario, P1, &["Island", "Island"], db);
    let rod = scenario.add_real_card(P0, "Rod of Absorption", Zone::Battlefield, db);
    let feather = scenario.add_real_card(P0, "Feather, the Redeemed", Zone::Battlefield, db);
    let ephemerate = scenario.add_real_card(P0, "Ephemerate", Zone::Hand, db);
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&ephemerate].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: ephemerate,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Ephemerate");

    loop {
        let state = runner.state();
        if !resolve_triggers
            && state.stack.len() == 3
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        if resolve_triggers
            && state.stack.len() == 1
            && state.stack[0].id == ephemerate
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match state.waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(feather)),
                    })
                    .expect("target Feather");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay Ephemerate mana");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let feather_idx = triggers
                    .iter()
                    .position(|t| t.source_id == feather)
                    .expect("Feather trigger");
                let rod_idx = triggers
                    .iter()
                    .position(|t| t.source_id == rod)
                    .expect("Rod trigger");
                let order = if feather_resolves_first {
                    vec![rod_idx, feather_idx]
                } else {
                    vec![feather_idx, rod_idx]
                };
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order Rod and Feather triggers");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward mid-stack save point");
            }
            other => panic!("unexpected waiting state before mid-stack save: {other:?}"),
        }
    }
    (runner, rod, feather, ephemerate)
}

/// CR 616.1e + CR 607.2b + CR 603.7a: in released v0.154.0 (resolution wire
/// v36), resolving Feather's trigger before Rod's stored Rod as the last
/// `exile_from_stack_linked_source` (`exile_resolving_spell.rs:67`) while
/// retaining Feather's `exile_from_stack_rider` (`exile_resolving_spell.rs:74`).
/// Using frozen saves captured directly from the released v0.154.0 writer
/// (`ur_sphinx_v0_154_rod_feather.provenance`), every restore boundary
/// (`PersistedGameState` envelope, `ResolutionStateWire`, `PersistedGameState::Raw`,
/// and bare `GameState`) must explicitly refuse the post-trigger collapsed save
/// with `RESTORE_INCOMPATIBLE_STACK_EXIT_EXILE` while still admitting the
/// pre-trigger compatibility control captured from the same v0.154.0 game and
/// playing it to all three independent CR 616.1e choices.
#[test]
fn legacy_collapsed_rod_feather_save_is_refused_at_every_restore_boundary() {
    use engine::types::game_state::{GameState, PersistedGameState, LEGACY_STACK_EXIT_EXILE_ERROR};
    use engine::types::resolution::ResolutionStateWire;

    const FROZEN_V0_154_PRE_TRIGGERS: &str =
        include_str!("../fixtures/ur_sphinx_v0_154_rod_feather_pre_triggers.json");
    const FROZEN_V0_154_COLLAPSED: &str =
        include_str!("../fixtures/ur_sphinx_v0_154_rod_feather_collapsed.json");

    let restore_persisted_str = |raw_json: &str| -> Result<GameState, String> {
        let persisted: PersistedGameState =
            serde_json::from_str(raw_json).map_err(|error| error.to_string())?;
        persisted
            .into_game_state()
            .map_err(|error| format!("{error:?}"))
    };
    let restore_persisted_val = |value: serde_json::Value| -> Result<GameState, String> {
        let persisted: PersistedGameState =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        persisted
            .into_game_state()
            .map_err(|error| format!("{error:?}"))
    };

    // Reach guards on the frozen v0.154.0 pre-trigger compatibility control.
    let pre_json: serde_json::Value =
        serde_json::from_str(FROZEN_V0_154_PRE_TRIGGERS).expect("parse frozen pre-trigger JSON");
    let pre_state = pre_json["state"].clone();
    assert_eq!(pre_state["resolution_state_version"], 36);
    assert_eq!(
        pre_state["stack"].as_array().map(Vec::len),
        Some(3),
        "reach guard: frozen v0.154.0 pre-trigger save has Ephemerate + both triggers on stack"
    );
    let pre_ephemerate = &pre_state["objects"]["11"];
    assert_eq!(pre_ephemerate["name"], "Ephemerate");
    assert!(
        pre_ephemerate["exile_from_stack_linked_source"].is_null(),
        "reach guard: pre-trigger v0.154.0 save has no linked source"
    );
    assert!(
        pre_ephemerate["exile_from_stack_rider"].is_null(),
        "reach guard: pre-trigger v0.154.0 save has no rider"
    );
    assert!(
        pre_ephemerate.get("exile_from_stack_effects").is_none(),
        "reach guard: v0.154.0 writer did not emit exile_from_stack_effects"
    );

    // Positive compatibility control: unmodified frozen v0.154.0 pre-trigger save
    // restores cleanly across every decode boundary and plays out to all three
    // independent stack-exit choices on the current engine.
    let restored_pre = restore_persisted_str(FROZEN_V0_154_PRE_TRIGGERS)
        .expect("frozen v0.154.0 pre-trigger save must restore via PersistedGameState");
    serde_json::from_value::<ResolutionStateWire>(pre_state.clone())
        .expect("frozen v0.154.0 pre-trigger inner state must restore via ResolutionStateWire");
    restore_persisted_val(pre_state.clone())
        .expect("frozen v0.154.0 pre-trigger inner state must restore via PersistedGameState::Raw");
    serde_json::from_value::<GameState>(pre_state)
        .expect("frozen v0.154.0 pre-trigger inner state must restore via bare GameState");

    let rod = ObjectId(9);
    let feather = ObjectId(10);
    let ephemerate = ObjectId(11);
    let mut pre_runner = GameRunner::from_state(restored_pre);
    let mut pre_events = Vec::new();
    let candidates = pass_to_spell_exit_replacement_choice(&mut pre_runner, &mut pre_events, 3);
    let rod_idx = candidates
        .iter()
        .position(|c| c.source_id == rod && c.source_name == "Rod of Absorption")
        .unwrap_or_else(|| panic!("restored pre-trigger save missing Rod choice: {candidates:?}"));
    assert!(
        candidates
            .iter()
            .any(|c| c.source_id == feather && c.source_name == "Feather, the Redeemed"),
        "restored pre-trigger save missing Feather choice: {candidates:?}"
    );
    assert!(
        candidates
            .iter()
            .any(|c| c.description.ends_with("(Rebound rule).")),
        "restored pre-trigger save missing Rebound choice: {candidates:?}"
    );
    let result = pre_runner
        .act(GameAction::ChooseReplacement { index: rod_idx })
        .expect("choose Rod after restoring pre-trigger v0.154.0 save");
    pre_events.extend(result.events);
    drain_to_empty_priority(&mut pre_runner, &mut pre_events);
    assert!(
        engine::game::players::linked_exile_cards_for_source(pre_runner.state(), rod)
            .iter()
            .any(|snapshot| snapshot.exiled_id == ephemerate),
        "choosing Rod links Ephemerate to Rod"
    );
    assert!(
        pre_runner
            .state()
            .delayed_triggers
            .iter()
            .all(|trigger| trigger.source_id != feather),
        "choosing Rod must not arm Feather's delayed return trigger"
    );

    // Reach guards on the frozen v0.154.0 collapsed post-trigger save:
    // Feather resolved first, Rod resolved second, leaving Rod as the sole
    // linked source while retaining Feather's return rider.
    let collapsed_json: serde_json::Value =
        serde_json::from_str(FROZEN_V0_154_COLLAPSED).expect("parse frozen collapsed JSON");
    let collapsed_state = collapsed_json["state"].clone();
    assert_eq!(collapsed_state["resolution_state_version"], 36);
    assert_eq!(
        collapsed_state["stack"].as_array().map(Vec::len),
        Some(1),
        "reach guard: frozen v0.154.0 collapsed save has only Ephemerate left on stack"
    );
    let collapsed_ephemerate = &collapsed_state["objects"]["11"];
    assert_eq!(collapsed_ephemerate["name"], "Ephemerate");
    assert_eq!(
        collapsed_ephemerate["exile_from_stack_linked_source"],
        serde_json::json!({ "object_id": 9, "incarnation": 1 }),
        "reach guard: v0.154.0 overwrote exile_from_stack_linked_source with Rod"
    );
    assert!(
        !collapsed_ephemerate["exile_from_stack_rider"].is_null(),
        "reach guard: v0.154.0 retained Feather's exile_from_stack_rider"
    );
    assert!(
        collapsed_ephemerate
            .get("exile_from_stack_effects")
            .is_none(),
        "reach guard: v0.154.0 writer did not emit exile_from_stack_effects"
    );

    // Every restore boundary must explicitly refuse the frozen v0.154.0
    // collapsed save with RESTORE_INCOMPATIBLE_STACK_EXIT_EXILE.
    let err_trusted = restore_persisted_str(FROZEN_V0_154_COLLAPSED)
        .expect_err("frozen v0.154.0 collapsed save must be refused via PersistedGameState");
    assert!(
        err_trusted.contains(LEGACY_STACK_EXIT_EXILE_ERROR),
        "unexpected PersistedGameState error for frozen v0.154.0 save: {err_trusted}"
    );

    let err_wire = match serde_json::from_value::<ResolutionStateWire>(collapsed_state.clone()) {
        Err(err) => err,
        Ok(_) => {
            panic!("frozen v0.154.0 collapsed state must be refused via ResolutionStateWire")
        }
    };
    assert!(
        err_wire.to_string().contains(LEGACY_STACK_EXIT_EXILE_ERROR),
        "unexpected ResolutionStateWire error for frozen v0.154.0 save: {err_wire}"
    );

    let err_raw = restore_persisted_val(collapsed_state.clone())
        .expect_err("frozen v0.154.0 collapsed state must be refused via PersistedGameState::Raw");
    assert!(
        err_raw.contains(LEGACY_STACK_EXIT_EXILE_ERROR),
        "unexpected Raw error for frozen v0.154.0 save: {err_raw}"
    );

    let err_plain = serde_json::from_value::<GameState>(collapsed_state)
        .expect_err("frozen v0.154.0 collapsed state must be refused via bare GameState");
    assert!(
        err_plain
            .to_string()
            .contains(LEGACY_STACK_EXIT_EXILE_ERROR),
        "unexpected bare GameState error for frozen v0.154.0 save: {err_plain}"
    );
}

/// CR 616.1e + CR 607.2b + CR 603.7a + CR 702.88a: a current-format v38 save
/// taken after both Rod of Absorption and Feather, the Redeemed triggers have
/// resolved restores cleanly across `PersistedGameState::Raw`,
/// `TrustedEnvelope`, and bare `GameState` boundaries and offers all three
/// independent choices (Rod, Feather, Rebound), each applying only its own
/// consequence.
#[test]
fn current_v38_rod_feather_save_after_both_triggers_restores_all_three_choices() {
    use engine::types::game_state::{GameState, PersistedGameState};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Choice {
        Rod,
        Feather,
        Rebound,
    }

    let (saved_runner, rod, feather, ephemerate) = rod_feather_ephemerate_mid_stack(true, true);
    let saved_state = saved_runner.state().clone();
    let raw = serde_json::to_value(PersistedGameState::Raw(Box::new(saved_state.clone())))
        .expect("serialize Raw");
    let trusted = serde_json::to_value(PersistedGameState::capture(saved_state.clone()))
        .expect("serialize TrustedEnvelope");
    let plain = serde_json::to_value(&saved_state).expect("serialize current bare GameState");

    let forms: [(&str, Choice, GameState); 3] = [
        (
            "Raw",
            Choice::Rod,
            serde_json::from_value::<PersistedGameState>(raw)
                .expect("decode Raw")
                .into_game_state()
                .expect("restore Raw"),
        ),
        (
            "TrustedEnvelope",
            Choice::Feather,
            serde_json::from_value::<PersistedGameState>(trusted)
                .expect("decode TrustedEnvelope")
                .into_game_state()
                .expect("restore TrustedEnvelope"),
        ),
        (
            "plain",
            Choice::Rebound,
            serde_json::from_value::<GameState>(plain).expect("restore bare GameState"),
        ),
    ];

    for (form, choice, restored) in forms {
        let mut runner = GameRunner::from_state(restored);
        let mut events = Vec::new();
        let candidates = pass_to_spell_exit_replacement_choice(&mut runner, &mut events, 3);
        let rod_idx = candidates
            .iter()
            .position(|c| c.source_id == rod && c.source_name == "Rod of Absorption")
            .unwrap_or_else(|| panic!("{form}: Rod candidate missing: {candidates:?}"));
        let feather_idx = candidates
            .iter()
            .position(|c| c.source_id == feather && c.source_name == "Feather, the Redeemed")
            .unwrap_or_else(|| panic!("{form}: Feather candidate missing: {candidates:?}"));
        let rebound_idx = candidates
            .iter()
            .position(|c| c.description.ends_with("(Rebound rule)."))
            .unwrap_or_else(|| panic!("{form}: Rebound candidate missing: {candidates:?}"));

        let selected = match choice {
            Choice::Rod => rod_idx,
            Choice::Feather => feather_idx,
            Choice::Rebound => rebound_idx,
        };
        let result = runner
            .act(GameAction::ChooseReplacement { index: selected })
            .expect("select stack-exit replacement after restore");
        events.extend(result.events);
        drain_to_empty_priority(&mut runner, &mut events);

        let linked_to_rod =
            engine::game::players::linked_exile_cards_for_source(runner.state(), rod)
                .iter()
                .any(|snapshot| snapshot.exiled_id == ephemerate);
        assert_eq!(
            linked_to_rod,
            choice == Choice::Rod,
            "{form}: Rod link must belong only to Rod ({choice:?})"
        );
        let rebound_triggers = runner
            .state()
            .delayed_triggers
            .iter()
            .filter(|trigger| trigger.source_id == ephemerate)
            .count();
        assert_eq!(
            rebound_triggers,
            usize::from(choice == Choice::Rebound),
            "{form}: Rebound trigger must belong only to Rebound ({choice:?})"
        );
        let feather_triggers = runner
            .state()
            .delayed_triggers
            .iter()
            .filter(|trigger| trigger.source_id == feather)
            .count();
        assert_eq!(
            feather_triggers,
            usize::from(choice == Choice::Feather),
            "{form}: Feather return trigger must belong only to Feather ({choice:?})"
        );

        runner.advance_to_end_step();
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&ephemerate].zone,
            if choice == Choice::Feather {
                Zone::Hand
            } else {
                Zone::Exile
            },
            "{form}: Ephemerate returns to hand at end step iff Feather was chosen ({choice:?})"
        );
    }
}
