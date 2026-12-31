//! Geralf, the Fleshwright (issue #13261): public-cast regressions for both
//! triggered abilities.
//!
//! Trigger 1 — "Whenever you cast a spell during your turn other than your first
//! spell that turn, create a 2/2 blue and black Zombie Rogue creature token."
//! CR 601.2i + CR 603.2: the cast is the trigger event; the "other than your first
//! spell" ordinal and the "during your turn" window (CR 102.1) are both event
//! qualifiers. Ruling: "Geralf's first ability will consider spells you cast
//! before it was on the battlefield. For example, if Geralf is the first spell you
//! cast during your turn, each subsequent spell you cast that turn after it's on
//! the battlefield will cause its first ability to trigger."
//!
//! Trigger 2 — "Whenever a Zombie you control enters, put a +1/+1 counter on it
//! for each other Zombie that entered the battlefield under your control this
//! turn." CR 608.2k: "it" is the entering Zombie; CR 608.2i: the tally looks back
//! over this turn's entries, other than that Zombie. Ruling: "If multiple Zombies
//! enter the battlefield under your control at the same time, Geralf's last
//! ability will trigger for each of those Zombies. Each of those triggered
//! abilities will see each of those other Zombies that entered the battlefield
//! plus any other Zombies that entered the battlefield under your control so far
//! this turn."

use engine::game::object_reads::Reader;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

// Verbatim Oracle text (MTGJSON `data/mtgjson/AtomicCards.json`).
const GERALF: &str = "Whenever you cast a spell during your turn other than your first spell that turn, create a 2/2 blue and black Zombie Rogue creature token.\nWhenever a Zombie you control enters, put a +1/+1 counter on it for each other Zombie that entered the battlefield under your control this turn.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const MOAN: &str = "Create two 2/2 black Zombie creature tokens.\nFlashback {5}{B}{B} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

/// {2}{U} Legendary Creature — Human Warlock 2/3.
fn geralf_card(card: &mut CardBuilder<'_>) -> ObjectId {
    card.as_legendary()
        .with_subtypes(vec!["Human", "Warlock"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .from_oracle_text(GERALF)
        .id()
}

fn battlefield_geralf(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    geralf_card(&mut scenario.add_creature(player, "Geralf, the Fleshwright", 2, 3))
}

fn bolt(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_life(player, 50);
        scenario.with_library_top(player, &["Plains"; 8]);
        let mut pool = vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 12];
        pool.extend(vec![
            ManaUnit::new(
                ManaType::Blue,
                ObjectId(0),
                false,
                vec![]
            );
            4
        ]);
        pool.extend(vec![
            ManaUnit::new(
                ManaType::Black,
                ObjectId(0),
                false,
                vec![]
            );
            4
        ]);
        scenario.with_mana_pool(player, pool);
    }
    scenario
}

fn counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Battlefield tokens controlled by `controller` that carry `subtype`, in
/// creation (object id) order.
fn tokens_with_subtype(state: &GameState, controller: PlayerId, subtype: &str) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &state.objects[id];
            obj.is_token
                && obj.controller == controller
                && obj.card_types.subtypes.iter().any(|s| s == subtype)
        })
        .collect();
    ids.sort();
    ids
}

fn rogues(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    tokens_with_subtype(state, controller, "Rogue")
}

fn assert_complete(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "unresolved stack: {:?}",
        state.stack
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    if runner.state().priority_player != player {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to caster");
    }
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
}

/// CR 500.2: pass through the real turn boundary into P1's precombat main.
fn advance_to_p1_main(runner: &mut GameRunner) {
    let original_turn = runner.state().turn_number;
    for _ in 0..64 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("advance priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attacks");
            }
            ref other => panic!("unexpected turn boundary: {other:?}"),
        }
    }
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().turn_number, original_turn + 1);
    assert_complete(runner.state());
}

// V1 — CR 603.2 + CR 603.2c: on your turn the first spell is excluded and every
// later spell triggers once (the ruling's "each subsequent spell"); CR 111.1:
// each trigger creates one Zombie Rogue token.
#[test]
fn geralf_first_spell_no_token_second_spell_token() {
    let mut scenario = scenario();
    let geralf = battlefield_geralf(&mut scenario, P0);
    let spells = [
        bolt(&mut scenario, P0),
        bolt(&mut scenario, P0),
        bolt(&mut scenario, P0),
    ];
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);

    let mut totals = vec![rogues(runner.state(), P0).len()];
    for spell in spells {
        runner.cast(spell).target_player(P1).resolve();
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_complete(runner.state());
        totals.push(rogues(runner.state(), P0).len());
    }
    let deltas: Vec<usize> = totals.windows(2).map(|w| w[1] - w[0]).collect();
    println!("Geralf first/second/third Rogue deltas: {deltas:?}");
    // Positive reach guard before the first-spell refusal.
    assert_eq!(
        deltas[1], 1,
        "the second spell this turn must create a token"
    );
    assert_eq!(deltas, [0, 1, 1]);
    assert_eq!(runner.state().objects[&geralf].zone, Zone::Battlefield);
    assert_eq!(runner.life(P1), 41);
}

// V2 — CR 102.1 + CR 603.2: "during your turn" restricts the event to turns the
// controller is the active player; CR 109.5: "you" is each Geralf's controller.
// Two Geralfs with different controllers (no legend rule, CR 704.5j), both
// players casting on both turns. CR 500.2: the turn boundary is real.
#[test]
fn geralf_opponents_turn_and_opponent_casts_do_not_trigger() {
    let mut scenario = scenario();
    let geralf_a = battlefield_geralf(&mut scenario, P0);
    let geralf_b = battlefield_geralf(&mut scenario, P1);
    let p0_own_turn = [bolt(&mut scenario, P0), bolt(&mut scenario, P0)];
    let p1_on_p0_turn = [bolt(&mut scenario, P1), bolt(&mut scenario, P1)];
    let p0_on_p1_turn = [bolt(&mut scenario, P0), bolt(&mut scenario, P0)];
    let p1_own_turn = [bolt(&mut scenario, P1), bolt(&mut scenario, P1)];
    let p0_lands = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    let p1_lands = [
        scenario.add_basic_land(P1, ManaColor::Red),
        scenario.add_basic_land(P1, ManaColor::Red),
    ];
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&geralf_a].controller, P0);
    assert_eq!(runner.state().objects[&geralf_b].controller, P1);
    let tally = |runner: &GameRunner| {
        [
            rogues(runner.state(), P0).len(),
            rogues(runner.state(), P1).len(),
        ]
    };

    // P0's turn: P0's second spell triggers A only.
    runner.cast(p0_own_turn[0]).target_player(P1).resolve();
    assert_complete(runner.state());
    assert_eq!(tally(&runner), [0, 0]);
    runner.cast(p0_own_turn[1]).target_player(P1).resolve();
    assert_complete(runner.state());
    assert_eq!(tally(&runner), [1, 0], "A's positive guard on P0's turn");

    // P1's two instants on P0's turn: wrong caster for A, wrong turn for B.
    for spell in p1_on_p0_turn {
        give_priority(&mut runner, P1);
        runner.cast(spell).target_player(P0).resolve();
        assert_complete(runner.state());
    }
    assert_eq!(
        tally(&runner),
        [1, 0],
        "P1's casts on P0's turn trigger nothing"
    );

    advance_to_p1_main(&mut runner);
    for land in p1_lands {
        runner.activate(land, 0).resolve();
    }
    runner.cast(p1_own_turn[0]).target_player(P0).resolve();
    assert_complete(runner.state());
    assert_eq!(tally(&runner), [1, 0], "P1's first spell on its turn");

    give_priority(&mut runner, P0);
    for land in p0_lands {
        runner.activate(land, 0).resolve();
    }
    for spell in p0_on_p1_turn {
        give_priority(&mut runner, P0);
        runner.cast(spell).target_player(P1).resolve();
        assert_complete(runner.state());
    }
    let after_p0_offturn = tally(&runner);

    give_priority(&mut runner, P1);
    runner.cast(p1_own_turn[1]).target_player(P0).resolve();
    assert_complete(runner.state());
    let after_p1_second = tally(&runner);
    // Positive guard: B triggers on P1's second spell on P1's turn.
    assert_eq!(after_p1_second[1], 1, "B's positive guard on P1's turn");
    // Window negative: P0's second spell on P1's turn does not trigger A.
    assert_eq!(
        after_p0_offturn,
        [1, 0],
        "A must not trigger off its controller's turn"
    );
    assert_eq!(after_p1_second, [1, 1]);
    assert_eq!(runner.life(P0), 50 - 3 * 4);
    assert_eq!(runner.life(P1), 50 - 3 * 4);
}

// V3 — CR 601.2i: completed casts count even before Geralf exists (the
// ruling: "if Geralf is the first spell you cast during your turn, each
// subsequent spell ... will cause its first ability to trigger").
#[test]
fn geralf_counts_itself_as_first_spell() {
    let mut scenario = scenario();
    let geralf =
        geralf_card(&mut scenario.add_creature_to_hand(P0, "Geralf, the Fleshwright", 2, 3));
    let later = bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(geralf).resolve();
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&geralf].zone, Zone::Battlefield);
    assert_eq!(
        rogues(runner.state(), P0).len(),
        0,
        "Geralf was the first spell"
    );

    runner.cast(later).target_player(P1).resolve();
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&later].zone, Zone::Graveyard);
    assert_eq!(
        rogues(runner.state(), P0).len(),
        1,
        "the spell after Geralf is not the first spell this turn"
    );
}

// V4 — issue #13261's scenario. CR 608.2k: each counter goes on the entering
// Rogue, never on Geralf; CR 608.2i: the count is the other Zombies that entered
// this turn, so the first Rogue gets 0 and the second gets 1.
#[test]
fn geralf_sequential_rogues_counters_zero_then_one() {
    let mut scenario = scenario();
    let geralf = battlefield_geralf(&mut scenario, P0);
    let spells = [
        bolt(&mut scenario, P0),
        bolt(&mut scenario, P0),
        bolt(&mut scenario, P0),
    ];
    let mut runner = scenario.build();

    runner.cast(spells[0]).target_player(P1).resolve();
    assert_complete(runner.state());
    assert!(rogues(runner.state(), P0).is_empty());

    runner.cast(spells[1]).target_player(P1).resolve();
    assert_complete(runner.state());
    let after_second = rogues(runner.state(), P0);
    assert_eq!(
        after_second.len(),
        1,
        "token-count guard: the second spell creates Rogue A"
    );
    let rogue_a = after_second[0];

    runner.cast(spells[2]).target_player(P1).resolve();
    assert_complete(runner.state());
    let after_third = rogues(runner.state(), P0);
    assert_eq!(
        after_third.len(),
        2,
        "token-count guard: the third spell creates Rogue B"
    );
    let rogue_b = after_third[1];
    assert_ne!(rogue_a, rogue_b);

    let readings = [
        counters(runner.state(), rogue_a),
        counters(runner.state(), rogue_b),
        counters(runner.state(), geralf),
    ];
    println!("Geralf sequential Rogues counters [A, B, Geralf]: {readings:?}");
    // Positive guard first: B sees A.
    assert_eq!(readings[1], 1, "Rogue B counts the earlier Rogue A");
    assert_eq!(readings[0], 0, "Rogue A does not count itself");
    assert_eq!(readings[2], 0, "the counters never go on Geralf");
}

// V5 — the multiple-Zombies ruling. CR 603.2c: two Zombies entering at once
// trigger twice; CR 608.2k: each trigger's "it" and "other" are its own entering
// Zombie, so each token counts the other one. Moan is the first spell this turn,
// so trigger 1 does not fire.
#[test]
fn geralf_simultaneous_zombies_each_count_the_other() {
    let mut scenario = scenario();
    let geralf = battlefield_geralf(&mut scenario, P0);
    let moan = scenario
        .add_spell_to_hand_from_oracle(P0, "Moan of the Unhallowed", false, MOAN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();

    runner.cast(moan).resolve();
    assert_complete(runner.state());
    let zombies = tokens_with_subtype(runner.state(), P0, "Zombie");
    assert_eq!(zombies.len(), 2, "reach guard: both Zombie tokens entered");
    assert!(
        rogues(runner.state(), P0).is_empty(),
        "Moan was the first spell; trigger 1 did not fire"
    );
    let readings = [
        counters(runner.state(), zombies[0]),
        counters(runner.state(), zombies[1]),
        counters(runner.state(), geralf),
    ];
    println!("Geralf simultaneous Zombies counters [Z1, Z2, Geralf]: {readings:?}");
    assert_eq!(readings, [1, 1, 0]);
}
