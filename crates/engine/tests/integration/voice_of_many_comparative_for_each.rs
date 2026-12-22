//! "For each opponent who controls/has <comparison> X than you", driven from the
//! printed text of four cards that print it: Voice of Many, Birth of the
//! Imperium (chapter III), Consuming Tide (its draw) and Great Unclean One.
//! The fifth, Wojek Investigator, is covered in
//! `teysa_wojek_investigate_per_opponent`.
//!
//! Every game has four players with one opponent tied with the controller, so a
//! comparison that is not strict, or not counted per opponent, changes the
//! result. Every library is seeded, so a draw by the wrong player shows in that
//! player's hand.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const VOICE_OF_MANY: &str = "When this creature enters, draw a card for each opponent who controls fewer creatures than you.";
const BIRTH_OF_THE_IMPERIUM: &str =
    "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\n\
I — Create a 2/2 white Astartes Warrior creature token with vigilance for each opponent you have.\n\
II — Each opponent sacrifices a creature of their choice.\n\
III — Draw two cards for each opponent who controls fewer creatures than you.";
const CONSUMING_TIDE: &str = "Each player chooses a nonland permanent they control. Return all nonland permanents not chosen this way to their owners' hands. Then you draw a card for each opponent who has more cards in their hand than you.";
const GREAT_UNCLEAN_ONE: &str = "Reverberating Summons — At the beginning of your end step, each opponent loses 2 life. Then for each opponent who has less life than you, create a 1/3 black Demon creature token named Plaguebearer of Nurgle.";

/// A four-player game at `phase` on P0's turn, eight cards in each library and
/// the given number of vanilla creatures per player.
fn four_player_game(phase: Phase, creatures: [usize; 4]) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(4, 20);
    scenario.at_phase(phase);
    for (player, count) in [P0, P1, P2, P3].into_iter().zip(creatures) {
        scenario.with_library_top(player, &["Filler"; 8]);
        for _ in 0..count {
            scenario.add_vanilla(player, 2, 2);
        }
    }
    scenario
}

fn add_voice_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Voice of Many", 3, 3, VOICE_OF_MANY)
        .with_subtypes(vec!["Elf", "Druid"])
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn hand_sizes(runner: &GameRunner) -> [usize; 4] {
    [P0, P1, P2, P3].map(|id| {
        let player = runner.state().players.iter().find(|p| p.id == id);
        player.expect("seat exists").hand.len()
    })
}

/// CR 109.5 + CR 608.2h: Voice of Many counts itself ("If it's still on the
/// battlefield, it'll count among the creatures you control"), so P0 controls 2.
/// P1 (1) and P3 (0) control fewer, P2 (2) ties. P1 counts only because Voice of
/// Many does.
#[test]
fn voice_of_many_draws_for_each_opponent_with_fewer_creatures() {
    let mut scenario = four_player_game(Phase::PreCombatMain, [1, 1, 2, 0]);
    let voice = add_voice_to_hand(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.cast(voice).resolve();

    outcome.assert_zone(&[voice], Zone::Battlefield);
    outcome.assert_hand_drawn(P0, 2);
    for opponent in [P1, P2, P3] {
        outcome.assert_hand_drawn(opponent, 0);
    }
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 800.4 + Voice of Many ruling: "Opponents who have left the game aren't counted." P3 (0 creatures)
/// concedes with the trigger on the stack, which leaves only P1 with fewer.
#[test]
fn voice_of_many_ignores_an_opponent_who_left_the_game() {
    let mut scenario = four_player_game(Phase::PreCombatMain, [1, 1, 2, 0]);
    let voice = add_voice_to_hand(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(voice).commit();
    for _ in 0..4 {
        runner
            .pass_holding_team()
            .expect("each player passes on Voice of Many");
    }
    assert_eq!(runner.state().objects[&voice].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1, "the enters trigger waits");
    assert_eq!(hand_sizes(&runner), [0, 0, 0, 0]);

    let departure = runner
        .act(GameAction::Concede { player_id: P3 })
        .expect("P3 concedes");
    assert!(departure
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P3, .. })));

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(hand_sizes(&runner)[..3], [1, 0, 0]);
}

/// CR 714.3c + CR 608.2h: the third lore counter triggers chapter III. P1 (0) and
/// P2 (1) control fewer creatures than P0 (2), P3 (2) ties: two cards for each of
/// two opponents.
#[test]
fn birth_of_the_imperium_chapter_three_draws_two_per_opponent() {
    let mut scenario = four_player_game(Phase::Draw, [2, 0, 1, 2]);
    let saga = scenario
        .add_creature(P0, "Birth of the Imperium", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(BIRTH_OF_THE_IMPERIUM)
        .id();
    scenario.with_counter(saga, CounterType::Lore, 2);
    let mut runner = scenario.build();
    let baseline = hand_sizes(&runner);

    // The draw step's priority window is already open, so passing from here runs
    // no draw-step draw.
    for _ in 0..4 {
        runner
            .pass_holding_team()
            .expect("each player passes in the draw step");
    }
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        runner.state().objects[&saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(3)
    );
    assert_eq!(runner.state().stack.len(), 1, "chapter III waits");
    assert_eq!(hand_sizes(&runner), baseline);

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    let [p0, p1, p2, p3] = baseline;
    assert_eq!(hand_sizes(&runner), [p0 + 4, p1, p2, p3]);
}

/// CR 402.1 + CR 109.5: after the cast P0 holds 2 cards. P1 (3) and P3 (4) hold
/// more, P2 (2) ties, and only the caster draws.
///
/// The return clause is still unsupported. The board makes its printed result
/// empty: P0's creature is the only nonland permanent, and P0 chooses it. Today
/// the choice is one cast-time slot over the caster's permanents, so it is
/// declared with the cast.
#[test]
fn consuming_tide_draws_for_each_opponent_with_more_cards_in_hand() {
    let mut scenario = four_player_game(Phase::PreCombatMain, [0, 0, 0, 0]);
    let creature = scenario.add_vanilla(P0, 2, 2);
    for (player, count) in [(P0, 2), (P1, 3), (P2, 2), (P3, 4)] {
        scenario.with_cards_in_hand(player, &vec!["Filler"; count]);
    }
    let tide = scenario
        .add_spell_to_hand_from_oracle(P0, "Consuming Tide", false, CONSUMING_TIDE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(tide).target_object(creature).resolve();

    outcome.assert_zone(&[tide], Zone::Graveyard);
    outcome.assert_zone(&[creature], Zone::Battlefield);
    outcome.assert_hand_drawn(P0, 2);
    for opponent in [P1, P2, P3] {
        outcome.assert_hand_drawn(opponent, 0);
    }
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 119.1 + CR 608.2h: life totals are compared after the loss. P1 (15 to 13)
/// and P3 (10 to 8) have less life than P0 (20), P2 (22 to 20) ties.
#[test]
fn great_unclean_one_creates_a_token_per_opponent_with_less_life() {
    let mut scenario = four_player_game(Phase::PostCombatMain, [0, 0, 0, 0]);
    for (player, life) in [(P0, 20), (P1, 15), (P2, 22), (P3, 10)] {
        scenario.with_life(player, life);
    }
    scenario
        .add_creature(P0, "Great Unclean One", 4, 5)
        .with_subtypes(vec!["Demon"])
        .from_oracle_text(GREAT_UNCLEAN_ONE);
    let mut runner = scenario.build();

    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1, "the end step trigger waits");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());

    assert_eq!([P0, P1, P2, P3].map(|p| runner.life(p)), [20, 13, 20, 8]);
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.is_token)
        .map(|token| {
            (
                token.name.as_str(),
                token.controller,
                token.power(Reader::Outside),
                token.toughness(Reader::Outside),
                token.color.clone(),
                token.card_types.subtypes.clone(),
            )
        })
        .collect();
    let plaguebearer = (
        "Plaguebearer of Nurgle",
        P0,
        Some(1),
        Some(3),
        vec![ManaColor::Black],
        vec!["Demon".to_string()],
    );
    assert_eq!(tokens, [plaguebearer.clone(), plaguebearer]);
}
