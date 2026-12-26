//! Sanctum Lurker (Reality Fracture) — CR 704.5i zero-loyalty exemption and
//! the granted "[+2]: This planeswalker deals 1 damage to each opponent and
//! you gain 1 life." loyalty ability.
//!
//! Oracle text (MTGJSON): "When this creature enters, empower Jace 1.
//! Planeswalkers you control aren't put into their owners' graveyards for
//! having 0 loyalty.
//! Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to
//! each opponent and you gain 1 life.\""

use engine::game::effects::sacrifice::resolve as resolve_sacrifice;
use engine::game::engine::EngineError;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, Effect, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SANCTUM_LURKER_ORACLE: &str = "When this creature enters, empower Jace 1.\n\
Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.\n\
Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to each opponent and you gain 1 life.\"";

// Oracle text (verbatim, MTGJSON 5.3.0+20261217): The Theorist, Jace Beleren.
// The two negative loyalty costs use the printed brackets and U+2212 minus sign.
const THEORIST_ORACLE: &str = "At the beginning of each opponent's draw step, you draw a card.\n\
[+1]: Create a 1/1 blue Illusion creature token.\n\
[\u{2212}2]: For each opponent, return up to one target artifact or creature that player controls to its owner's hand.\n\
[\u{2212}6]: Draw three cards. Then put X +1/+1 counters on each creature you control, where X is the number of cards in your hand.";

// Oracle text (verbatim, MTGJSON 5.3.0+20261217).
const NADIER_S_NIGHTBLADE_ORACLE: &str =
    "Whenever a token you control leaves the battlefield, each opponent loses 1 life and you gain 1 life.";
const BLASPHEMOUS_ACT_ORACLE: &str =
    "This spell costs {1} less to cast for each creature on the battlefield.\n\
Blasphemous Act deals 13 damage to each creature.";
const MURDER_ORACLE: &str = "Destroy target creature.";

// Four-seat Two-Headed Giant seating: Team A = P0+P1, Team B = P2+P3
// (CR 102.3 + CR 810.1; 2HG seats share a team life total per CR 810.4).
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

// Note: the Jace token created by Sanctum Lurker's "empower Jace 1" does not
// use printed Jace Beleren Oracle text. Its loyalty abilities come from the
// engine registry `jace_token_abilities` in `game/effects/token.rs`:
// `[−1]: Surveil 1.` and `[−3]: Draw a card.` (CR 701.71a), with Sanctum
// Lurker's granted `[+2]: This planeswalker deals 1 damage to each opponent and
// you gain 1 life.` appended by its static ability.

/// The granted loyalty ability is the planeswalker's only +2 loyalty ability
/// in these fixtures (The Theorist's own costs are +1, −2, and −6).
fn granted_plus_two_ability_index(state: &GameState, planeswalker: ObjectId) -> usize {
    state.objects[&planeswalker]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: 2 })))
        .expect("Sanctum Lurker must grant a +2 loyalty ability")
}

/// Locate a planeswalker's loyalty ability by its printed loyalty cost
/// (positive for `[+N]`, negative for `[−N]`) instead of a hard-coded index;
/// the Jace token's `[−1]`/`[−3]` abilities come from the engine registry and
/// its granted `[+2]` ability is appended by Sanctum Lurker.
fn jace_loyalty_ability_index(state: &GameState, planeswalker: ObjectId, amount: i32) -> usize {
    state.objects[&planeswalker]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost,
                Some(AbilityCost::Loyalty { amount: cost }) if cost == amount
            )
        })
        .unwrap_or_else(|| {
            panic!("planeswalker {planeswalker:?} must have a loyalty ability costing {amount:+}")
        })
}

/// The Jace planeswalker token created by Sanctum Lurker's enters trigger.
fn find_jace_token(state: &GameState) -> ObjectId {
    state
        .objects
        .values()
        .find(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Jace")
        })
        .map(|obj| obj.id)
        .expect("Sanctum Lurker's enters trigger must create a Jace planeswalker token")
}

/// Advance through the opponent's turn to P0's next precombat main phase
/// (two turns later), passing priority and declaring no attackers or blockers.
fn advance_to_next_p0_main(runner: &mut GameRunner) {
    let start_turn = runner.state().turn_number;
    for _ in 0..600 {
        let state = runner.state();
        if state.turn_number >= start_turn + 2
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            assert_eq!(
                state.turn_number,
                start_turn + 2,
                "turn advance must land on P0's next precombat main"
            );
            assert!(
                state.stack.is_empty(),
                "stack must be empty at P0's next precombat main"
            );
            assert_eq!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 },
                "P0 must hold priority at the next precombat main"
            );
            return;
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => {
                panic!("unexpected prompt {other:?} while advancing to P0's next precombat main")
            }
        };
        runner
            .act(action)
            .expect("turn advance action must be accepted");
    }
    panic!("did not reach P0's next precombat main within 600 actions");
}

/// Battlefield-origin `ZoneChanged` events for `id`: `(event_index, to, co_departed)`.
fn battlefield_departures(events: &[GameEvent], id: ObjectId) -> Vec<(usize, Zone, Vec<ObjectId>)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to,
                record,
            } if *object_id == id => Some((index, *to, record.co_departed.clone())),
            _ => None,
        })
        .collect()
}

/// CR 704.5i: A planeswalker you control with 0 loyalty stays on the
/// battlefield while you control Sanctum Lurker, and its granted [+2] ability
/// can be activated: loyalty rises 0 -> 2, each opponent loses 1 life, and you
/// gain 1 life.
#[test]
fn sanctum_lurker_exempts_zero_loyalty_planeswalker_and_grants_plus_two_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lurker = scenario
        .add_creature_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .id();
    let theorist = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(
        runner.state().objects[&theorist].zone,
        Zone::Battlefield,
        "CR 704.5i: Sanctum Lurker must keep a controlled 0-loyalty planeswalker alive"
    );
    assert_eq!(
        runner.state().objects[&theorist].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(runner.state().objects[&lurker].zone, Zone::Battlefield);

    let ability_index = granted_plus_two_ability_index(runner.state(), theorist);
    let outcome = runner.activate(theorist, ability_index).resolve();

    assert_eq!(
        outcome.state().objects[&theorist].zone,
        Zone::Battlefield,
        "the planeswalker remains on the battlefield after adding loyalty"
    );
    assert_eq!(
        outcome.state().objects[&theorist].loyalty(Reader::Outside),
        Some(2),
        "[+2] must add two loyalty counters"
    );
    assert_eq!(
        outcome.state().players[1].life,
        19,
        "the granted ability must deal 1 damage to each opponent"
    );
    assert_eq!(
        outcome.state().players[0].life,
        21,
        "the granted ability must make you gain 1 life"
    );
}

/// CR 704.5i + CR 109.5: the exemption is scoped to planeswalkers controlled
/// by Sanctum Lurker's controller. An opponent's Sanctum Lurker does not save
/// your 0-loyalty planeswalker, while it does save theirs.
#[test]
fn sanctum_lurker_zero_loyalty_exemption_is_controller_scoped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P1, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"]);
    let own_walker = scenario
        .add_planeswalker_from_oracle(P1, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();
    let opposing_walker = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(
        runner.state().objects[&own_walker].zone,
        Zone::Battlefield,
        "P1's planeswalker is protected by P1's Sanctum Lurker"
    );
    assert_eq!(
        runner.state().objects[&opposing_walker].zone,
        Zone::Graveyard,
        "P0's planeswalker is not protected by P1's Sanctum Lurker"
    );
}

/// CR 704.5i: the exemption is not a lasting marker; once Sanctum Lurker
/// leaves the battlefield, the next state-based action check puts a
/// 0-loyalty planeswalker into its owner's graveyard.
#[test]
fn sanctum_lurker_leaving_ends_zero_loyalty_exemption() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lurker = scenario
        .add_creature_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .id();
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&walker].zone, Zone::Battlefield);

    let sacrifice = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::SpecificObject { id: lurker },
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        },
        vec![TargetRef::Object(lurker)],
        lurker,
        P0,
    );
    let mut sacrifice_events = Vec::new();
    resolve_sacrifice(runner.state_mut(), &sacrifice, &mut sacrifice_events)
        .expect("Sanctum Lurker can be sacrificed");
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(runner.state().objects[&lurker].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&walker].zone,
        Zone::Graveyard,
        "CR 704.5i: without Sanctum Lurker's static, the 0-loyalty planeswalker dies"
    );
}

/// CR 704.5i + CR 606.3: production cast path — casting Sanctum Lurker
/// triggers "empower Jace 1", creating a 1-loyalty Jace token with the
/// registry `[−1]`/`[−3]` loyalty abilities plus the granted `[+2]` ability.
/// Activating `[−1]` brings Jace to 0 loyalty and Lurker keeps it alive; a
/// second loyalty activation that turn is refused (CR 606.3); on a later turn
/// the granted `[+2]` raises loyalty, deals exactly 1 damage to the opponent
/// and gains 1 life; later `−1` activations return Jace to 0; removing Lurker
/// with Murder lets the 0-loyalty SBA put Jace in the graveyard and the token
/// ceases to exist (CR 704.5d).
#[test]
fn sanctum_lurker_enters_empowers_jace_and_grants_token_plus_two() {
    // F4: THEORIST_ORACLE must carry the printed brackets around its negative
    // loyalty costs (verbatim MTGJSON Oracle: `[−2]`/`[−6]`, U+005B U+2212
    // U+0032/U+0036 U+005D).
    assert!(
        THEORIST_ORACLE.contains("[\u{2212}2]") && THEORIST_ORACLE.contains("[\u{2212}6]"),
        "THEORIST_ORACLE must use the printed bracketed negative loyalty costs"
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B3: both libraries cover every draw plus Surveil 1; P0's pool funds Lurker.
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, Vec::new()))
            .collect(),
    );
    // B3: three untapped Swamps on the battlefield pay Murder's printed
    // {1}{B}{B} cost on turn 8 (the initial pool empties at the end of the
    // step/phase, CR 500.5) through production cast payment.
    let swamps: [_; 3] = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::Black));
    let lurker = scenario
        .add_creature_to_hand_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id();
    // B3: real Murder with its printed {1}{B}{B} cost and instant card type;
    // its cost is paid on turn 8 by tapping the three Swamps through
    // production cast payment (CR 601.2g/CR 601.2h, CR 305.6).
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
        .id();

    let mut runner = scenario.build();
    runner.cast(lurker).resolve();

    assert_eq!(runner.state().objects[&lurker].zone, Zone::Battlefield);
    let jace_token = find_jace_token(runner.state());
    assert_eq!(
        runner.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(1),
        "empower Jace 1 puts one loyalty counter on the new Jace token"
    );

    // Turn 2: the registry [−1] activation (Surveil 1; the default driver keeps
    // the card on top) drops Jace to 0 loyalty. CR 704.5i: Lurker's static
    // exemption keeps it on the battlefield.
    let minus_one_index = jace_loyalty_ability_index(runner.state(), jace_token, -1);
    let outcome = runner.activate(jace_token, minus_one_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].zone,
        Zone::Battlefield,
        "CR 704.5i: Sanctum Lurker keeps the 0-loyalty Jace token on the battlefield"
    );
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(outcome.state().players[0].life, 20);
    assert_eq!(outcome.state().players[1].life, 20);
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty_activations_this_turn,
        1
    );
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );

    // CR 606.3: a second loyalty activation of the same permanent in the same
    // turn is refused through the production action path with the exact message.
    let plus_two_index = granted_plus_two_ability_index(runner.state(), jace_token);
    let second = runner.act(GameAction::ActivateAbility {
        source_id: jace_token,
        ability_index: plus_two_index,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            &second,
            Err(EngineError::ActionNotAllowed(message))
                if message == "Cannot activate loyalty ability"
        ),
        "CR 606.3: second loyalty activation this turn must be refused, got {second:?}"
    );
    assert_eq!(
        runner.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(runner.state().players[0].life, 20);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        runner.state().objects[&jace_token].loyalty_activations_this_turn,
        1
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // Next turn (turn 4): activate the granted [+2]. It raises loyalty 0 -> 2,
    // deals exactly 1 noncombat damage to the only opponent (P1), and gains 1 life.
    advance_to_next_p0_main(&mut runner);
    assert_eq!(runner.state().turn_number, 4);
    assert_eq!(
        runner.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(0),
        "Jace must still be alive at 0 loyalty while Lurker remains"
    );
    let plus_two_index = granted_plus_two_ability_index(runner.state(), jace_token);
    let outcome = runner.activate(jace_token, plus_two_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(2),
        "the granted [+2] raises loyalty from 0 to 2"
    );
    assert_eq!(outcome.state().players[1].life, 19);
    assert_eq!(outcome.state().players[0].life, 21);
    let damage_events: Vec<_> = outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
        .collect();
    assert_eq!(
        damage_events.len(),
        1,
        "the granted [+2] must deal damage exactly once"
    );
    assert!(
        matches!(
            damage_events[0],
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(player),
                amount: 1,
                is_combat: false,
                ..
            } if *source_id == jace_token && *player == P1
        ),
        "the damage must come from the Jace token and hit only opponent P1"
    );
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());

    // Later turns: [−1] twice returns Jace to 0 while Lurker still saves it.
    advance_to_next_p0_main(&mut runner);
    assert_eq!(runner.state().turn_number, 6);
    let outcome = runner.activate(jace_token, minus_one_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(1)
    );
    assert_eq!(outcome.state().objects[&jace_token].zone, Zone::Battlefield);
    assert_eq!(outcome.state().players[0].life, 21);
    assert_eq!(outcome.state().players[1].life, 19);
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );

    advance_to_next_p0_main(&mut runner);
    assert_eq!(runner.state().turn_number, 8);
    let outcome = runner.activate(jace_token, minus_one_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(
        outcome.state().objects[&jace_token].zone,
        Zone::Battlefield,
        "CR 704.5i: Jace at 0 loyalty stays while Sanctum Lurker remains"
    );
    assert_eq!(outcome.state().players[0].life, 21);
    assert_eq!(outcome.state().players[1].life, 19);
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert_eq!(outcome.state().objects[&lurker].zone, Zone::Battlefield);

    // Turn 8 main: the initial pool emptied at the end of its phase (CR 500.5),
    // so Murder's printed {1}{B}{B} cost is paid by tapping the three untapped
    // Swamps through production cast payment (CR 601.2g/CR 601.2h, CR 305.6),
    // not by injecting mana.
    assert!(
        runner.state().players[P0.0 as usize].mana_pool.is_empty(),
        "no mana floats or is injected before Murder"
    );
    for &swamp in &swamps {
        assert!(
            !runner.state().objects[&swamp].tapped,
            "Swamp {swamp:?} must be untapped before Murder so tapping is real payment"
        );
    }
    let outcome = runner.cast(murder).target_object(lurker).resolve();
    for &swamp in &swamps {
        assert!(
            outcome.state().objects[&swamp].tapped,
            "production payment must tap Swamp {swamp:?} for Murder's {{1}}{{B}}{{B}} cost"
        );
    }
    assert!(
        outcome.state().players[P0.0 as usize].mana_pool.is_empty(),
        "no mana remains in the pool after Murder's payment"
    );
    assert_eq!(outcome.zone_of(murder), Zone::Graveyard);
    assert_eq!(outcome.zone_of(lurker), Zone::Graveyard);
    assert!(outcome.state().players[P0.0 as usize]
        .graveyard
        .contains(&lurker));
    // CR 704.5i: without Lurker, the 0-loyalty Jace token goes to the graveyard
    // in the next SBA check and then ceases to exist as a token (CR 704.5d).
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: Zone::Graveyard,
                record,
            } if *object_id == jace_token && record.departure.is_moved()
        )),
        "the 0-loyalty Jace token must leave the battlefield for the graveyard"
    );
    assert!(
        !outcome.state().objects.contains_key(&jace_token),
        "CR 704.5d: the Jace token must cease to exist after leaving the battlefield"
    );
    assert_eq!(outcome.state().players[0].life, 21);
    assert_eq!(outcome.state().players[1].life, 19);
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());
}

/// CR 102.3 + CR 810.4 + CR 810.9/810.9a (F2): in four-seat Two-Headed Giant
/// (Team A = P0+P1, Team B = P2+P3), casting the real printed Sanctum Lurker
/// and activating the granted "[+2]: This planeswalker deals 1 damage to each
/// opponent and you gain 1 life." damages only the two opposing players P2
/// and P3, leaves teammate P1 untouched, and gains P0 1 life. The Jace token
/// enters with 0 loyalty and then gets 1 loyalty counter (CR 701.71a); its
/// loyalty abilities come from the engine registry
/// `jace_token_abilities` plus Lurker's static grant (no printed Jace Beleren
/// Oracle), and `granted_plus_two_ability_index` is the positive reach guard
/// that panics if the granted [+2] is absent.
///
/// Without the F2 fix, `collect_each_player_damage` treats `Opponent` as
/// everyone except the controller, so teammate P1 also takes 1 damage: a
/// third `DamageDealt` event appears, P1 falls to 14 life, and Team A's total
/// stays 30 instead of 31.
#[test]
fn sanctum_lurker_granted_plus_two_in_two_headed_giant_hits_only_opponents() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, P3] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, Vec::new()))
            .collect(),
    );
    let lurker = scenario
        .add_creature_to_hand_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id();
    let mut runner = scenario.build();

    // CR 810.4: each team's shared life total starts at 30. The engine stores it
    // as 15 on each seat.
    for player in [P0, P1, P2, P3] {
        assert_eq!(team_life_total(runner.state(), player), 30);
        assert_eq!(runner.state().players[player.0 as usize].life, 15);
    }

    // Casting real Sanctum Lurker through the production CastSpell action
    // resolves "empower Jace 1": a registry-backed Jace token with 1 loyalty
    // counter and Lurker's granted [+2] appended by its static ability.
    let outcome = runner.cast(lurker).resolve();
    assert_eq!(outcome.state().objects[&lurker].zone, Zone::Battlefield);
    let jace_token = find_jace_token(runner.state());
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(1),
        "empower Jace 1 puts one loyalty counter on the new Jace token"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // Activate the granted [+2] through the production ActivateAbility action.
    let plus_two_index = granted_plus_two_ability_index(runner.state(), jace_token);
    let outcome = runner.activate(jace_token, plus_two_index).resolve();

    // Positive reach guard: the granted [+2] resolved and added two loyalty.
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(3),
        "the granted [+2] raises loyalty from 1 to 3"
    );

    // CR 102.3 + CR 810.9/810.9a: each opponent (P2 and P3 only) takes 1
    // damage, which applies to Team B's shared total; P0 gains 1 life, which
    // applies to Team A's shared total, while teammate P1 is untouched.
    for player in [P0, P1] {
        assert_eq!(team_life_total(outcome.state(), player), 31);
    }
    for player in [P2, P3] {
        assert_eq!(team_life_total(outcome.state(), player), 28);
    }
    assert_eq!(outcome.state().players[P0.0 as usize].life, 16);
    assert_eq!(outcome.state().players[P1.0 as usize].life, 15);
    assert_eq!(outcome.state().players[P2.0 as usize].life, 14);
    assert_eq!(outcome.state().players[P3.0 as usize].life, 14);

    let damage_events: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } => Some((*source_id, target.clone(), *amount, *is_combat)),
            _ => None,
        })
        .collect();
    assert_eq!(
        damage_events.len(),
        2,
        "the granted [+2] must deal damage exactly once to each of the two opponents"
    );
    let mut targets: Vec<PlayerId> = Vec::new();
    for (source_id, target, amount, is_combat) in &damage_events {
        assert_eq!(
            *source_id, jace_token,
            "damage must come from the Jace token"
        );
        assert_eq!(*amount, 1);
        assert!(!*is_combat, "the loyalty ability deals noncombat damage");
        match target {
            TargetRef::Player(player) => targets.push(*player),
            other => panic!("expected a player damage target, got {other:?}"),
        }
    }
    assert_eq!(targets.len(), 2, "exactly two opposing players are damaged");
    assert!(targets.contains(&P2) && targets.contains(&P3));
    assert!(
        !targets.contains(&P0) && !targets.contains(&P1),
        "the controller and teammate must not be damaged"
    );

    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged {
                player_id,
                amount: 1,
                ..
            } if *player_id == P0
        )),
        "the granted [+2] must make P0 gain 1 life"
    );
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged { player_id, .. } if *player_id == P1
        )),
        "teammate P1 must not gain or lose life"
    );

    // Completion boundary: the activation has fully resolved at Priority for
    // the active team with an empty stack (CR 805.5b + CR 117.4).
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());
}

/// CR 704.3 check-start snapshot (F1): Lurker and Nadier's Nightblade die
/// together to Blasphemous Act in check 1; the Jace token at 0 loyalty was
/// exempt at check start, so it stays through check 1 and leaves alone in
/// check 2 (CR 704.5i, CR 704.5d). Nightblade is already gone when Jace
/// leaves, so it does not trigger (CR 603.10a). The paired positive reach
/// guard proves Nightblade's token-leaves trigger fires when a token actually
/// leaves in check 1.
#[test]
fn sanctum_lurker_snapshot_delays_jace_departure_and_nightblade_does_not_trigger() {
    // Primary (F1) leg.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 3]);
    }
    // 3 black funds Lurker {2}{B}; 9 red covers Blasphemous Act {8}{R} even
    // without its cost reduction (same main phase, so the pool persists).
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, Vec::new()))
            .chain((0..9).map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new())))
            .collect(),
    );
    let nightblade = scenario
        .add_creature_from_oracle(P0, "Nadier's Nightblade", 1, 3, NADIER_S_NIGHTBLADE_ORACLE)
        .id();
    let lurker = scenario
        .add_creature_to_hand_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id();
    let blasphemous_act = scenario
        .add_spell_to_hand_from_oracle(P0, "Blasphemous Act", false, BLASPHEMOUS_ACT_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{8}{R}"))
        .id();

    let mut runner = scenario.build();
    runner.cast(lurker).resolve();
    assert_eq!(runner.state().objects[&lurker].zone, Zone::Battlefield);
    let jace_token = find_jace_token(runner.state());
    assert_eq!(
        runner.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(1)
    );
    let minus_one_index = jace_loyalty_ability_index(runner.state(), jace_token, -1);
    let outcome = runner.activate(jace_token, minus_one_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].zone,
        Zone::Battlefield,
        "reach: Jace is at 0 loyalty and still alive before the board wipe"
    );
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(outcome.state().players[0].life, 20);
    assert_eq!(outcome.state().players[1].life, 20);
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );

    let outcome = runner.cast(blasphemous_act).resolve();
    assert_eq!(outcome.state().objects[&lurker].zone, Zone::Graveyard);
    assert_eq!(outcome.state().objects[&nightblade].zone, Zone::Graveyard);
    assert!(outcome.state().players[P0.0 as usize]
        .graveyard
        .contains(&lurker));
    assert!(outcome.state().players[P0.0 as usize]
        .graveyard
        .contains(&nightblade));
    // CR 704.5d: the 0-loyalty Jace token left the battlefield in check 2 and
    // ceased to exist as a token.
    assert!(
        !outcome.state().objects.contains_key(&jace_token),
        "CR 704.5d: the Jace token must cease to exist after leaving the battlefield"
    );
    let lurker_departures = battlefield_departures(outcome.events(), lurker);
    let nightblade_departures = battlefield_departures(outcome.events(), nightblade);
    let jace_departures = battlefield_departures(outcome.events(), jace_token);
    assert_eq!(lurker_departures.len(), 1);
    assert_eq!(nightblade_departures.len(), 1);
    assert_eq!(jace_departures.len(), 1);
    let (lurker_index, lurker_to, lurker_co) = &lurker_departures[0];
    let (nightblade_index, nightblade_to, nightblade_co) = &nightblade_departures[0];
    let (jace_index, jace_to, jace_co) = &jace_departures[0];
    assert_eq!(*lurker_to, Zone::Graveyard);
    assert_eq!(*nightblade_to, Zone::Graveyard);
    assert_eq!(*jace_to, Zone::Graveyard);
    assert_eq!(lurker_co.len(), 1);
    assert_eq!(nightblade_co.len(), 1);
    assert!(lurker_co.contains(&nightblade) && !lurker_co.contains(&jace_token));
    assert!(nightblade_co.contains(&lurker) && !nightblade_co.contains(&jace_token));
    assert!(
        jace_co.is_empty(),
        "CR 704.3: Jace leaves alone in check 2, not with check 1's dead"
    );
    assert!(
        *lurker_index < *jace_index && *nightblade_index < *jace_index,
        "Lurker and Nightblade depart in check 1 before Jace departs in check 2"
    );
    assert_eq!(outcome.state().players[0].life, 20);
    assert_eq!(outcome.state().players[1].life, 20);
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged { player_id, .. }
                if *player_id == P0 || *player_id == P1
        )),
        "CR 603.10a: Nightblade was gone before Jace left, so its trigger must not fire"
    );
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());

    // Paired positive reach guard: Nightblade's token-leaves trigger is live
    // when a token actually leaves in check 1 (no Lurker on this board).
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 3]);
    }
    let nightblade = scenario
        .add_creature_from_oracle(P0, "Nadier's Nightblade", 1, 3, NADIER_S_NIGHTBLADE_ORACLE)
        .id();
    let theorist = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 3, THEORIST_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        (0..9)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()))
            .collect(),
    );
    let blasphemous_act = scenario
        .add_spell_to_hand_from_oracle(P0, "Blasphemous Act", false, BLASPHEMOUS_ACT_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{8}{R}"))
        .id();
    let mut runner = scenario.build();
    let plus_one_index = jace_loyalty_ability_index(runner.state(), theorist, 1);
    let outcome = runner.activate(theorist, plus_one_index).resolve();
    let illusion_token = outcome
        .state()
        .objects
        .values()
        .find(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Illusion")
        })
        .map(|obj| obj.id)
        .expect("The Theorist's [+1] must create a 1/1 blue Illusion creature token");
    assert!(outcome.state().objects[&illusion_token].is_token);
    assert_eq!(outcome.state().players[0].life, 20);
    assert_eq!(outcome.state().players[1].life, 20);
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );

    let outcome = runner.cast(blasphemous_act).resolve();
    assert_eq!(outcome.state().objects[&nightblade].zone, Zone::Graveyard);
    assert_eq!(
        outcome.state().objects[&theorist].zone,
        Zone::Battlefield,
        "The Theorist is a planeswalker, not a creature; Blasphemous Act leaves it alone"
    );
    assert!(
        !outcome.state().objects.contains_key(&illusion_token),
        "CR 704.5d: the Illusion token dies in check 1 and ceases to exist"
    );
    assert_eq!(outcome.state().players[0].life, 21);
    assert_eq!(outcome.state().players[1].life, 19);
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged {
                player_id,
                amount: 1,
                ..
            } if *player_id == P0
        )),
        "Nightblade's trigger must resolve and gain P0 1 life"
    );
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged {
                player_id,
                amount: -1,
                ..
            } if *player_id == P1
        )),
        "Nightblade's trigger must resolve and make P1 lose 1 life"
    );
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());
}
