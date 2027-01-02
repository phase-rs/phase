//! phase-rs/phase#12738 — "If the player can't, ..." reads the outcome of the
//! instruction just given to that player.
//!
//! CR 101.3: an impossible part of an instruction is ignored, and the card may
//! state what happens then. CR 118.12: the follow-up checks whether the player
//! performed the action. CR 608.2c: instructions happen in the order written.
//!
//! Three players in every row: P0 controls the card, P1 is the affected player
//! and P2 is a bystander. Rows marked "guard" also pass without the fix; they
//! catch an inverted, over-broad or stale condition.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to_player;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::trigger_index::reindex_object_triggers;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CombatDamageAssignmentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const WASITORA: &str = "Flying, trample\n\
Whenever Wasitora deals combat damage to a player, that player sacrifices a creature of their \
choice. If the player can't, you create a 3/3 black, red, and green Cat Dragon creature token \
with flying.";

const WOEBRINGER_DEMON: &str = "Flying\n\
At the beginning of each player's upkeep, that player sacrifices a creature of their choice. If \
the player can't, sacrifice this creature.";

const CRUEL_REALITY: &str = "Enchant player\n\
At the beginning of enchanted player's upkeep, that player sacrifices a creature or planeswalker \
of their choice. If the player can't, they lose 5 life.";

const URGOROS: &str = "Flying\n\
Whenever Urgoros deals combat damage to a player, that player discards a card at random. If the \
player can't, you draw a card.";

const SIGARDA: &str = "Flying, hexproof\n\
Spells and abilities your opponents control can't cause you to sacrifice permanents.";

fn scenario_at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(phase);
    for player in [P0, P1, P2] {
        for _ in 0..5 {
            scenario.add_card_to_library_top(player, "Plains");
        }
    }
    scenario
}

fn bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

fn wasitora(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Wasitora, Nekoru Queen", 5, 4, WASITORA)
        .id()
}

fn urgoros(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Urgoros, the Empty One", 4, 3, URGOROS)
        .id()
}

fn woebringer(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Woebringer Demon", 4, 4, WOEBRINGER_DEMON)
        .id()
}

fn cruel_reality(scenario: &mut GameScenario) -> ObjectId {
    let mut builder = scenario.add_creature(P0, "Cruel Reality", 0, 0);
    builder.as_enchantment();
    builder.with_subtypes(vec!["Aura", "Curse"]);
    builder.from_oracle_text(CRUEL_REALITY);
    builder.id()
}

fn is_triggered_from(runner: &GameRunner, source: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| {
        entry.source_id == source && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
    })
}

/// Attack P1 with `attacker` and stop with its combat damage trigger on the stack.
fn attack_p1(runner: &mut GameRunner, attacker: ObjectId, blockers: &[ObjectId]) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the attack");
    for _ in 0..32 {
        if !runner.state().stack.is_empty() {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: blockers.iter().map(|&b| (b, attacker)).collect(),
            },
            // CR 702.19b: lethal damage (1) to the 1/1 blocker, the rest to P1.
            WaitingFor::AssignCombatDamage { .. } => GameAction::AssignCombatDamage {
                mode: CombatDamageAssignmentMode::Normal,
                assignments: blockers.iter().map(|&b| (b, 1)).collect(),
                trample_damage: 4,
                controller_damage: 0,
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("combat step");
    }
    assert!(
        is_triggered_from(runner, attacker),
        "the combat damage trigger is on the stack"
    );
}

/// Start P1's turn and advance into its upkeep.
fn enter_p1_upkeep(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_upkeep();
}

/// Pass priority until the stack is empty or a choice is asked for.
fn resolve(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

fn assert_done(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no prompt left: {:?}",
        runner.state().waiting_for
    );
}

fn assert_sacrifice_prompt(runner: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        up_to,
        effect_kind,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a sacrifice prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(*effect_kind, EffectKind::Sacrifice);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert_eq!(cards.len(), expected.len());
    assert!(expected.iter().all(|id| cards.contains(id)), "{cards:?}");
}

fn choose(runner: &mut GameRunner, card: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("choose the permanent to sacrifice");
    resolve(runner);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn cat_dragons(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Cat Dragon Token")
        .collect()
}

fn assert_one_cat_dragon(runner: &GameRunner) {
    let dragons = cat_dragons(runner);
    assert_eq!(dragons.len(), 1);
    let token = &runner.state().objects[&dragons[0]];
    assert!(token.is_token);
    assert_eq!(token.controller, P0);
    assert_eq!(token.power(Reader::Outside), Some(3));
    assert_eq!(token.toughness(Reader::Outside), Some(3));
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(token.color.len(), 3);
    for color in [ManaColor::Black, ManaColor::Red, ManaColor::Green] {
        assert!(token.color.contains(&color), "{:?}", token.color);
    }
    assert!(token.keywords.contains(&Keyword::Flying));
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)].hand.len()
}

#[test]
fn wasitora_makes_no_token_when_the_player_sacrificed_a_creature() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = wasitora(&mut scenario);
    let first = bear(&mut scenario, P1);
    let second = bear(&mut scenario, P1);
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[]);
    resolve(&mut runner);
    assert_sacrifice_prompt(&runner, &[first, second]);
    // Guard: the sacrifice is mandatory, so choosing nothing is not an answer.
    assert!(runner
        .act(GameAction::SelectCards { cards: vec![] })
        .is_err());
    assert_sacrifice_prompt(&runner, &[first, second]);
    choose(&mut runner, second);

    assert_done(&runner);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    assert_eq!(zone(&runner, first), Zone::Battlefield);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
    assert!(cat_dragons(&runner).is_empty());
}

/// Guard.
#[test]
fn wasitora_makes_a_token_when_the_player_has_no_creature() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = wasitora(&mut scenario);
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[]);
    resolve(&mut runner);

    assert_done(&runner);
    assert_one_cat_dragon(&runner);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
}

/// Guard: a creature that died earlier in the same combat was not sacrificed.
#[test]
fn wasitora_counts_a_blocker_dead_from_combat_as_not_sacrificed() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = wasitora(&mut scenario);
    let blocker = {
        let mut builder = scenario.add_creature(P1, "Flying Blocker", 1, 1);
        builder.flying();
        builder.id()
    };
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[blocker]);
    assert_eq!(zone(&runner, blocker), Zone::Graveyard);
    resolve(&mut runner);

    assert_done(&runner);
    assert_one_cat_dragon(&runner);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
}

/// Guard (CR 101.2 + CR 614.17): a player who is barred from sacrificing can't.
#[test]
fn wasitora_makes_a_token_when_sigarda_stops_the_sacrifice() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = wasitora(&mut scenario);
    let sigarda = scenario
        .add_creature_from_oracle(P1, "Sigarda, Host of Herons", 5, 5, SIGARDA)
        .id();
    let other = bear(&mut scenario, P1);
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[]);
    resolve(&mut runner);

    assert_done(&runner);
    assert_eq!(zone(&runner, sigarda), Zone::Battlefield);
    assert_eq!(zone(&runner, other), Zone::Battlefield);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
    assert_one_cat_dragon(&runner);
}

#[test]
fn woebringer_demon_stays_when_the_player_sacrificed_a_creature() {
    let mut scenario = scenario_at(Phase::Untap);
    let demon = woebringer(&mut scenario);
    let first = bear(&mut scenario, P1);
    let second = bear(&mut scenario, P1);
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    enter_p1_upkeep(&mut runner);
    assert!(is_triggered_from(&runner, demon));
    resolve(&mut runner);
    assert_sacrifice_prompt(&runner, &[first, second]);
    choose(&mut runner, second);

    assert_done(&runner);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    assert_eq!(zone(&runner, first), Zone::Battlefield);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
    assert_eq!(zone(&runner, demon), Zone::Battlefield);
}

/// Guard.
#[test]
fn woebringer_demon_is_sacrificed_when_the_player_has_no_creature() {
    let mut scenario = scenario_at(Phase::Untap);
    let demon = woebringer(&mut scenario);
    let bystander = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    enter_p1_upkeep(&mut runner);
    assert!(is_triggered_from(&runner, demon));
    resolve(&mut runner);

    assert_done(&runner);
    assert_eq!(zone(&runner, demon), Zone::Graveyard);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
}

/// Put the Curses on P1 (CR 303.4) after the scenario is built.
fn enchant_p1(runner: &mut GameRunner, curses: &[ObjectId]) {
    for &curse in curses {
        attach_to_player(runner.state_mut(), curse, P1);
        evaluate_layers(runner.state_mut());
        reindex_object_triggers(runner.state_mut(), curse);
    }
}

#[test]
fn cruel_reality_takes_no_life_when_the_player_sacrificed_a_planeswalker() {
    let mut scenario = scenario_at(Phase::Untap);
    let curse = cruel_reality(&mut scenario);
    let creature = bear(&mut scenario, P1);
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Test Planeswalker", "Jace", 3, "")
        .id();
    bear(&mut scenario, P2);
    let mut runner = scenario.build();
    enchant_p1(&mut runner, &[curse]);

    enter_p1_upkeep(&mut runner);
    assert!(is_triggered_from(&runner, curse));
    resolve(&mut runner);
    assert_sacrifice_prompt(&runner, &[creature, walker]);
    choose(&mut runner, walker);

    assert_done(&runner);
    assert_eq!(zone(&runner, walker), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Battlefield);
    assert_eq!(runner.life(P1), 20);
}

/// Guard: the life loss goes to the enchanted player (CR 303.4b).
#[test]
fn cruel_reality_takes_five_life_from_a_player_with_nothing_to_sacrifice() {
    let mut scenario = scenario_at(Phase::Untap);
    let curse = cruel_reality(&mut scenario);
    bear(&mut scenario, P0);
    bear(&mut scenario, P2);
    let mut runner = scenario.build();
    enchant_p1(&mut runner, &[curse]);

    enter_p1_upkeep(&mut runner);
    assert!(is_triggered_from(&runner, curse));
    resolve(&mut runner);

    assert_done(&runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.life(P2), 20);
}

/// The second Curse reads its own instruction's outcome, not the first one's.
#[test]
fn two_cruel_realities_take_life_only_for_the_one_that_found_nothing() {
    let mut scenario = scenario_at(Phase::Untap);
    let first = cruel_reality(&mut scenario);
    let second = cruel_reality(&mut scenario);
    let creature = bear(&mut scenario, P1);
    let mut runner = scenario.build();
    enchant_p1(&mut runner, &[first, second]);

    enter_p1_upkeep(&mut runner);
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order the two triggers");
    }
    assert!(is_triggered_from(&runner, first));
    assert!(is_triggered_from(&runner, second));

    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert_eq!(runner.life(P1), 20);

    resolve(&mut runner);
    assert_done(&runner);
    assert_eq!(runner.life(P1), 15);
}

#[test]
fn urgoros_draws_nothing_when_the_player_discarded_a_card() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = urgoros(&mut scenario);
    let card = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[]);
    let hand_before = hand_size(&runner, P0);
    resolve(&mut runner);

    assert_done(&runner);
    assert_eq!(zone(&runner, card), Zone::Graveyard);
    assert_eq!(hand_size(&runner, P0), hand_before);
}

/// Guard.
#[test]
fn urgoros_draws_a_card_when_the_player_has_an_empty_hand() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let attacker = urgoros(&mut scenario);
    scenario.add_card_to_hand(P2, "Grizzly Bears");
    let mut runner = scenario.build();

    attack_p1(&mut runner, attacker, &[]);
    let hand_before = hand_size(&runner, P0);
    resolve(&mut runner);

    assert_done(&runner);
    assert_eq!(hand_size(&runner, P0), hand_before + 1);
    assert_eq!(hand_size(&runner, P2), 1);
}
