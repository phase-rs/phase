//! "Put a card you own from outside the game into your hand" (CR 400.11b):
//! Death Wish, Mastermind's Acquisition and North Wind Avatar, cast from hand
//! with their printed Oracle text.

use std::sync::Arc;

use engine::ai_support;
use engine::game::deck_loading::DeckEntry;
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{
    filter_state_for_unseated_viewer, filter_state_for_viewer, HIDDEN_CARD_NAME,
};
use engine::types::actions::{GameAction, OutsideGameSelection};
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, GameState, OutsideGameChoiceStage, PlayerDeckPool, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DEATH_WISH: &str = "You may put a card you own from outside the game into your hand. You lose half your life, rounded up. Exile Death Wish.";
const MASTERMINDS_ACQUISITION: &str = "Choose one —\n• Search your library for a card, put it into your hand, then shuffle.\n• Put a card you own from outside the game into your hand.";
const NORTH_WIND_AVATAR: &str = "Flying\nWhen this creature enters, if you cast it, you may put a card you own from outside the game into your hand.";
const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";
const BURNING_WISH: &str = "You may reveal a sorcery card you own from outside the game and put it into your hand. Exile Burning Wish.";

const TENDRILS: &str = "Tendrils of Agony";
const GAINS: &str = "Ill-Gotten Gains";

fn sideboard(names: &[&str]) -> Arc<Vec<DeckEntry>> {
    let entry = |name: &&str| DeckEntry {
        card: CardFace {
            name: name.to_string(),
            card_type: CardType {
                core_types: vec![CoreType::Sorcery],
                ..Default::default()
            },
            ..Default::default()
        },
        count: 1,
    };
    Arc::new(names.iter().map(entry).collect())
}

/// `outside` is P0's sideboard. P1 has one too, which P0 is never offered.
fn start(mut scenario: GameScenario, mana: &[ManaType], outside: &[&str]) -> GameRunner {
    scenario.at_phase(Phase::PreCombatMain);
    let unit = |color: &ManaType| ManaUnit::new(*color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, mana.iter().map(unit).collect());
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = [(P0, outside), (P1, &["Duress"][..])]
        .map(|(player, names)| PlayerDeckPool {
            player,
            current_sideboard: sideboard(names),
            ..Default::default()
        })
        .into();
    runner
}

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// The names P0 is offered, with the prompt's count and "up to" flag.
fn offer(state: &GameState) -> (Vec<&str>, usize, bool) {
    match &state.waiting_for {
        WaitingFor::OutsideGameChoice {
            player: P0,
            choices,
            count,
            up_to,
            reveal: false,
            destination: Zone::Hand,
            stage: OutsideGameChoiceStage::Direct,
            ..
        } => (
            choices.iter().map(|c| c.name.as_str()).collect(),
            *count,
            *up_to,
        ),
        other => panic!("expected P0's unrevealed choice from outside the game, got {other:?}"),
    }
}

fn choose(runner: &mut GameRunner, picks: &[usize]) -> Result<ActionResult, EngineError> {
    let pick = |&sideboard_index: &usize| OutsideGameSelection::Sideboard { sideboard_index };
    runner.act(GameAction::ChooseOutsideGameCards {
        selections: picks.iter().map(pick).collect(),
    })
}

fn hand_names(state: &GameState) -> Vec<&str> {
    let hand = &state.players[0].hand;
    hand.iter()
        .map(|id| state.objects[id].name.as_str())
        .collect()
}

fn assert_settled(state: &GameState) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty());
}

/// Casts Death Wish at 7 life and resolves it up to its first prompt. P0 also
/// owns a card in the library, in the graveyard and in exile.
fn cast_death_wish(outside: &[&str]) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.with_life(P0, 7);
    scenario.with_library_top(P0, &["Dark Ritual"]);
    scenario.with_graveyard(P0, &["Doom Blade"]);
    scenario.add_spell_to_exile(P0, "Diabolic Edict", true);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Death Wish", false, DEATH_WISH)
        .with_mana_cost(cost(&[ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    let mut runner = start(scenario, &[ManaType::Black; 3], outside);
    runner.cast(spell).commit().stop_at_optional().resolve();
    (runner, spell)
}

/// Half of 7, rounded up, is 4. Death Wish is exiled, and P0's cards in the
/// library, the graveyard and exile have not moved.
fn assert_death_wish_finished(runner: &GameRunner, spell: ObjectId) {
    let state = runner.state();
    assert_settled(state);
    assert_eq!(runner.life(P0), 3);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(state.objects[&spell].zone, Zone::Exile);
    let p0 = &state.players[0];
    assert_eq!(
        (p0.library.len(), p0.graveyard.len(), state.exile.len()),
        (1, 1, 2)
    );
}

/// Rulings: cards in the library, the graveyard and exile are still in the game
/// and can't be chosen.
#[test]
fn death_wish_puts_the_card_into_hand_then_loses_half_and_exiles() {
    let (mut runner, spell) = cast_death_wish(&[TENDRILS, GAINS]);
    assert_eq!(offer(runner.state()), (vec![TENDRILS, GAINS], 1, true));
    assert_eq!(runner.life(P0), 7);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);

    // CR 608.2c: the instructions are followed in the order written.
    let events = choose(&mut runner, &[1]).unwrap().events;
    let life_lost = events.iter().position(|event| {
        matches!(
            event,
            GameEvent::LifeChanged {
                player_id: P0,
                amount: -4,
                ..
            }
        )
    });
    let exiled = events.iter().position(|event| {
        matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Exile, .. }
            if *object_id == spell)
    });
    assert!(
        life_lost.expect("P0 loses 4 life") < exiled.expect("Death Wish is exiled"),
        "{events:?}"
    );
    assert_eq!(hand_names(runner.state()), [GAINS]);
    assert_death_wish_finished(&runner, spell);
}

/// Ruling: "If you fail to find something, you still lose half your life,
/// rounded up."
#[test]
fn death_wish_choosing_no_card_still_loses_half_and_exiles() {
    let (mut runner, spell) = cast_death_wish(&[TENDRILS]);
    assert_eq!(offer(runner.state()), (vec![TENDRILS], 1, true));
    choose(&mut runner, &[]).unwrap();
    assert!(hand_names(runner.state()).is_empty());
    assert!(runner.state().outside_game_cards_brought_in.is_empty());
    assert_death_wish_finished(&runner, spell);
}

/// CR 609.3: with nothing outside the game, the rest of the spell still happens.
#[test]
fn death_wish_with_nothing_outside_the_game_still_loses_half_and_exiles() {
    let (runner, spell) = cast_death_wish(&[]);
    assert!(hand_names(runner.state()).is_empty());
    assert_death_wish_finished(&runner, spell);

    let (runner, _) = cast_death_wish(&[TENDRILS]);
    assert_eq!(offer(runner.state()), (vec![TENDRILS], 1, true));
}

fn opposing_views(state: &GameState) -> [GameState; 2] {
    [
        filter_state_for_viewer(state, P1),
        filter_state_for_unseated_viewer(state),
    ]
}

fn reveals(result: &ActionResult, name: &str) -> bool {
    result.events.iter().any(|event| {
        matches!(event, GameEvent::CardsRevealed { card_names, .. }
            if card_names.iter().any(|revealed| revealed == name))
    })
}

/// "Put" gives no reveal instruction and the hand is a hidden zone (CR 400.2).
#[test]
fn a_put_card_is_never_shown_to_opponents() {
    let (mut runner, _) = cast_death_wish(&[TENDRILS]);
    assert_eq!(offer(runner.state()).0, [TENDRILS]);
    for view in opposing_views(runner.state()) {
        assert!(offer(&view).0.is_empty());
    }

    let result = choose(&mut runner, &[0]).unwrap();
    assert_settled(runner.state());
    assert!(!result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
    assert!(!result.log_entries.is_empty());
    let log = serde_json::to_string(&result.log_entries).unwrap();
    assert!(!log.contains(TENDRILS), "{log}");

    let own_view = filter_state_for_viewer(runner.state(), P0);
    assert_eq!(hand_names(&own_view), [TENDRILS]);
    for view in opposing_views(runner.state()) {
        assert_eq!(hand_names(&view), [HIDDEN_CARD_NAME]);
        assert!(view.outside_game_cards_brought_in.is_empty());
        assert!(!serde_json::to_string(&view).unwrap().contains(TENDRILS));
    }

    // Burning Wish says "reveal", so the same check finds its card.
    let mut scenario = GameScenario::new();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Burning Wish", false, BURNING_WISH)
        .with_mana_cost(cost(&[ManaCostShard::Red], 1))
        .id();
    let mut runner = start(scenario, &[ManaType::Red; 2], &[TENDRILS]);
    runner.cast(spell).commit().stop_at_optional().resolve();
    assert!(reveals(&choose(&mut runner, &[0]).unwrap(), TENDRILS));
}

/// CR 608.2c: the mode has no "you may", so P0 must take a card.
#[test]
fn masterminds_acquisition_second_mode_must_take_a_card() {
    let mut scenario = GameScenario::new();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Mastermind's Acquisition",
            false,
            MASTERMINDS_ACQUISITION,
        )
        .with_mana_cost(cost(&[ManaCostShard::Black, ManaCostShard::Black], 2))
        .id();
    let mut runner = start(scenario, &[ManaType::Black; 4], &[TENDRILS, GAINS]);
    runner
        .cast(spell)
        .modes(&[1])
        .commit()
        .stop_at_optional()
        .resolve();
    assert_eq!(offer(runner.state()), (vec![TENDRILS, GAINS], 1, false));

    assert!(choose(&mut runner, &[]).is_err());
    let ai_picks: Vec<usize> = ai_support::legal_actions(runner.state())
        .iter()
        .filter_map(|action| match action {
            GameAction::ChooseOutsideGameCards { selections } => Some(selections.len()),
            _ => None,
        })
        .collect();
    assert!(!ai_picks.is_empty() && ai_picks.iter().all(|&picked| picked == 1));

    choose(&mut runner, &[1]).unwrap();
    assert_eq!(hand_names(runner.state()), [GAINS]);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_settled(runner.state());
}

const AVATAR_MANA: [ManaType; 5] = [
    ManaType::Blue,
    ManaType::Blue,
    ManaType::Red,
    ManaType::Red,
    ManaType::Red,
];

fn add_north_wind_avatar(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "North Wind Avatar", 5, 5, NORTH_WIND_AVATAR)
        .with_mana_cost(cost(
            &[ManaCostShard::Blue, ManaCostShard::Blue, ManaCostShard::Red],
            2,
        ))
        .id()
}

/// Casts North Wind Avatar and resolves its trigger up to the first prompt.
fn cast_north_wind_avatar(outside: &[&str]) -> GameRunner {
    let mut scenario = GameScenario::new();
    let avatar = add_north_wind_avatar(&mut scenario);
    let mut runner = start(scenario, &AVATAR_MANA, outside);
    runner.cast(avatar).commit().stop_at_optional().resolve();
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Battlefield);
    runner
}

/// CR 603.5: the trigger's "you may" is asked as it resolves, then the card is
/// chosen. Declining either way leaves the hand as it was.
#[test]
fn north_wind_avatar_cast_puts_a_card_into_hand() {
    let cases: [(Option<&[usize]>, &[&str]); 3] =
        [(Some(&[0]), &[TENDRILS]), (Some(&[]), &[]), (None, &[])];
    for (picks, hand) in cases {
        let mut runner = cast_north_wind_avatar(&[TENDRILS]);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::DecideOptionalEffect {
                accept: picks.is_some(),
            })
            .unwrap();
        if let Some(picks) = picks {
            assert_eq!(offer(runner.state()), (vec![TENDRILS], 1, true));
            choose(&mut runner, picks).unwrap();
        }
        assert_eq!(hand_names(runner.state()), hand);
        assert_settled(runner.state());
    }

    // Nothing outside the game: neither question is asked.
    let runner = cast_north_wind_avatar(&[]);
    assert!(hand_names(runner.state()).is_empty());
    assert_settled(runner.state());
}

/// CR 109.5 + CR 603.4 + CR 110.2b: P0 casts North Wind Avatar and P1 takes the
/// spell with Aethersnatch. It enters under P1's control, but P1 did not cast it, so
/// nothing triggers although both players own a card outside the game.
/// `north_wind_avatar_cast_puts_a_card_into_hand` is the case that does trigger.
#[test]
fn north_wind_avatar_taken_on_the_stack_brings_in_no_card() {
    let mut scenario = GameScenario::new();
    let avatar = add_north_wind_avatar(&mut scenario);
    let snatch = scenario
        .add_spell_to_hand_from_oracle(P1, "Aethersnatch", true, AETHERSNATCH)
        .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 4))
        .id();
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6],
    );
    let mut runner = start(scenario, &AVATAR_MANA, &[TENDRILS]);

    runner.cast(avatar).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(snatch).target_object(avatar).commit();
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "Aethersnatch offers new targets, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&avatar].controller, P1);

    runner.resolve_top();
    let state = runner.state();
    assert_eq!(state.objects[&avatar].zone, Zone::Battlefield);
    assert_eq!(state.objects[&avatar].controller, P1);
    assert_settled(state);
    assert!(state.players[1].hand.is_empty());
    assert!(state.outside_game_cards_brought_in.is_empty());
}
