//! Runtime + AST regression: "each player … [count] of [X] THEY control" must
//! bind the per-player count to the ITERATING player, not the caster.
//!
//! Three cards exhibit the bug:
//!   - Acidic Soil — "deals damage to each player equal to the number of lands
//!     they control" (parser-only; `DamageEachPlayer` already resolves per player).
//!   - Biorhythm + Shaman of Forgotten Ways — "Each player's life total becomes
//!     the number of creatures they control" (parser + `SetLifeTotal` resolver).
//!
//! Before the fix the count carried `controller: You`, so every player took /
//! was set to the CASTER's count. After the fix the count carries
//! `ControllerRef::ScopedPlayer` and the resolver rebinds `scoped_player` per
//! recipient.
//!
//! CR 109.5: "they/their control" in an each-player effect refers to the player
//! the effect is being applied to.
//! CR 119.5: a "becomes [N]" effect sets each affected player's life total.
//! CR 120.3: damage to each player is dealt to each player in turn.

use engine::database::synthesis::synthesize_archenemy;
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityKind, ControllerRef, Effect, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::ObjectId;

const ACIDIC_SOIL: &str =
    "Acidic Soil deals damage to each player equal to the number of lands they control.";
const BIORHYTHM: &str = "Each player's life total becomes the number of creatures they control.";
const SHAMAN_ACTIVATED: &str = "Each player's life total becomes the number of creatures they \
     control. Activate only if creatures you control have total power 8 or greater.";

// --- Regression baselines (must stay UNSCOPED) --------------------------------
const WORLDFIRE_LIFE: &str = "Each player's life total becomes 1.";
const REPAY_IN_KIND: &str =
    "Each player's life total becomes the lowest life total among all players.";
const WORLDFIRE: &str =
    "Exile all permanents. Exile all cards from all hands and graveyards. Each player's life total becomes 1.";
const OKETRA: &str = "Your life total becomes equal to your starting life total.";

/// Extract the `controller` of the lone `ObjectCount` quantity in `amount`.
fn object_count_controller(amount: &QuantityExpr) -> Option<ControllerRef> {
    match amount {
        QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                },
        } => tf.controller.clone(),
        _ => None,
    }
}

// =============================== AST tests ====================================

/// CR 109.5: Acidic Soil's per-player land count binds to `ScopedPlayer`.
#[test]
fn acidic_soil_count_is_scoped_player() {
    let def = parse_effect_chain(ACIDIC_SOIL, AbilityKind::Spell);
    match &*def.effect {
        Effect::DamageEachPlayer { amount, .. } => {
            assert_eq!(
                object_count_controller(amount),
                Some(ControllerRef::ScopedPlayer),
                "land count must scope to the iterating player, not the caster (You)"
            );
        }
        other => panic!("expected DamageEachPlayer, got {other:?}"),
    }
}

/// CR 109.5 + CR 119.5: Biorhythm's per-player creature count binds to `ScopedPlayer`.
#[test]
fn biorhythm_count_is_scoped_player() {
    let def = parse_effect_chain(BIORHYTHM, AbilityKind::Spell);
    match &*def.effect {
        Effect::SetLifeTotal { target, amount } => {
            assert_eq!(
                *target,
                TargetFilter::AllPlayers,
                "each player's life total"
            );
            assert_eq!(
                object_count_controller(amount),
                Some(ControllerRef::ScopedPlayer),
                "creature count must scope to the iterating player, not the caster (You)"
            );
        }
        other => panic!("expected SetLifeTotal, got {other:?}"),
    }
}

/// Shaman of Forgotten Ways: the SetLifeTotal amount scopes per player even when
/// the activation-condition clause ("Activate only if creatures you control have
/// total power 8 or greater") trails the effect body — the "you control"
/// condition does NOT bleed into the count's scope. The activation condition
/// itself is parsed by the ability-level parser (not `parse_effect_chain`) and
/// resolved by `resolve_quantity_for_ability_condition`, a separate caster-scoped
/// path untouched by this fix.
#[test]
fn shaman_set_life_amount_is_scoped_player() {
    let def = parse_effect_chain(SHAMAN_ACTIVATED, AbilityKind::Activated);
    match &*def.effect {
        Effect::SetLifeTotal { target, amount } => {
            assert_eq!(*target, TargetFilter::AllPlayers);
            assert_eq!(
                object_count_controller(amount),
                Some(ControllerRef::ScopedPlayer),
                "creature count must scope per player, not to the caster"
            );
        }
        other => panic!("expected SetLifeTotal, got {other:?}"),
    }
}

// --- No-regression AST baselines ---------------------------------------------

/// Worldfire: numeric "becomes 1" stays a `Fixed` literal (no scope to apply).
#[test]
fn worldfire_stays_fixed_one() {
    let def = parse_effect_chain(WORLDFIRE_LIFE, AbilityKind::Spell);
    match &*def.effect {
        Effect::SetLifeTotal { target, amount } => {
            assert_eq!(*target, TargetFilter::AllPlayers);
            assert!(
                matches!(amount, QuantityExpr::Fixed { value: 1 }),
                "Worldfire must stay Fixed{{1}}, got {amount:?}"
            );
        }
        other => panic!("expected SetLifeTotal, got {other:?}"),
    }
}

/// Repay in Kind: cross-player extremum stays `LifeTotal{AllPlayers{Min}}` — it
/// carries no "they control" count, so the per-player scope must not corrupt it.
#[test]
fn repay_in_kind_stays_cross_player_extremum() {
    let def = parse_effect_chain(REPAY_IN_KIND, AbilityKind::Spell);
    match &*def.effect {
        Effect::SetLifeTotal { target, amount } => {
            assert_eq!(*target, TargetFilter::AllPlayers);
            // No ObjectCount → controller scope is irrelevant; must NOT be an
            // ObjectCount at all (it's a cross-player life extremum).
            assert!(
                object_count_controller(amount).is_none(),
                "Repay in Kind must stay a cross-player extremum, not an ObjectCount, got {amount:?}"
            );
        }
        other => panic!("expected SetLifeTotal, got {other:?}"),
    }
}

/// Oketra's Last Mercy: "your life total becomes …" stays Controller/You, not
/// AllPlayers and not ScopedPlayer.
#[test]
fn oketra_stays_controller_scoped() {
    let def = parse_effect_chain(OKETRA, AbilityKind::Spell);
    match &*def.effect {
        Effect::SetLifeTotal { target, .. } => {
            assert_ne!(
                *target,
                TargetFilter::AllPlayers,
                "your life total is single-player (Controller), not AllPlayers"
            );
        }
        other => panic!("expected SetLifeTotal, got {other:?}"),
    }
}

// ============================= Runtime tests ==================================

/// Acidic Soil runtime: P0 controls 5 lands, P1 controls 2. Each player takes
/// damage equal to the number of lands THEY control. Reverting the parser fix
/// (count → `You`) makes BOTH players take the caster's count (5) and fails.
///
/// CR 120.3: each player is dealt the per-player amount.
#[test]
fn acidic_soil_damages_each_player_by_their_own_land_count() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    // P0 (caster) controls 5 lands, P1 controls 2 (A != B).
    for _ in 0..5 {
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Red);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P1, engine::types::mana::ManaColor::Green);
    }

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Acidic Soil", false, ACIDIC_SOIL)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();

    // P0 takes 5 (its own lands), P1 takes 2 (its own lands).
    outcome.assert_life_delta(P0, -5);
    outcome.assert_life_delta(P1, -2);
}

/// Biorhythm runtime: P0 controls 3 creatures, P1 controls 1. Each player's life
/// total becomes the number of creatures THEY control. Reverting the parser fix
/// (count → `You`) OR the resolver fix (amount resolved once, pre-loop, from the
/// caster's perspective) sets BOTH players to the caster's count (3) and fails.
///
/// Cast through the production announcement path with an empty target list:
/// CR 115.1a makes Biorhythm untargeted (its text never says "target"), so the
/// announcement must not demand a target slot (phase-rs/phase#10455). At the
/// pre-fix base this cast is rejected with "No legal targets available".
///
/// CR 119.5: life total is set to the per-player creature count.
#[test]
fn biorhythm_sets_each_player_life_to_their_own_creature_count() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    // P0 (caster) controls 3 creatures, P1 controls 1 (C != D).
    for _ in 0..3 {
        scenario.add_vanilla(P0, 1, 1);
    }
    scenario.add_vanilla(P1, 1, 1);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Biorhythm", false, BIORHYTHM)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    runner.cast(spell).resolve();

    // P0 life -> 3 (its own creatures), P1 life -> 1 (its own creature).
    assert_eq!(
        runner.life(P0),
        3,
        "P0 life set to its own creature count (3)"
    );
    assert_eq!(
        runner.life(P1),
        1,
        "P1 life set to its own creature count (1)"
    );
}

/// CR 904.13b + CR 810.9d + CR 119.5, runtime: Repay in Kind's parsed
/// cross-player extremum resolves in Archenemy Commander with the archenemy
/// in seat 1. The Min over team totals is the archenemy's 10, not the
/// heroes' shared 60, so every side is set to 10. Reverting the seat-1
/// dedup-key fix collapses the archenemy into the heroes' key and reads 60:
/// the archenemy would rise to 60 and fail below.
///
/// Cast through the production announcement path with an empty target list
/// (CR 115.1a: "each player's life total becomes …" names no target), which the
/// pre-fix base rejects with "No legal targets available" (phase-rs/phase#10455).
#[test]
fn repay_in_kind_seat_one_archenemy_sets_all_sides_to_ten() {
    let mut config = FormatConfig::archenemy_commander();
    config.archenemy_player = Some(PlayerId(1));
    let mut scenario = GameScenario::new_with_format(config, 4, 42);
    // The archenemy's seat is the active player in this harness, so the cast is
    // announced from that seat — the production path only casts for the player
    // holding priority, and the life-total assertion is caster-independent.
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(PlayerId(1), "Repay in Kind", false, REPAY_IN_KIND)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    // Archenemy at 10; heroes splitting a shared 60.
    runner.state_mut().players[1].life = 10;
    runner.state_mut().players[0].life = 20;
    runner.state_mut().players[2].life = 20;
    runner.state_mut().players[3].life = 20;

    runner.cast(spell).resolve();

    let state = runner.state();
    assert_eq!(
        state.players[1].life, 10,
        "seat-1 archenemy stays at the minimum 10 (a collapsed key reads 60)"
    );
    let heroes_shared: i32 = [0, 2, 3].iter().map(|&i| state.players[i].life).sum();
    assert_eq!(
        heroes_shared, 10,
        "the heroes' shared total is set to the minimum 10"
    );
}

/// CR 119.5: Worldfire's "Each player's life total becomes 1" is the FIXED
/// amount arm of the `AllPlayers` `SetLifeTotal` resolver, which the Biorhythm
/// and Repay in Kind tests (both dynamic amounts) do not exercise. It is also an
/// untargeted `AllPlayers` spell, so it casts through the same announcement path
/// (CR 115.1a) that this change fixed; at the pre-fix base the cast is rejected
/// with "No legal targets available".
#[test]
fn worldfire_casts_through_the_production_path_and_sets_every_player_to_one() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Worldfire", false, WORLDFIRE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    // Distinct starting totals, so "every player becomes 1" is not vacuous.
    runner.state_mut().players[0].life = 20;
    runner.state_mut().players[1].life = 7;

    runner.cast(spell).resolve();

    assert_eq!(runner.life(P0), 1, "P0 set to 1 from 20");
    assert_eq!(runner.life(P1), 1, "P1 set to 1 from 7");
}

// ================== "that player's hand / life total" (#8119) =================
//
// CR 608.2c + CR 115.10a: the possessive names each damaged player in turn and
// targets nobody. CR 608.2f + CR 608.2h: every amount is determined once,
// before any of the simultaneous damage is dealt.

const STORMBREATH_DRAGON: &str = "Flying, haste, protection from white\n{5}{R}{R}: Monstrosity 3. (If this creature isn't monstrous, put three +1/+1 counters on it and it becomes monstrous.)\nWhen this creature becomes monstrous, it deals damage to each opponent equal to the number of cards in that player's hand.";
const KNOW_NAUGHT_BUT_FIRE: &str = "When you set this scheme in motion, it deals damage to each opponent equal to the number of cards in that player's hand.";
const HEARTLESS_HIDETSUGU: &str = "{T}: Heartless Hidetsugu deals damage to each player equal to half that player's life total, rounded down.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn red_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

/// Every damage event dealt to a player, as (player, amount, source), in player
/// order.
fn player_damage(events: &[GameEvent]) -> Vec<(PlayerId, u32, ObjectId)> {
    let mut hits: Vec<(PlayerId, u32, ObjectId)> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(player),
                amount,
                ..
            } => Some((*player, *amount, *source_id)),
            _ => None,
        })
        .collect();
    hits.sort_by_key(|hit| hit.0);
    hits
}

/// Three players, P0 active with Stormbreath Dragon and its activation funded,
/// and `hands[n]` cards in player n's hand.
fn stormbreath_scenario(hands: [usize; 3]) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario
        .add_creature(P0, "Stormbreath Dragon", 4, 4)
        .from_oracle_text_with_keywords(&["Flying", "Haste", "Protection"], STORMBREATH_DRAGON)
        .id();
    scenario.with_mana_pool(P0, red_mana(7));
    for (player, count) in [P0, P1, P2].into_iter().zip(hands) {
        for _ in 0..count {
            scenario.add_card_to_hand(player, "Filler");
        }
    }
    (scenario, dragon)
}

fn assert_monstrous_with_three_counters(
    state: &engine::types::game_state::GameState,
    id: ObjectId,
) {
    let dragon = &state.objects[&id];
    assert!(dragon.monstrous, "reach guard: the Dragon became monstrous");
    assert_eq!(
        dragon
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&3),
        "reach guard: monstrosity 3 put three counters on it"
    );
}

/// CR 701.37a + CR 120.3a: each opponent takes damage equal to their own hand
/// size, and no target is asked for.
#[test]
fn stormbreath_damages_each_opponent_by_their_own_hand_size() {
    let (scenario, dragon) = stormbreath_scenario([4, 2, 5]);
    let mut runner = scenario.build();

    let outcome = runner.activate(dragon, 0).resolve();

    assert_monstrous_with_three_counters(outcome.state(), dragon);
    assert_eq!(
        player_damage(outcome.events()),
        vec![(P1, 2, dragon), (P2, 5, dragon)]
    );
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.life(P2), 15);
}

/// An opponent with an empty hand is dealt no damage.
#[test]
fn stormbreath_deals_nothing_to_an_empty_handed_opponent() {
    let (scenario, dragon) = stormbreath_scenario([4, 0, 3]);
    let mut runner = scenario.build();

    let outcome = runner.activate(dragon, 0).resolve();

    assert_monstrous_with_three_counters(outcome.state(), dragon);
    assert_eq!(player_damage(outcome.events()), vec![(P2, 3, dragon)]);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.life(P2), 17);
}

/// CR 608.2h: the hands are counted when the trigger resolves, so a card spent
/// in response is not counted.
#[test]
fn stormbreath_counts_hands_on_resolution() {
    let (mut scenario, dragon) = stormbreath_scenario([0, 4, 2]);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P2, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P2, red_mana(1));
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: dragon,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("monstrosity activation");
    for _ in 0..8 {
        if runner.state().objects[&dragon].monstrous {
            break;
        }
        if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("finalize the mana payment");
        } else {
            runner.pass_holding_team().expect("pass priority");
        }
    }
    assert_monstrous_with_three_counters(runner.state(), dragon);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the trigger asks for no target, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    let trigger = runner
        .state()
        .stack
        .back()
        .and_then(|entry| entry.ability())
        .expect("the becomes-monstrous trigger is on the stack");
    assert!(trigger.targets.is_empty(), "{:?}", trigger.targets);

    runner.pass_holding_team().expect("P0 passes");
    runner.pass_holding_team().expect("P1 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    ));
    let outcome = runner.cast(bolt).target_player(P0).resolve();

    assert!(runner.state().stack.is_empty());
    let from_dragon: Vec<(PlayerId, u32, ObjectId)> = player_damage(outcome.events())
        .into_iter()
        .filter(|hit| hit.2 == dragon)
        .collect();
    assert_eq!(from_dragon, vec![(P1, 4, dragon), (P2, 2, dragon)]);
    assert_eq!(runner.life(P0), 17, "Lightning Bolt only");
    assert_eq!(runner.life(P1), 16);
    assert_eq!(runner.life(P2), 18);
}

/// Pass priority and order triggers until `done` holds. Panics on any other
/// prompt.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..64 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("never finished: {:?}", runner.state().waiting_for);
}

/// CR 904.9: the same binding for a set-in-motion scheme trigger.
#[test]
fn know_naught_but_fire_damages_each_opponent_by_their_own_hand_size() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 3, 42);
    scenario.at_phase(Phase::Draw);
    for i in 0..3 {
        for player in [P0, P1, P2] {
            scenario.add_card_to_library_top(player, &format!("Library {i}"));
        }
    }
    scenario.add_card_to_hand(P1, "Filler");
    for _ in 0..4 {
        scenario.add_card_to_hand(P2, "Filler");
    }
    let mut runner = scenario.build();

    let parsed = parse_oracle_text(
        KNOW_NAUGHT_BUT_FIRE,
        "Know Naught but Fire",
        &[],
        &["Scheme".to_string()],
        &[],
    );
    let mut face = CardFace {
        name: "Know Naught but Fire".to_string(),
        triggers: parsed.triggers,
        ..Default::default()
    };
    face.card_type.core_types.push(CoreType::Scheme);
    synthesize_archenemy(&mut face);
    let scheme = create_scheme_deck_card(runner.state_mut(), &face, P0);
    runner.state_mut().archenemy = Some(P0);
    runner.state_mut().active_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    let before = [P0, P1, P2].map(|p| runner.life(p));

    for _ in 0..8 {
        runner.advance_to_phase(Phase::PreCombatMain);
        if runner.state().phase == Phase::PreCombatMain {
            break;
        }
        runner.pass_holding_team().expect("pass priority");
    }

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the trigger asks for no target, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().command_zone.contains(&scheme));
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the scheme's trigger is on the stack"
    );
    pass_until(&mut runner, |r| r.state().stack.is_empty());

    assert_eq!(runner.life(P0), before[0]);
    assert_eq!(runner.life(P1), before[1] - 1);
    assert_eq!(runner.life(P2), before[2] - 4);
}

/// CR 107.1a: each player takes half of their own life total, rounded down.
#[test]
fn heartless_hidetsugu_halves_each_players_own_life() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let hidetsugu = scenario
        .add_creature_from_oracle(P0, "Heartless Hidetsugu", 4, 3, HEARTLESS_HIDETSUGU)
        .id();
    scenario.with_life(P0, 21);
    scenario.with_life(P1, 15);
    scenario.with_life(P2, 8);
    let mut runner = scenario.build();

    let outcome = runner.activate(hidetsugu, 0).resolve();

    assert!(
        outcome.state().objects[&hidetsugu].tapped,
        "reach guard: the ability's cost was paid"
    );
    assert_eq!(
        player_damage(outcome.events()),
        vec![(P0, 10, hidetsugu), (P1, 7, hidetsugu), (P2, 4, hidetsugu)]
    );
    assert_eq!(runner.life(P0), 11);
    assert_eq!(runner.life(P1), 8);
    assert_eq!(runner.life(P2), 4);
}

/// CR 608.2h + CR 810.9a: in Two-Headed Giant each player reads the team total,
/// and the second teammate's half is not read from the already reduced total.
#[test]
fn heartless_hidetsugu_fixes_every_amount_before_dealing_damage() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let hidetsugu = scenario
        .add_creature_from_oracle(P0, "Heartless Hidetsugu", 4, 3, HEARTLESS_HIDETSUGU)
        .id();
    scenario.with_life(P0, 10);
    scenario.with_life(P1, 11);
    scenario.with_life(P2, 15);
    scenario.with_life(P3, 16);
    let mut runner = scenario.build();

    let outcome = runner.activate(hidetsugu, 0).resolve();

    assert_eq!(
        player_damage(outcome.events()),
        vec![
            (P0, 10, hidetsugu),
            (P1, 10, hidetsugu),
            (P2, 15, hidetsugu),
            (P3, 15, hidetsugu),
        ]
    );
    assert_eq!(team_life_total(runner.state(), P0), 1);
    assert_eq!(team_life_total(runner.state(), P2), 1);
}
