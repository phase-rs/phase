//! Robber of the Rich: a "defending player has more cards in hand than you"
//! attack intervening-if (CR 508.5 + CR 603.4) whose "their library" is the
//! defending player's, and a Rogue-attack play window over the exiled cards
//! (CR 601.3 + CR 611.2a). Reaper of Night shares the condition.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ROBBER: &str = "Reach, haste\nWhenever this creature attacks, if defending player has more cards in hand than you, exile the top card of their library. During any turn you attacked with a Rogue, you may cast that card and you may spend mana as though it were mana of any color to cast that spell.";
const REAPER: &str = "Whenever this creature attacks, if defending player has two or fewer cards in hand, it gains flying until end of turn.";
const LAVA_SPIKE: &str = "Lava Spike deals 3 damage to target player or planeswalker.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const DIVINATION: &str = "Draw two cards.";

const P2: PlayerId = PlayerId(2);
const FILLER: [&str; 10] = ["Filler"; 10];

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture loads")
}

fn main_phase(mut scenario: GameScenario, players: &[PlayerId]) -> GameScenario {
    scenario.at_phase(Phase::PreCombatMain);
    for player in players {
        scenario.with_library_top(*player, &FILLER);
    }
    scenario
}

fn two_players() -> GameScenario {
    main_phase(GameScenario::new(), &[P0, P1])
}

fn robber(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_real_card(P0, "Robber of the Rich", Zone::Battlefield, db())
}

fn hand_of(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_card_to_hand(player, "Held");
    }
}

fn library_instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_library_top(player, name, true)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .from_oracle_text(text)
        .id()
}

fn library_spike(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_library_top(player, "Lava Spike", false)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .from_oracle_text(LAVA_SPIKE)
        .id()
}

fn bolt_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id()
}

fn mountains(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(player, ManaColor::Red);
    }
}

fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) {
    for _ in 0..4000 {
        let state = runner.state();
        if stop(state) {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!(
                "unexpected prompt on turn {} in {:?}: {other:?}",
                state.turn_number, state.phase
            ),
        };
        runner.act(action).expect("turn structure advances");
    }
    panic!("the stop condition was never reached");
}

fn declaring_attackers(turn: u32) -> impl Fn(&GameState) -> bool {
    move |state| {
        state.turn_number == turn
            && matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    }
}

fn priority_in(turn: u32, phase: Phase, player: PlayerId) -> impl Fn(&GameState) -> bool {
    move |state| {
        state.turn_number == turn
            && state.phase == phase
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player: p } if p == player)
    }
}

fn declare(runner: &mut GameRunner, attacker: ObjectId, target: AttackTarget) {
    drive_until(runner, |state| {
        matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .declare_attackers(&[(attacker, target)])
        .expect("attackers are declared");
}

fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if state.stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("trigger resolution must not prompt: {other:?}"),
        }
    }
    panic!("the stack did not empty");
}

fn attack(runner: &mut GameRunner, attacker: ObjectId) {
    declare(runner, attacker, AttackTarget::Player(P1));
    resolve_stack(runner);
}

fn zone(runner: &GameRunner, card: ObjectId) -> Zone {
    runner.state().objects[&card].zone
}

fn can_cast(runner: &GameRunner, card: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
    )
}

fn can_play_land(runner: &GameRunner, card: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == card),
    )
}

/// Reach guard for every negative: exiled, with a grant to P0.
fn assert_granted(runner: &GameRunner, card: ObjectId) {
    assert_eq!(zone(runner, card), Zone::Exile);
    let permissions = &runner.state().objects[&card].casting_permissions;
    assert!(!permissions.is_empty(), "{permissions:?}");
}

#[test]
fn robber_exiles_the_defending_players_card() {
    let mut scenario = two_players();
    let mine = library_spike(&mut scenario, P0);
    let theirs = library_spike(&mut scenario, P1);
    let robber = robber(&mut scenario);
    hand_of(&mut scenario, P1, 1);
    let mut runner = scenario.build();

    attack(&mut runner, robber);
    assert_eq!(zone(&runner, mine), Zone::Library);
    assert_granted(&runner, theirs);
}

#[test]
fn robber_exiles_only_the_attacked_players_card() {
    let mut scenario = main_phase(GameScenario::new_n_player(3, 7), &[P0, P1, P2]);
    let mine = library_spike(&mut scenario, P0);
    let bystander = library_spike(&mut scenario, P1);
    let theirs = library_spike(&mut scenario, P2);
    let robber = robber(&mut scenario);
    hand_of(&mut scenario, P1, 2);
    hand_of(&mut scenario, P2, 1);
    let mut runner = scenario.build();

    declare(&mut runner, robber, AttackTarget::Player(P2));
    resolve_stack(&mut runner);
    assert_eq!(zone(&runner, mine), Zone::Library);
    assert_eq!(zone(&runner, bystander), Zone::Library);
    assert_granted(&runner, theirs);
}

#[test]
fn robber_does_not_trigger_on_equal_hands() {
    for (defender_cards, triggers) in [(1, false), (2, true)] {
        let mut scenario = two_players();
        let theirs = library_spike(&mut scenario, P1);
        let robber = robber(&mut scenario);
        hand_of(&mut scenario, P0, 1);
        hand_of(&mut scenario, P1, defender_cards);
        let mut runner = scenario.build();

        declare(&mut runner, robber, AttackTarget::Player(P1));
        assert_eq!(!runner.state().stack.is_empty(), triggers);
        resolve_stack(&mut runner);
        let expected = if triggers { Zone::Exile } else { Zone::Library };
        assert_eq!(zone(&runner, theirs), expected);
    }
}

#[test]
fn robber_rechecks_hand_sizes_on_resolution() {
    let mut scenario = two_players();
    let theirs = library_spike(&mut scenario, P1);
    let robber = robber(&mut scenario);
    mountains(&mut scenario, P1, 1);
    let bolt = bolt_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();

    declare(&mut runner, robber, AttackTarget::Player(P1));
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(bolt).target_player(P0).resolve();
    resolve_stack(&mut runner);
    assert_eq!(zone(&runner, theirs), Zone::Library);
}

#[test]
fn robber_permission_opens_on_rogue_attack_turns_after_it_leaves() {
    let mut scenario = two_players();
    let theirs = library_spike(&mut scenario, P1);
    let robber = robber(&mut scenario);
    let rogue = scenario
        .add_creature(P0, "Other Rogue", 1, 1)
        .with_subtypes(vec!["Rogue"])
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    mountains(&mut scenario, P0, 1);
    mountains(&mut scenario, P1, 1);
    let bolt = bolt_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack(&mut runner, robber);
    assert_granted(&runner, theirs);
    // CR 307.1: a sorcery is not castable during combat.
    assert!(!can_cast(&runner, theirs));
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert!(can_cast(&runner, theirs));

    drive_until(&mut runner, priority_in(turn + 1, Phase::PreCombatMain, P1));
    runner.cast(bolt).target_object(robber).resolve();
    assert_eq!(zone(&runner, robber), Zone::Graveyard);

    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, bears);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    assert_granted(&runner, theirs);
    assert!(!can_cast(&runner, theirs));

    drive_until(&mut runner, priority_in(turn + 4, Phase::PreCombatMain, P0));
    assert_granted(&runner, theirs);
    assert!(!can_cast(&runner, theirs));
    attack(&mut runner, rogue);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    assert!(can_cast(&runner, theirs));
    runner.cast(theirs).target_player(P1).resolve();
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
    assert!(runner.state().objects[&theirs]
        .casting_permissions
        .is_empty());
}

#[test]
fn robber_exiled_card_takes_mana_of_any_color() {
    let mut scenario = two_players();
    let theirs = scenario
        .add_spell_to_library_top(P1, "Divination", false)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .from_oracle_text(DIVINATION)
        .id();
    let robber = robber(&mut scenario);
    let in_hand = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    hand_of(&mut scenario, P1, 2);
    mountains(&mut scenario, P0, 3);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack(&mut runner, robber);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert!(!can_cast(&runner, in_hand));
    assert!(can_cast(&runner, theirs));
    runner.cast(theirs).resolve();
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
}

#[test]
fn robber_permission_does_not_play_lands() {
    let mut scenario = two_players();
    let theirs = scenario.add_land_to_library_top(P1, "Mountain").id();
    let robber = robber(&mut scenario);
    let in_hand = scenario.add_land_to_hand(P0, "Mountain").id();
    hand_of(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack(&mut runner, robber);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert_granted(&runner, theirs);
    assert!(can_play_land(&runner, in_hand));
    assert!(!can_play_land(&runner, theirs));
}

#[test]
fn robber_attacking_a_planeswalker_exiles_its_controllers_card() {
    let mut scenario = two_players();
    let mine = library_spike(&mut scenario, P0);
    let theirs = library_spike(&mut scenario, P1);
    let robber = robber(&mut scenario);
    let jace = scenario
        .add_planeswalker_from_oracle(P1, "Jace", "Jace", 5, "+1: Draw a card.")
        .id();
    hand_of(&mut scenario, P1, 1);
    let mut runner = scenario.build();

    declare(&mut runner, robber, AttackTarget::Planeswalker(jace));
    resolve_stack(&mut runner);
    assert_eq!(zone(&runner, mine), Zone::Library);
    assert_granted(&runner, theirs);
}

/// Robber built by the Oracle parser, not the pre-lowered fixture: attack,
/// exile from the defender's library, then cast.
#[test]
fn parsed_robber_exiles_and_casts_the_defending_players_card() {
    let mut scenario = two_players();
    let mine = library_spike(&mut scenario, P0);
    let theirs = library_spike(&mut scenario, P1);
    let robber = scenario
        .add_creature_from_oracle(P0, "Robber of the Rich", 2, 2, ROBBER)
        .with_subtypes(vec!["Human", "Archer", "Rogue"])
        .id();
    hand_of(&mut scenario, P1, 1);
    mountains(&mut scenario, P0, 1);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack(&mut runner, robber);
    assert_eq!(zone(&runner, mine), Zone::Library);
    assert_granted(&runner, theirs);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert!(can_cast(&runner, theirs));
    runner.cast(theirs).target_player(P1).resolve();
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
}

#[test]
fn reaper_of_night_flies_only_against_a_small_hand() {
    for (defender_cards, flies) in [(2, true), (3, false)] {
        let mut scenario = two_players();
        let reaper = scenario
            .add_creature_from_oracle(P0, "Reaper of Night", 4, 5, REAPER)
            .id();
        hand_of(&mut scenario, P1, defender_cards);
        let mut runner = scenario.build();

        declare(&mut runner, reaper, AttackTarget::Player(P1));
        assert_eq!(!runner.state().stack.is_empty(), flies);
        resolve_stack(&mut runner);
        assert_eq!(
            runner.state().objects[&reaper]
                .keywords
                .contains(&Keyword::Flying),
            flies
        );
    }
}

/// Both cards from two Robber attacks share one window: open together on a
/// later Rogue-attack turn, closed together otherwise.
#[test]
fn robber_window_covers_every_exiled_card() {
    let mut scenario = two_players();
    let second = library_instant(&mut scenario, P1, "Shock", SHOCK);
    // P1 draws this on turn 2.
    scenario.add_card_to_library_top(P1, "Filler");
    let first = library_instant(&mut scenario, P1, "Lightning Bolt", LIGHTNING_BOLT);
    let robber = robber(&mut scenario);
    let rogue = scenario
        .add_creature(P0, "Other Rogue", 1, 1)
        .with_subtypes(vec!["Rogue"])
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    hand_of(&mut scenario, P1, 3);
    mountains(&mut scenario, P0, 2);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack(&mut runner, robber);
    assert_granted(&runner, first);
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, robber);
    assert_granted(&runner, second);

    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, bears);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    for card in [first, second] {
        assert_granted(&runner, card);
        assert!(!can_cast(&runner, card));
    }

    drive_until(&mut runner, declaring_attackers(turn + 6));
    attack(&mut runner, rogue);
    for card in [first, second] {
        assert!(can_cast(&runner, card));
    }
    for card in [first, second] {
        runner.cast(card).target_player(P1).resolve();
        assert_eq!(zone(&runner, card), Zone::Graveyard);
    }
}
