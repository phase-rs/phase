//! The record behind the end-of-game screen: who left, when, why and with whom (CR 104.3,
//! CR 800.4a), the places in a finished game (CR 104.2c, CR 104.4a, CR 810.8a), and the cards
//! that dealt the most damage (CR 120.1).
//!
//! Every row plays through `GameRunner`. Some read the record the viewers receive, others the
//! running count in the state.

use std::collections::BTreeSet;
use std::sync::Arc;

use engine::analysis::repetition_delta::repetition_states_equal;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::derived_views::{derive_filtered_views, derive_views, ClientGameStateRef};
use engine::game::game_object::{AttachTarget, DisplaySource};
use engine::game::match_flow::{apply_trusted_match_forfeit, apply_trusted_match_settlement};
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::players;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityTag, DamageTargetFilter, DamageTargetPlayerScope, Effect, ManaProduction,
    PreventionAmount, QuantityModification, RedirectionLifetime, ReplacementDefinition, ShieldKind,
    SourceExclusion, TargetFilter, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card::PrintedCardRef;
use engine::types::card_printing::CardPrinting;
use engine::types::counter::CounterType;
use engine::types::display_only::DisplayOnly;
use engine::types::events::{GameEvent, LossReason};
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_record::{
    BlowCause, DamageCount, DamageTally, DepartedPlayer, FinishedGame, GameDeparture, GameRecord,
    LethalCommander, LossTotal, NotedSource, TopCard, TotalBefore,
};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, FaceState, GameState, LoopDetectionMode, ManaChoice,
    PayCostKind, PersistedGameState, PersistedRestoreFinalization, TrustedGameStateEnvelope,
    WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::match_config::{
    DeckCardCount, MatchConfig, MatchForfeitCause, MatchPhase, MatchType,
};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::proposed_event::{CounterPlacement, ProposedEvent};
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn main_phase_game(format: FormatConfig, seats: u8) -> GameRunner {
    let mut scenario = GameScenario::new_with_format(format, seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.build()
}

fn free_for_all(seats: u8) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.build()
}

fn set_life(runner: &mut GameRunner, players: &[PlayerId], life: i32) {
    for seat in runner.state_mut().players.iter_mut() {
        if players.contains(&seat.id) {
            seat.life = life;
        }
    }
}

fn concede(runner: &mut GameRunner, player_id: PlayerId) {
    runner
        .act(GameAction::Concede { player_id })
        .expect("concede");
}

fn pass(runner: &mut GameRunner) {
    runner.pass_holding_team().expect("pass priority");
}

fn assert_over(runner: &GameRunner, drawn: bool) {
    match runner.state().waiting_for {
        WaitingFor::GameOver { winner } => assert_eq!(winner.is_none(), drawn),
        ref other => panic!("reach guard: the game is over, got {other:?}"),
    }
}

fn record(state: &GameState) -> GameRecord {
    derive_views(state, None)
        .game_record
        .expect("something is recorded")
        .as_ref()
        .clone()
}

fn only_result(runner: &GameRunner) -> FinishedGame {
    let record = record(runner.state());
    assert_eq!(record.finished.len(), 1);
    assert_eq!(
        record.departures, record.finished[0].departures,
        "the board still shows the game that ended"
    );
    record.finished[0].clone()
}

/// `(players, place, won)` per standing, in the recorded order.
fn places(result: &FinishedGame) -> Vec<(Vec<PlayerId>, usize, bool)> {
    result
        .standings
        .iter()
        .map(|standing| (standing.players.clone(), standing.place, standing.won))
        .collect()
}

fn lives(result: &FinishedGame) -> Vec<Option<i32>> {
    result
        .standings
        .iter()
        .map(|standing| standing.life)
        .collect()
}

/// `(player, place, with_teammate)` per departed player.
fn departed(departure: &GameDeparture) -> Vec<(PlayerId, Option<usize>, bool)> {
    departure
        .players
        .iter()
        .map(|departed| (departed.player, departed.place, departed.with_teammate))
        .collect()
}

#[test]
fn four_players_are_placed_by_when_they_left() {
    let mut runner = free_for_all(4);
    assert!(derive_views(runner.state(), None).game_record.is_none());

    runner.state_mut().turn_number = 5;
    set_life(&mut runner, &[P3], 17);
    concede(&mut runner, P3);
    let early = record(runner.state());
    assert!(early.finished.is_empty(), "the game goes on");
    assert_eq!(early.departures.len(), 1);
    assert_eq!(early.departures[0].turn, Some(5));
    assert_eq!(departed(&early.departures[0]), [(P3, Some(4), false)]);

    runner.state_mut().turn_number = 8;
    set_life(&mut runner, &[P1, P2], 0);
    // CR 104.3: P1 also lost by drawing from an empty library, in the same check.
    runner.state_mut().players[1].drew_from_empty_library = true;
    pass(&mut runner);
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(result.game_number, 1);
    assert_eq!(result.winners, [P0]);
    assert_eq!(result.turn, Some(8));
    assert!(!result.partial);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 2, false),
            (vec![P3], 4, false),
        ]
    );
    assert_eq!(lives(&result), [Some(20), Some(0), Some(0), Some(17)]);
    assert_eq!(result.departures.len(), 2, "P1 and P2 left together");
    let last = &result.departures[1];
    assert_eq!(last.turn, Some(8));
    assert_eq!(departed(last), [(P1, Some(2), false), (P2, Some(2), false)]);
    assert_eq!(
        last.players[0].reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::DrewFromEmptyLibrary])
    );
    assert_eq!(
        last.players[1].reasons,
        BTreeSet::from([LossReason::LifeTotal])
    );
}

/// CR 810.8b: a conceding head takes the team along. CR 810.8c: at a shared life total of 0
/// the team loses, and the record gives both heads that reason.
#[test]
fn a_two_headed_team_has_one_standing() {
    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4);
    set_life(&mut runner, &[P2], 10);
    concede(&mut runner, P2);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [(vec![P0, P1], 1, true), (vec![P2, P3], 2, false)]
    );
    assert_eq!(
        departed(&result.departures[0]),
        [(P2, Some(2), false), (P3, Some(2), true)]
    );
    assert_eq!(
        lives(&result),
        [Some(30), Some(25)],
        "the team's total, not one head's share"
    );

    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4);
    set_life(&mut runner, &[P2, P3], 0);
    pass(&mut runner);
    assert_over(&runner, false);
    assert_eq!(
        departed(&only_result(&runner).departures[0]),
        [(P2, Some(2), false), (P3, Some(2), false)]
    );
}

/// CR 104.2c: a hero who left earlier wins with the others, so their departure has no place.
#[test]
fn an_archenemy_hero_who_left_earlier_still_wins() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    concede(&mut runner, P3);
    assert_eq!(
        departed(&record(runner.state()).departures[0]),
        [(P3, None, false)]
    );
    set_life(&mut runner, &[P0], 0);
    pass(&mut runner);
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [
            (vec![P1], 1, true),
            (vec![P2], 1, true),
            (vec![P3], 1, true),
            (vec![P0], 4, false),
        ]
    );
    assert_eq!(departed(&result.departures[1]), [(P0, Some(4), false)]);
}

/// CR 104.3g: a losing side shares its place too, whenever its members left.
#[test]
fn heroes_beaten_one_by_one_share_a_place() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    for hero in [P3, P2, P1] {
        concede(&mut runner, hero);
    }
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 2, false),
            (vec![P3], 2, false),
        ]
    );
    let left: Vec<_> = result.departures.iter().flat_map(departed).collect();
    assert_eq!(
        left,
        [(P3, None, false), (P2, None, false), (P1, Some(2), false)],
        "a hero has no place while another is still in"
    );
}

/// The archenemy and one hero leave together while another hero wins: their places differ.
#[test]
fn places_differ_inside_one_departure() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    set_life(&mut runner, &[P0, P1], 0);
    pass(&mut runner);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert_eq!(
        departed(&result.departures[0]),
        [(P0, Some(4), false), (P1, None, false)]
    );
    assert!(result.winners.contains(&P1) && !result.winners.contains(&P0));
}

/// CR 104.4a: everyone who left in the drawing event shares first place; nobody won.
#[test]
fn a_draw_shares_the_best_place() {
    let mut runner = free_for_all(3);
    concede(&mut runner, P1);
    set_life(&mut runner, &[P0, P2], 0);
    pass(&mut runner);
    assert_over(&runner, true);
    let result = only_result(&runner);
    assert!(result.winners.is_empty());
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, false),
            (vec![P2], 1, false),
            (vec![P1], 3, false),
        ]
    );
}

/// CR 104.4d: a side draws together, also with a hero who left earlier.
#[test]
fn a_drawn_archenemy_game_ranks_the_heroes_together() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    concede(&mut runner, P3);
    set_life(&mut runner, &[P0, P1, P2], 0);
    pass(&mut runner);
    assert_over(&runner, true);
    let result = only_result(&runner);
    assert_eq!(result.departures.len(), 2);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, false),
            (vec![P1], 1, false),
            (vec![P2], 1, false),
            (vec![P3], 1, false),
        ]
    );
}

/// A single-Horde game (P0 the Horde) at the survivors' upkeep, with the Horde beaten: its
/// library is empty and it controls no creature.
fn beaten_horde() -> GameState {
    let mut state = GameState::new(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        4,
        42,
    );
    for survivor in [P1, P2, P3] {
        for _ in 0..5 {
            let card = CardId(state.next_object_id);
            create_object(&mut state, card, survivor, "Card".into(), Zone::Library);
        }
    }
    state.turn_number = 5;
    state.phase = Phase::Upkeep;
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state
}

#[test]
fn a_beaten_horde_is_last_without_a_departure() {
    let mut runner = GameRunner::from_state(beaten_horde());
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert!(result.departures.is_empty());
    assert_eq!(
        places(&result),
        [(vec![P1, P2, P3], 1, true), (vec![P0], 2, false)]
    );
    assert_eq!(lives(&result)[1], None, "the Horde has no life total");
}

#[test]
fn a_horde_beaten_with_the_last_survivors_shares_first_place() {
    let mut state = beaten_horde();
    for seat in state.players.iter_mut().filter(|seat| seat.id != P0) {
        seat.life = 0;
    }
    let mut runner = GameRunner::from_state(state);
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert_over(&runner, true);
    assert_eq!(
        places(&only_result(&runner)),
        [(vec![P0], 1, false), (vec![P1, P2, P3], 1, false)]
    );
}

/// The record is public: the same for every seat and for a spectator, and sent once.
#[test]
fn every_viewer_receives_the_same_record() {
    let mut runner = free_for_all(3);
    let wire = |runner: &GameRunner, viewer| {
        serde_json::to_value(ClientGameStateRef::wrap(runner.state(), viewer)).expect("wire")
    };
    assert!(wire(&runner, None)["derived"].get("game_record").is_none());

    concede(&mut runner, P1);
    let expected = serde_json::json!({
        "departures": [{
            "turn": runner.state().turn_number,
            "players": [{
                "player": 1,
                "reasons": ["Conceded"],
                "with_teammate": false,
                "place": 3,
                "life": 20
            }]
        }],
        "finished": []
    });
    for viewer in [None, Some(P0), Some(P1), Some(P2)] {
        let wire = wire(&runner, viewer);
        assert_eq!(
            wire["derived"]["game_record"], expected,
            "viewer {viewer:?}"
        );
        assert!(wire["state"].get("game_record").is_none());
    }

    // The finished game, through the server's route: it derives from the state it filtered.
    concede(&mut runner, P2);
    assert_over(&runner, false);
    let authority = runner.state();
    let expected = record(authority);
    assert_eq!(expected.finished.len(), 1);
    for viewer in [None, Some(P0), Some(P1), Some(P2)] {
        let filtered = match viewer {
            Some(viewer) => filter_state_for_viewer(authority, viewer),
            None => filter_state_for_unseated_viewer(authority),
        };
        assert!(filtered.game_record.is_none());
        let views = derive_filtered_views(authority, &filtered, viewer);
        assert_eq!(views.game_record.as_deref(), Some(&expected));
        assert_eq!(views.shown_result, Some(0));
    }
}

/// A save as the engine's hosts write it.
fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(TrustedGameStateEnvelope::capture(state.clone())).expect("save")
}

/// The checked restore of [`save`], with its finalization.
fn restore(save: serde_json::Value) -> GameState {
    let save: PersistedGameState = serde_json::from_value(save).expect("read the save");
    assert!(matches!(save, PersistedGameState::Trusted(_)));
    save.prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .and_then(|prepared| prepared.finalize_immediately())
        .expect("restore")
}

/// A display-only value always compares equal, so this compares what it holds.
#[test]
fn a_save_keeps_the_record_and_an_older_save_is_marked() {
    let mut runner = free_for_all(4);
    assert!(
        save(runner.state())["state"].get("game_record").is_none(),
        "a game nobody left saves no new key"
    );
    concede(&mut runner, P3);
    let mut saved = save(runner.state());
    let restored = restore(saved.clone());
    assert_eq!(record(&restored).departures.len(), 1);
    assert_eq!(restored.game_record.get(), runner.state().game_record.get());

    saved["state"]
        .as_object_mut()
        .expect("an object")
        .remove("game_record")
        .expect("the key an older version did not write");
    let restored = restore(saved);
    assert!(derive_views(&restored, None).game_record.is_none());

    let mut runner = GameRunner::from_state(restored);
    concede(&mut runner, P2);
    concede(&mut runner, P1);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert!(result.partial, "nobody recorded why P3 left");
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 3, false),
            (vec![P3], 4, false),
        ]
    );
    assert_eq!(lives(&result), [Some(20), Some(20), Some(20), None]);

    // The save of a finished game keeps its result.
    let restored = restore(save(runner.state()));
    assert_eq!(record(&restored).finished, [result]);
    assert_eq!(restored.game_record.get(), runner.state().game_record.get());
    assert_eq!(derive_views(&restored, None).shown_result, Some(0));
}

// The card with the most damage.

const BLUE: ManaType = ManaType::Blue;
const GREEN: ManaType = ManaType::Green;
const RED: ManaType = ManaType::Red;
const WHITE: ManaType = ManaType::White;
const BLACK: ManaType = ManaType::Black;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the card fixture")
}

/// A game in P0's main phase. Four Mountains go under each library, so that no draw empties one.
fn card_game(format: FormatConfig, seats: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(format, seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..seats {
        for _ in 0..4 {
            scenario.add_real_card(PlayerId(seat), "Mountain", Zone::Library, db());
        }
    }
    scenario
}

fn duel() -> GameScenario {
    card_game(FormatConfig::free_for_all(), 2)
}

fn in_hand(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Hand, db())
}

fn on_board(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Battlefield, db())
}

/// Gives `player` priority and `mana`.
fn ready(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
    for &kind in mana {
        let unit = ManaUnit::new(kind, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(player, unit);
    }
}

/// `caster` casts `spell` at `target`, and the stack resolves.
fn cast_at(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    mana: &[ManaType],
    target: TargetRef,
) {
    ready(runner, caster, mana);
    let cast = runner.cast(spell);
    match target {
        TargetRef::Player(player) => cast.target_player(player).resolve(),
        TargetRef::Object(object) => cast.target_object(object).resolve(),
    };
    assert!(runner.state().stack.is_empty(), "reach guard: resolved");
}

fn cast_earthquake(runner: &mut GameRunner, caster: PlayerId, earthquake: ObjectId) {
    ready(runner, caster, &[RED, RED]);
    runner.cast(earthquake).x(1).resolve();
}

/// Plays on, without attackers or blockers, until `done`. Teams draw in candidate order.
fn play_until(runner: &mut GameRunner, what: &str, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..80 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no block");
            }
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                let chosen = *candidates.first().expect("a team draw candidate");
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player: chosen })
                    .expect("choose the next teammate to draw");
            }
            WaitingFor::Priority { .. } => pass(runner),
            other => panic!("unsupported prompt while waiting for {what}: {other:?}"),
        }
    }
    panic!("never reached: {what}");
}

fn declare_attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    declare_attack_on(runner, attackers, P1);
}

fn declare_attack_on(runner: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    play_until(runner, "the attack", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(defender)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("declare the attack");
}

/// P0 attacks P1 with `attackers`, unblocked.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    attack_player(runner, attackers, P1);
}

/// The active player attacks `defender` with `attackers`, unblocked.
fn attack_player(runner: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    declare_attack_on(runner, attackers, defender);
    play_out_combat(runner);
}

/// Until combat is over, or the game.
fn play_out_combat(runner: &mut GameRunner) {
    play_until(runner, "the end of combat", |runner| {
        let state = runner.state();
        state.phase == Phase::PostCombatMain
            || matches!(state.waiting_for, WaitingFor::GameOver { .. })
    });
}

fn next_turn_of(runner: &mut GameRunner, player: PlayerId) {
    let turn = runner.state().turn_number;
    play_until(runner, "the next turn", |runner| {
        let state = runner.state();
        state.turn_number > turn
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
            && state.waiting_for == WaitingFor::Priority { player }
    });
    assert_eq!(runner.state().active_player, player);
}

/// The damage ability `source` shows now.
fn damage_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                *ability.effect,
                Effect::DealDamage { .. } | Effect::DamageEachPlayer { .. }
            )
        })
        .expect("reach guard: a damage ability")
}

/// The ability of `source` that adds two red mana.
fn two_red_mana_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                &*ability.effect,
                Effect::Mana {
                    produced: ManaProduction::Fixed { colors, .. },
                    ..
                } if colors.len() == 2 && colors.iter().all(|color| *color == ManaColor::Red)
            )
        })
        .expect("reach guard: an ability adding two red mana")
}

/// The ability of `source` that creates an emblem.
fn emblem_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::CreateEmblem { .. }))
        .expect("reach guard: an emblem ability")
}

/// P0 activates the damage ability of `source` at P1 and leaves it on the stack.
fn ping(runner: &mut GameRunner, source: ObjectId) {
    ping_player(runner, source, P1);
}

/// P0 activates the damage ability of `source` at `target` and leaves it on the stack.
fn ping_player(runner: &mut GameRunner, source: ObjectId, target: PlayerId) {
    ready(runner, P0, &[]);
    let ability_index = damage_ability(runner, source);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the damage ability");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(target)],
            })
            .expect("target the player");
    }
    assert_eq!(runner.state().stack.len(), 1, "reach guard: it waits");
}

/// Gives the card a printing of its own, as a deck list does.
fn give_printing(runner: &mut GameRunner, id: ObjectId, number: &str) {
    let object = runner.state_mut().objects.get_mut(&id).expect("the card");
    assert!(object.printed_ref.is_some(), "reach guard: a real card");
    let printing = DisplayOnly::new(Some(Arc::new(CardPrinting::owner("tst", number))));
    object.printing = printing.clone();
    object.base_printing = printing;
}

/// P0 casts the card face down for {3} and passes a turn cycle, so it can attack or tap.
fn play_face_down(runner: &mut GameRunner, id: ObjectId) {
    ready(runner, P0, &[BLACK, BLACK, BLACK]);
    let card_id = runner.state().objects[&id].card_id;
    runner
        .act(GameAction::PlayFaceDown {
            object_id: id,
            card_id,
        })
        .expect("play face down");
    runner.advance_until_stack_empty();
    let object = &runner.state().objects[&id];
    assert!(
        object.face_down && object.name.is_empty() && object.zone == Zone::Battlefield,
        "reach guard: face down on the battlefield"
    );
    next_turn_of(runner, P1);
    next_turn_of(runner, P0);
}

/// P0 activates `equipment`'s equip ability onto `creature` at sorcery timing, paying `mana`.
fn equip(runner: &mut GameRunner, equipment: ObjectId, creature: ObjectId, mana: &[ManaType]) {
    let state = runner.state();
    assert_eq!(
        (state.active_player, state.stack.len()),
        (P0, 0),
        "reach guard: equip is activated at sorcery timing"
    );
    assert!(
        matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain),
        "reach guard: P0's main phase"
    );
    let equip_index = runner.state().objects[&equipment]
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Equip))
        .expect("reach guard: an equip ability");
    ready(runner, P0, mana);
    runner
        .activate(equipment, equip_index)
        .target_object(creature)
        .resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(creature)),
        "reach guard: equipped"
    );
}

/// P0 casts Gemrazer for its mutate cost onto `creature` and puts it on top.
fn mutate(runner: &mut GameRunner, gemrazer: ObjectId, creature: ObjectId) {
    ready(runner, P0, &[GREEN, GREEN, GREEN]);
    runner
        .cast(gemrazer)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(creature)
        .resolve();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .expect("put it on top");
    runner.advance_until_stack_empty();
    let pile = &runner.state().objects[&creature];
    assert_eq!(pile.merged_components.len(), 2, "reach guard: merged");
    assert_eq!(pile.name, "Gemrazer");
}

fn row(card: &TopCard) -> (PlayerId, &str, u32) {
    (card.player, card.card.name.as_str(), card.damage)
}

fn rows(cards: &[TopCard]) -> Vec<(PlayerId, &str, u32)> {
    cards.iter().map(row).collect()
}

/// The printed reference of the card face named `face`.
fn printed_ref(face: &str) -> PrintedCardRef {
    let printed = match face {
        // Stored under its card's id, not under its name alone: found through its front.
        "Vicious Verse" => {
            db().get_other_face_by_printed_ref(&printed_ref("Stingerquill Voxmancer"))
        }
        _ => db().get_face_by_name(face),
    };
    engine::game::printed_cards::printed_ref_from_face(printed.expect("a printed face"))
        .expect("a printed card reference")
}

/// Name, damage, card reference and printing of a published row.
type Shown = (String, u32, Option<PrintedCardRef>, Option<CardPrinting>);

/// P1 gives up: P0's top card and the headline as every player gets them.
fn published(mut runner: GameRunner) -> [Option<Shown>; 2] {
    concede(&mut runner, P1);
    let result = only_result(&runner);
    let of_p0 = result.top_cards.iter().find(|row| row.player == P0);
    [of_p0, result.headline_card.as_ref()].map(|row| {
        let row = row?;
        Some((
            row.card.name.clone(),
            row.damage,
            row.card.printed_ref.clone(),
            row.card.printing.as_deref().cloned(),
        ))
    })
}

/// `name` in both result fields, with its own card reference.
fn both_rows(name: &str, damage: u32, printing: Option<&str>) -> [Option<Shown>; 2] {
    let row = Some((
        name.to_owned(),
        damage,
        Some(printed_ref(name)),
        printing.map(|number| CardPrinting::owner("tst", number)),
    ));
    [row.clone(), row]
}

/// The running count of the game on the board.
fn tally(state: &GameState) -> &DamageTally {
    state.damage_tally.get().as_ref().expect("a running count")
}

fn counted(state: &GameState) -> Vec<(PlayerId, &str, u32)> {
    rows(&tally(state).cards)
}

/// The hits of this turn on P1 from `source`, as amounts.
fn hits_from(state: &GameState, source: ObjectId) -> Vec<u32> {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|hit| hit.source_id == source && hit.target == TargetRef::Player(P1))
        .map(|hit| hit.amount)
        .collect()
}

/// The record as `viewer` receives it.
fn record_wire(runner: &GameRunner, viewer: Option<PlayerId>) -> String {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), viewer));
    wire.expect("wire")["derived"]["game_record"].to_string()
}

/// P0 has dealt 6 with two Lightning Bolts and 2 with a Shock, and P1 3 with a Lava Spike on
/// their own turn.
fn bolts_and_a_spike() -> GameRunner {
    let mut scenario = duel();
    let bolts = [(); 2].map(|()| in_hand(&mut scenario, P0, "Lightning Bolt"));
    let shock = in_hand(&mut scenario, P0, "Shock");
    let spike = in_hand(&mut scenario, P1, "Lava Spike");
    let mut runner = scenario.build();
    for spell in [bolts[0], shock, bolts[1]] {
        cast_at(&mut runner, P0, spell, &[RED], TargetRef::Player(P1));
    }
    next_turn_of(&mut runner, P1);
    cast_at(&mut runner, P1, spike, &[RED], TargetRef::Player(P0));
    assert_eq!((runner.life(P0), runner.life(P1)), (17, 12));
    runner
}

/// CR 120.1: cards of one name are added up for the player who controlled them.
#[test]
fn the_top_card_is_the_name_with_the_most_damage() {
    let mut runner = bolts_and_a_spike();
    concede(&mut runner, P1);
    let result = only_result(&runner);
    assert_eq!(
        rows(&result.top_cards),
        [(P0, "Lightning Bolt", 6), (P1, "Lava Spike", 3)]
    );
    assert_eq!(
        result.headline_card.as_ref().map(row),
        Some((P0, "Lightning Bolt", 6))
    );
    assert_eq!(result.damage_count, DamageCount::Complete);
}

#[test]
fn a_tie_goes_to_the_card_that_dealt_damage_first() {
    for order in [
        ["Lightning Bolt", "Lava Spike"],
        ["Lava Spike", "Lightning Bolt"],
    ] {
        let mut scenario = duel();
        let spells = order.map(|name| in_hand(&mut scenario, P0, name));
        let mut runner = scenario.build();
        for spell in spells {
            cast_at(&mut runner, P0, spell, &[RED], TargetRef::Player(P1));
        }
        assert_eq!(counted(runner.state()).len(), 2);
        concede(&mut runner, P1);
        let result = only_result(&runner);
        assert_eq!(rows(&result.top_cards), [(P0, order[0], 3)]);
        assert_eq!(
            result.headline_card.as_ref().map(row),
            Some((P0, order[0], 3))
        );
    }
}

/// The headline is the best card of the winning side only, and a draw has none.
#[test]
fn the_headline_is_the_best_card_of_a_winning_player_only() {
    let mut runner = bolts_and_a_spike();
    concede(&mut runner, P0);
    let result = only_result(&runner);
    assert_eq!(
        rows(&result.top_cards),
        [(P0, "Lightning Bolt", 6), (P1, "Lava Spike", 3)]
    );
    assert_eq!(
        result.headline_card.as_ref().map(row),
        Some((P1, "Lava Spike", 3))
    );

    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 17, "reach guard: P0 hit P1");
    concede(&mut runner, P0);
    let result = only_result(&runner);
    assert_eq!(rows(&result.top_cards), [(P0, "Lightning Bolt", 3)]);
    assert_eq!(result.headline_card.as_ref().map(row), None);

    let mut scenario = duel();
    scenario.with_life(P0, 1);
    scenario.with_life(P1, 1);
    let earthquake = in_hand(&mut scenario, P0, "Earthquake");
    let mut runner = scenario.build();
    cast_earthquake(&mut runner, P0, earthquake);
    assert_over(&runner, true);
    let result = only_result(&runner);
    assert_eq!(rows(&result.top_cards), [(P0, "Earthquake", 1)]);
    assert_eq!(result.headline_card.as_ref().map(row), None);
}

/// CR 104.2c: a hero who left earlier is still on the winning side and can give the headline.
#[test]
fn a_hero_who_left_earlier_still_gives_the_headline() {
    let mut scenario = card_game(FormatConfig::archenemy(), 4);
    let bolt = in_hand(&mut scenario, P3, "Lightning Bolt");
    let mut runner = scenario.build();
    cast_at(&mut runner, P3, bolt, &[RED], TargetRef::Player(P0));
    assert_eq!(runner.life(P0), 37, "reach guard: the Bolt hit");
    concede(&mut runner, P3);
    concede(&mut runner, P0);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [
            (vec![P1], 1, true),
            (vec![P2], 1, true),
            (vec![P3], 1, true),
            (vec![P0], 4, false),
        ]
    );
    assert_eq!(rows(&result.top_cards), [(P3, "Lightning Bolt", 3)]);
    assert_eq!(
        result.headline_card.as_ref().map(row),
        Some((P3, "Lightning Bolt", 3))
    );
}

/// CR 120.1 + CR 120.8: the damage that was dealt counts, not the damage a source would have
/// dealt, nor the life it cost.
#[test]
fn only_damage_that_reaches_an_opponent_counts() {
    // Furnace of Rath doubles it.
    let mut scenario = duel();
    on_board(&mut scenario, P0, "Furnace of Rath");
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 6)]);

    // Healing Salve prevents it.
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let salve = in_hand(&mut scenario, P1, "Healing Salve");
    let mut runner = scenario.build();
    ready(&mut runner, P0, &[RED]);
    runner.cast(bolt).target_player(P1).commit();
    ready(&mut runner, P1, &[WHITE]);
    runner.cast(salve).modes(&[1]).target_player(P1).resolve();
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), 18, "reach guard: the Bolt was prevented");
    assert_eq!(counted(runner.state()), [(P0, "Shock", 2)]);

    // CR 702.90b: infect deals its damage to a player as poison counters.
    let mut scenario = duel();
    let elf = on_board(&mut scenario, P0, "Glistener Elf");
    let mut runner = scenario.build();
    attack(&mut runner, &[elf]);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().players[1].poison_counters, 1);
    assert_eq!(counted(runner.state()), [(P0, "Glistener Elf", 1)]);

    // Neither the caster nor a creature is an opponent.
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P1, "Grizzly Bears");
    let earthquake = in_hand(&mut scenario, P0, "Earthquake");
    let mut runner = scenario.build();
    cast_earthquake(&mut runner, P0, earthquake);
    assert_eq!((runner.life(P0), runner.life(P1)), (19, 19));
    assert_eq!(
        runner.state().objects[&bears].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(counted(runner.state()), [(P0, "Earthquake", 1)]);
}

/// Redirection to a creature is not damage dealt to an opponent, so the count leaves it out.
#[test]
fn damage_redirected_to_a_creature_is_not_counted() {
    let mut scenario = duel();
    let giant = on_board(&mut scenario, P1, "Palisade Giant");
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 20, "reach guard: Giant took it");
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(counted(runner.state()).is_empty());
}

/// CR 102.3: a teammate is no opponent. The headline is the winning side's card that dealt its
/// damage first, whichever head controlled it.
#[test]
fn a_team_shares_its_headline_and_its_opponents() {
    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let earthquake = in_hand(&mut scenario, P0, "Earthquake");
    let mut runner = scenario.build();
    cast_earthquake(&mut runner, P0, earthquake);
    assert_eq!(runner.state().damage_dealt_this_turn.len(), 4);
    assert_eq!(counted(runner.state()), [(P0, "Earthquake", 2)]);

    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let spike = in_hand(&mut scenario, P0, "Lava Spike");
    let bolt = in_hand(&mut scenario, P1, "Lightning Bolt");
    let mut runner = scenario.build();
    cast_at(&mut runner, P1, bolt, &[RED], TargetRef::Player(P2));
    cast_at(&mut runner, P0, spike, &[RED], TargetRef::Player(P2));
    concede(&mut runner, P2);
    let result = only_result(&runner);
    assert_eq!(
        rows(&result.top_cards),
        [(P0, "Lava Spike", 3), (P1, "Lightning Bolt", 3)]
    );
    assert_eq!(
        result.headline_card.as_ref().map(row),
        Some((P1, "Lightning Bolt", 3))
    );
}

#[test]
fn a_stolen_creatures_damage_counts_for_the_thief() {
    let mut scenario = duel();
    let giant = on_board(&mut scenario, P1, "Hill Giant");
    let treason = in_hand(&mut scenario, P0, "Act of Treason");
    let mut runner = scenario.build();
    cast_at(
        &mut runner,
        P0,
        treason,
        &[RED, RED, RED],
        TargetRef::Object(giant),
    );
    attack(&mut runner, &[giant]);
    assert_eq!(counted(runner.state()), [(P0, "Hill Giant", 3)]);
}

/// CR 707.2: a copy is seen as the card it copies. Its printing is its own card's, which nobody
/// sees on the battlefield.
#[test]
fn a_copy_is_shown_as_the_card_it_copies() {
    let mut scenario = duel();
    let giant = on_board(&mut scenario, P1, "Hill Giant");
    let clone = in_hand(&mut scenario, P0, "Clone");
    let mut runner = scenario.build();
    give_printing(&mut runner, giant, "1");
    give_printing(&mut runner, clone, "2");
    let copied = runner.state().objects[&giant].printed_ref.clone();
    assert_ne!(copied, runner.state().objects[&clone].printed_ref);

    ready(&mut runner, P0, &[BLUE; 4]);
    runner.cast(clone).commit();
    runner.pass_both_players();
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("enter as a copy");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(giant)),
        })
        .expect("copy Hill Giant");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[clone]);
    assert_eq!(hits_from(runner.state(), clone), [3]);

    assert_eq!(counted(runner.state()), [(P0, "Hill Giant", 3)]);
    let card = &tally(runner.state()).cards[0].card;
    assert_eq!(card.printed_ref, copied);
    assert_eq!(card.printing, None);
}

/// Two copies of a card share a row, which shows the copy that hit first.
#[test]
fn a_row_keeps_the_printing_of_its_first_hit() {
    let mut scenario = duel();
    let first = in_hand(&mut scenario, P0, "Lightning Bolt");
    let second = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    give_printing(&mut runner, first, "1");
    give_printing(&mut runner, second, "2");
    for bolt in [first, second] {
        cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    }
    assert_eq!(runner.life(P1), 14, "reach guard: both Bolts hit");
    assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 6)]);
    let card = &tally(runner.state()).cards[0].card;
    assert_eq!(
        card.printing.as_deref(),
        Some(&CardPrinting::owner("tst", "1"))
    );
    assert_eq!(published(runner), both_rows("Lightning Bolt", 6, Some("1")));
}

/// CR 707.10: a copy of a spell has no card, so the row it starts names none of its printings.
#[test]
fn a_twincast_bolt_hits_first_without_the_originals_printing() {
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let twincast = in_hand(&mut scenario, P0, "Twincast");
    let mut runner = scenario.build();
    give_printing(&mut runner, bolt, "1");
    give_printing(&mut runner, twincast, "2");
    ready(&mut runner, P0, &[RED, BLUE, BLUE]);
    runner.cast(bolt).target_player(P1).commit();
    runner.cast(twincast).target_object(bolt).commit();
    runner.pass_both_players();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
        "reach guard: Twincast asks for the copy's targets, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep the copy's target");
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach guard: the Bolt and its copy wait"
    );
    runner.resolve_top();
    assert_eq!(runner.life(P1), 17, "reach guard: the copy hit");
    assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 3)]);
    runner.resolve_top();
    assert_eq!(runner.life(P1), 14, "reach guard: the original hit");
    assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 6)]);
    assert_eq!(published(runner), both_rows("Lightning Bolt", 6, None));
}

/// CR 707.10: the printing is that of a card, so only a card that shows its own face has one in
/// the result. Every card in these games has a printing.
#[test]
fn only_a_card_showing_its_own_face_has_its_printing() {
    type Game = fn() -> GameRunner;
    let games: [(&str, Game, &str, u32, Option<&str>); 13] = [
        ("card", ordinary_attack_hit, "Grizzly Bears", 2, Some("1")),
        (
            "copied creature spell",
            copied_permanent_spell_token_hit,
            "Grizzly Bears",
            2,
            None,
        ),
        ("token copy", token_copy_hit, "Grizzly Bears", 2, None),
        ("Clone", clone_hit, "Grizzly Bears", 2, None),
        (
            "copied activation",
            copied_activated_ability_hit,
            "Prodigal Sorcerer",
            2,
            Some("1"),
        ),
        (
            "copied trigger",
            copied_triggered_ability_hit,
            "Guttersnipe",
            4,
            Some("1"),
        ),
        ("cast copy of a card", cast_card_copy_hit, "Shock", 2, None),
        (
            "back face",
            transformed_back_face_hit,
            "Stonewing Antagonizer",
            4,
            Some("1"),
        ),
        ("Adventure", adventure_spell_hit, "Stomp", 2, Some("1")),
        (
            "prepare spell",
            prepared_spell_copy_hit,
            "Vicious Verse",
            1,
            None,
        ),
        (
            "melded",
            melded_permanent_hit,
            "Brisela, Voice of Nightmares",
            9,
            None,
        ),
        ("merged", merged_permanent_hit, "Gemrazer", 4, None),
        (
            "emblem of a copied planeswalker spell",
            copied_planeswalker_token_emblem_hit,
            "Chandra, Torch of Defiance",
            5,
            None,
        ),
    ];
    // Every game reports, also after another one stopped.
    let wrong: Vec<String> = games
        .into_iter()
        .filter_map(|(label, play, name, damage, printing)| {
            match std::panic::catch_unwind(|| published(play())) {
                Ok(found) if found == both_rows(name, damage, printing) => None,
                Ok(found) => Some(format!("{label}: {found:?}")),
                Err(_) => Some(format!("{label}: the game stopped, its panic is above")),
            }
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Resolves the stack; copies keep their targets.
fn resolve_with_copies(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    while matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        runner
            .act(GameAction::KeepAllCopyTargets)
            .expect("keep the copy's targets");
        runner.advance_until_stack_empty();
    }
}

/// P0 copies the stack entry `original` with the ability of `artifact` whose text has `text`.
fn copy_with(runner: &mut GameRunner, artifact: ObjectId, text: &str, original: ObjectId) {
    let ability_index = runner.state().objects[&artifact]
        .abilities
        .iter()
        .position(|ability| {
            matches!(*ability.effect, Effect::CopySpell { .. })
                && ability
                    .description
                    .as_deref()
                    .is_some_and(|description| description.contains(text))
        })
        .expect("reach guard: an ability that copies");
    runner
        .act(GameAction::ActivateAbility {
            source_id: artifact,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the artifact");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(original)],
            })
            .expect("target the original");
    }
    resolve_with_copies(runner);
}

fn token_named(runner: &GameRunner, name: &str) -> ObjectId {
    let state = runner.state();
    let mut tokens = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && state.objects[id].name == name);
    let token = tokens.next().expect("reach guard: a token");
    assert_eq!(tokens.next(), None, "reach guard: one token");
    token
}

fn ordinary_attack_hit() -> GameRunner {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    give_printing(&mut runner, bears, "1");
    attack(&mut runner, &[bears]);
    assert_eq!(runner.life(P1), 18);
    runner
}

/// CR 707.10f: a copied permanent spell becomes a token permanent.
fn copied_permanent_spell_token_hit() -> GameRunner {
    let mut scenario = duel();
    let bears = in_hand(&mut scenario, P0, "Grizzly Bears");
    let major = in_hand(&mut scenario, P0, "Double Major");
    let mut runner = scenario.build();
    give_printing(&mut runner, bears, "1");
    give_printing(&mut runner, major, "2");
    ready(&mut runner, P0, &[GREEN, GREEN]);
    runner.cast(bears).commit();
    ready(&mut runner, P0, &[GREEN, BLUE]);
    runner.cast(major).target_object(bears).commit();
    runner.advance_until_stack_empty();
    let token = token_named(&runner, "Grizzly Bears");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[token]);
    assert_eq!(runner.life(P1), 18);
    runner
}

fn token_copy_hit() -> GameRunner {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let counterpart = in_hand(&mut scenario, P0, "Cackling Counterpart");
    let mut runner = scenario.build();
    give_printing(&mut runner, bears, "1");
    give_printing(&mut runner, counterpart, "2");
    cast_at(
        &mut runner,
        P0,
        counterpart,
        &[BLUE; 3],
        TargetRef::Object(bears),
    );
    let token = token_named(&runner, "Grizzly Bears");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[token]);
    assert_eq!(runner.life(P1), 18);
    runner
}

fn clone_hit() -> GameRunner {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let clone = in_hand(&mut scenario, P0, "Clone");
    let mut runner = scenario.build();
    give_printing(&mut runner, bears, "1");
    give_printing(&mut runner, clone, "2");
    ready(&mut runner, P0, &[BLUE; 4]);
    runner.cast(clone).commit();
    runner.pass_both_players();
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("enter as a copy");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("copy Grizzly Bears");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[clone]);
    assert_eq!(runner.life(P1), 18);
    runner
}

/// CR 707.10b: a copied ability keeps the original ability's source.
fn copied_activated_ability_hit() -> GameRunner {
    let mut scenario = duel();
    let sorcerer = on_board(&mut scenario, P0, "Prodigal Sorcerer");
    let engine = on_board(&mut scenario, P0, "Lithoform Engine");
    let mut runner = scenario.build();
    give_printing(&mut runner, sorcerer, "1");
    give_printing(&mut runner, engine, "2");
    ready(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    ping(&mut runner, sorcerer);
    let ping_id = runner.state().stack.back().expect("the ping").id;
    copy_with(&mut runner, engine, "activated or triggered", ping_id);
    assert_eq!(runner.life(P1), 18, "reach guard: both pings hit");
    runner
}

/// CR 707.10b: a copied ability keeps the original ability's source.
fn copied_triggered_ability_hit() -> GameRunner {
    let mut scenario = duel();
    let snipe = on_board(&mut scenario, P0, "Guttersnipe");
    let resonator = on_board(&mut scenario, P0, "Strionic Resonator");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    give_printing(&mut runner, snipe, "1");
    give_printing(&mut runner, resonator, "2");
    give_printing(&mut runner, shock, "3");
    ready(
        &mut runner,
        P0,
        &[RED, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(shock).target_player(P1).commit();
    let trigger = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == snipe)
        .expect("reach guard: Guttersnipe triggered")
        .id;
    copy_with(&mut runner, resonator, "triggered ability", trigger);
    assert_eq!(
        runner.life(P1),
        14,
        "reach guard: Shock and both triggers hit"
    );
    runner
}

/// CR 707.12: a copy of a card is created in its zone and then cast.
fn cast_card_copy_hit() -> GameRunner {
    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mastery = in_hand(&mut scenario, P0, "Mizzix's Mastery");
    let bears = on_board(&mut scenario, P1, "Grizzly Bears");
    let mut runner = scenario.build();
    give_printing(&mut runner, shock, "1");
    give_printing(&mut runner, mastery, "2");
    give_printing(&mut runner, bears, "3");
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Object(bears));
    ready(&mut runner, P0, &[RED; 4]);
    runner.cast(mastery).target_object(shock).commit();
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => pass(&mut runner),
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("cast the copy");
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert!(cards.contains(&shock), "reach guard: Shock offered");
                runner
                    .act(GameAction::SelectCards { cards: vec![shock] })
                    .expect("cast the copy");
            }
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("target P1 with the copy");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert_eq!(runner.life(P1), 18, "reach guard: only the copy hit");
    runner
}

fn transformed_back_face_hit() -> GameRunner {
    let mut scenario = duel();
    let gargoyle = on_board(&mut scenario, P0, "Thraben Gargoyle");
    let mut runner = scenario.build();
    give_printing(&mut runner, gargoyle, "1");
    let transform = runner.state().objects[&gargoyle]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::Transform { .. }))
        .expect("reach guard: Thraben Gargoyle can transform");
    ready(&mut runner, P0, &[ManaType::Colorless; 6]);
    runner.activate(gargoyle, transform).resolve();
    let object = &runner.state().objects[&gargoyle];
    assert_eq!(object.name, "Stonewing Antagonizer");
    assert!(object.transformed);
    attack(&mut runner, &[gargoyle]);
    assert_eq!(runner.life(P1), 16);
    runner
}

fn adventure_spell_hit() -> GameRunner {
    let mut scenario = duel();
    let giant = in_hand(&mut scenario, P0, "Bonecrusher Giant");
    let mut runner = scenario.build();
    give_printing(&mut runner, giant, "1");
    ready(&mut runner, P0, &[RED, RED]);
    runner
        .cast(giant)
        .adventure_face(false)
        .target_player(P1)
        .resolve();
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
    runner
}

/// CR 723.3c: a prepared permanent's prepare spell is a copy in exile. Stingerquill Voxmancer
/// becomes prepared at its controller's upkeep; its spell is Vicious Verse.
fn prepared_spell_copy_hit() -> GameRunner {
    let mut scenario = duel();
    let voxmancer = on_board(&mut scenario, P0, "Stingerquill Voxmancer");
    let mut runner = scenario.build();
    give_printing(&mut runner, voxmancer, "1");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    assert!(
        runner.state().objects[&voxmancer].prepared.is_some(),
        "reach guard: prepared"
    );
    ready(&mut runner, P0, &[BLACK]);
    runner
        .act(GameAction::CastPreparedCopy { source: voxmancer })
        .expect("cast the prepared copy");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target P1");
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 19, "reach guard: Vicious Verse hit");
    runner
}

fn melded_permanent_hit() -> GameRunner {
    let mut scenario = duel();
    let gisela = on_board(&mut scenario, P0, "Gisela, the Broken Blade");
    let bruna = on_board(&mut scenario, P0, "Bruna, the Fading Light");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    give_printing(&mut runner, gisela, "1");
    give_printing(&mut runner, bruna, "2");
    play_until(&mut runner, "the meld", |runner| {
        runner.state().objects[&gisela].name == "Brisela, Voice of Nightmares"
    });
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[gisela]);
    assert_eq!(runner.life(P1), 11, "reach guard: Brisela hit for 9");
    runner
}

fn merged_permanent_hit() -> GameRunner {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let gemrazer = in_hand(&mut scenario, P0, "Gemrazer");
    let mut runner = scenario.build();
    give_printing(&mut runner, bears, "1");
    give_printing(&mut runner, gemrazer, "2");
    mutate(&mut runner, gemrazer, bears);
    attack(&mut runner, &[bears]);
    assert_eq!(runner.life(P1), 16);
    runner
}

fn copied_planeswalker_token_emblem_hit() -> GameRunner {
    let mut scenario = duel();
    let chandra = in_hand(&mut scenario, P0, "Chandra, Torch of Defiance");
    let engine = on_board(&mut scenario, P0, "Lithoform Engine");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    give_printing(&mut runner, chandra, "1");
    give_printing(&mut runner, engine, "2");
    give_printing(&mut runner, shock, "3");
    ready(
        &mut runner,
        P0,
        &[
            RED,
            RED,
            RED,
            RED,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(chandra).commit();
    copy_with(&mut runner, engine, "permanent spell", chandra);
    let token = match runner.state().waiting_for.clone() {
        WaitingFor::ChooseLegend { candidates, .. } => *candidates
            .iter()
            .find(|&&id| runner.state().objects[&id].is_token)
            .expect("reach guard: the copy made a token"),
        other => panic!("expected the legend rule for two Chandras, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseLegend { keep: token })
        .expect("keep the token copy");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&token].loyalty(Reader::Outside),
        Some(4),
        "reach guard: the token entered with four loyalty"
    );
    let plus_two_red = two_red_mana_ability(&runner, token);
    let ultimate = emblem_ability(&runner, token);
    for _ in 0..4 {
        ready(&mut runner, P0, &[]);
        runner.activate(token, plus_two_red).resolve();
        next_turn_of(&mut runner, P1);
        next_turn_of(&mut runner, P0);
    }
    ready(&mut runner, P0, &[]);
    runner.activate(token, ultimate).resolve();
    // The maker is still there; the emblem of a token that left has no printing anyway.
    assert!(runner.state().battlefield.contains(&token));
    assert_eq!(
        runner.state().objects[&token].loyalty(Reader::Outside),
        Some(1)
    );
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 13, "reach guard: emblem then Shock hit");
    runner
}

/// CR 608.2h: a source that left is counted under the name it left with, and without its own
/// printing.
#[test]
fn tokens_and_departed_sources_keep_their_names() {
    let mut scenario = duel();
    let siege_gang = on_board(&mut scenario, P0, "Siege-Gang Commander");
    let sorcerer = on_board(&mut scenario, P0, "Prodigal Sorcerer");
    let unsummon = in_hand(&mut scenario, P0, "Unsummon");
    let command = in_hand(&mut scenario, P0, "Krenko's Command");
    let mut runner = scenario.build();
    give_printing(&mut runner, siege_gang, "1");
    assert!(
        runner.state().objects[&siege_gang].printing.get().is_some(),
        "reach guard: Siege-Gang Commander has a printing"
    );
    ready(&mut runner, P0, &[RED, RED]);
    runner.cast(command).resolve();
    let goblins: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    assert_eq!(goblins.len(), 2, "reach guard: {goblins:?}");
    let goblin = &runner.state().objects[&goblins[0]];
    let goblin_art = (goblin.token_image_ref.clone(), goblin.token_art.clone());
    assert!(goblin_art.0.is_some(), "reach guard: a known token");
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &goblins);

    let siege_ref = runner.state().objects[&siege_gang].printed_ref.clone();
    ready(&mut runner, P0, &[RED, RED]);
    let ability = damage_ability(&runner, siege_gang);
    runner
        .activate(siege_gang, ability)
        .pay_with(&[siege_gang])
        .target_player(P1)
        .resolve();
    assert_eq!(runner.state().objects[&siege_gang].zone, Zone::Graveyard);

    ping(&mut runner, sorcerer);
    cast_at(
        &mut runner,
        P0,
        unsummon,
        &[BLUE],
        TargetRef::Object(sorcerer),
    );
    assert_eq!(runner.state().objects[&sorcerer].zone, Zone::Hand);
    assert_eq!(runner.life(P1), 15);

    assert_eq!(
        counted(runner.state()),
        [
            (P0, "Goblin", 2),
            (P0, "Siege-Gang Commander", 2),
            (P0, "Prodigal Sorcerer", 1)
        ]
    );
    let cards = &tally(runner.state()).cards;
    assert_eq!(cards[0].card.display_source, DisplaySource::Token);
    let goblin = &cards[0].card;
    assert_eq!(
        (goblin.token_image_ref.clone(), goblin.token_art.clone()),
        goblin_art
    );
    assert_eq!(cards[1].card.display_source, DisplaySource::Card);
    assert!(siege_ref.is_some());
    assert_eq!(cards[1].card.printed_ref, siege_ref);
    assert_eq!(cards[1].card.printing, None);
}

/// CR 608.2h: a token made and sacrificed in one turn counts, although its creation is recorded
/// in that turn too.
#[test]
fn a_token_sacrificed_in_the_turn_it_was_made_counts() {
    let mut scenario = duel();
    let fanatic = on_board(&mut scenario, P0, "Mogg Fanatic");
    let counterpart = in_hand(&mut scenario, P0, "Cackling Counterpart");
    let mut runner = scenario.build();
    give_printing(&mut runner, fanatic, "1");
    cast_at(
        &mut runner,
        P0,
        counterpart,
        &[BLUE; 3],
        TargetRef::Object(fanatic),
    );
    let token = token_named(&runner, "Mogg Fanatic");
    ping(&mut runner, token);
    assert!(
        !runner.state().battlefield.contains(&token),
        "reach guard: sacrificed"
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 19, "reach guard: it hit");
    assert_eq!(published(runner), both_rows("Mogg Fanatic", 1, None));
}

/// CR 608.2h: a token that left is still counted with its own picture.
#[test]
fn the_picture_of_a_token_that_left_is_kept() {
    let mut scenario = duel();
    let longbow = on_board(&mut scenario, P0, "Viridian Longbow");
    let command = in_hand(&mut scenario, P0, "Krenko's Command");
    let shock = in_hand(&mut scenario, P1, "Shock");
    let mut runner = scenario.build();
    ready(&mut runner, P0, &[RED, RED]);
    runner.cast(command).resolve();
    let goblins: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    assert_eq!(goblins.len(), 2, "reach guard: two Goblins");
    let goblin = goblins[0];
    let art = runner.state().objects[&goblin].token_image_ref.clone();
    assert!(art.is_some(), "reach guard: a known token");
    equip(&mut runner, longbow, goblin, &[RED; 3]);
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    assert_eq!(runner.life(P1), 20, "reach guard: no Goblin hit");
    ping(&mut runner, goblin);
    cast_at(&mut runner, P1, shock, &[RED], TargetRef::Object(goblin));
    let state = runner.state();
    assert!(
        !state.battlefield.contains(&goblin),
        "reach guard: the Goblin died"
    );
    assert_eq!(hits_from(state, goblin), [1]);
    assert_eq!(runner.life(P1), 19);
    assert_eq!(counted(state), [(P0, "Goblin", 1)]);
    let card = &tally(state).cards[0].card;
    assert_eq!(card.display_source, DisplaySource::Token);
    assert_eq!(card.token_image_ref, art);
}

/// CR 708.2a + CR 708.5: a face-down creature has no name, and only its controller may look at
/// it. Two games that differ only in which card it is send the same bytes.
#[test]
fn a_face_down_creature_is_left_out_without_a_trace() {
    let sent = ["Willbender", "Dragon's Eye Savants"].map(|hidden| {
        let mut scenario = duel();
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        let hidden = in_hand(&mut scenario, P0, hidden);
        let mut runner = scenario.build();
        give_printing(&mut runner, hidden, "1");
        play_face_down(&mut runner, hidden);
        attack(&mut runner, &[hidden, bears]);
        assert_eq!(runner.life(P1), 16, "reach guard: both hit");
        assert_eq!(hits_from(runner.state(), hidden), [2]);
        assert_eq!(counted(runner.state()), [(P0, "Grizzly Bears", 2)]);
        concede(&mut runner, P1);
        assert_eq!(
            rows(&only_result(&runner).top_cards),
            [(P0, "Grizzly Bears", 2)]
        );
        record_wire(&runner, None)
    });
    assert_eq!(sent[0], sent[1]);
}

/// CR 612.8 + CR 708.5: an effect can name a face-down creature, but which card it is stays
/// hidden. The owner, the opponent and a spectator receive the same bytes, whichever card it is.
#[test]
fn a_face_down_creature_with_a_given_name_is_left_out_without_a_trace() {
    let sent = [("Willbender", "1"), ("Dragon's Eye Savants", "2")].map(|(hidden, number)| {
        let mut scenario = duel();
        let hidden = in_hand(&mut scenario, P0, hidden);
        let aura = in_hand(&mut scenario, P0, "Witness Protection");
        let mut runner = scenario.build();
        give_printing(&mut runner, hidden, number);
        play_face_down(&mut runner, hidden);
        cast_at(&mut runner, P0, aura, &[BLUE], TargetRef::Object(hidden));
        attack(&mut runner, &[hidden]);
        let state = runner.state();
        assert!(state.objects[&hidden].face_down);
        let hit = state
            .damage_dealt_this_turn
            .iter()
            .find(|hit| hit.source_id == hidden)
            .expect("reach guard: it hit");
        assert_eq!(
            (hit.source_name.as_str(), hit.amount),
            ("Legitimate Businessperson", 1)
        );
        assert!(counted(state).is_empty());
        concede(&mut runner, P1);
        assert!(only_result(&runner).top_cards.is_empty());
        [Some(P0), Some(P1), None].map(|viewer| record_wire(&runner, viewer))
    });
    assert_eq!(sent[0], sent[1]);
    assert!(sent[0].iter().all(|wire| *wire == sent[0][0]));
}

#[test]
fn a_creature_turned_face_up_counts_from_then_on() {
    let mut scenario = duel();
    let willbender = in_hand(&mut scenario, P0, "Willbender");
    let mut runner = scenario.build();
    play_face_down(&mut runner, willbender);
    attack(&mut runner, &[willbender]);
    assert_eq!(runner.life(P1), 18);
    assert!(counted(runner.state()).is_empty());

    ready(&mut runner, P0, &[BLUE, BLUE]);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: willbender,
            x: Some(0),
        })
        .expect("turn it face up");
    runner.advance_until_stack_empty();
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    attack(&mut runner, &[willbender]);
    assert_eq!(runner.life(P1), 17);
    assert_eq!(counted(runner.state()), [(P0, "Willbender", 1)]);
}

/// CR 708.9: a face-down creature is revealed as it dies, but it dealt its damage as a creature
/// without a name.
#[test]
fn a_creature_that_died_face_down_is_left_out() {
    let mut scenario = duel();
    let willbender = in_hand(&mut scenario, P0, "Willbender");
    let longbow = on_board(&mut scenario, P0, "Viridian Longbow");
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let shock = in_hand(&mut scenario, P1, "Shock");
    let mut runner = scenario.build();
    play_face_down(&mut runner, willbender);
    equip(&mut runner, longbow, willbender, &[RED; 3]);
    ping(&mut runner, willbender);
    cast_at(
        &mut runner,
        P1,
        shock,
        &[RED],
        TargetRef::Object(willbender),
    );
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));

    let state = runner.state();
    let card = &state.objects[&willbender];
    assert_eq!(
        (card.zone, card.face_down, card.name.as_str()),
        (Zone::Graveyard, false, "Willbender")
    );
    assert_eq!(hits_from(state, willbender), [1]);
    assert_eq!(runner.life(P1), 16);
    assert!(state
        .zone_changes_this_turn
        .iter()
        .any(|change| change.object_id == willbender
            && change.departed_face_down == Some(FaceState::FaceDown)));
    assert_eq!(counted(state), [(P0, "Lightning Bolt", 3)]);
}

/// CR 708.9: a face-down creature that died with a given name is still left out of the count.
#[test]
fn a_creature_that_died_face_down_with_a_given_name_is_left_out() {
    let mut scenario = duel();
    let willbender = in_hand(&mut scenario, P0, "Willbender");
    let aura = in_hand(&mut scenario, P0, "Witness Protection");
    let longbow = on_board(&mut scenario, P0, "Viridian Longbow");
    let shock = in_hand(&mut scenario, P1, "Shock");
    let mut runner = scenario.build();
    play_face_down(&mut runner, willbender);
    cast_at(
        &mut runner,
        P0,
        aura,
        &[BLUE],
        TargetRef::Object(willbender),
    );
    equip(&mut runner, longbow, willbender, &[RED; 3]);
    ping(&mut runner, willbender);
    cast_at(
        &mut runner,
        P1,
        shock,
        &[RED],
        TargetRef::Object(willbender),
    );
    let state = runner.state();
    assert_eq!(state.objects[&willbender].zone, Zone::Graveyard);
    let hit = state
        .damage_dealt_this_turn
        .iter()
        .find(|hit| hit.source_id == willbender && hit.target == TargetRef::Player(P1))
        .expect("reach guard: the ping hit P1");
    assert_eq!(
        (hit.source_name.as_str(), hit.amount),
        ("Legitimate Businessperson", 1)
    );
    assert_eq!(runner.life(P1), 19);
    assert!(counted(state).is_empty());
    concede(&mut runner, P1);
    assert!(only_result(&runner).top_cards.is_empty());
}

/// CR 731.2a + CR 731.2e: a pile shows its top card, and nothing tells which card lies under it.
#[test]
fn a_pile_over_a_face_down_card_is_shown_as_its_top_card() {
    let sent = [("Willbender", "1"), ("Dragon's Eye Savants", "2")].map(|(hidden, number)| {
        let mut scenario = duel();
        let hidden = in_hand(&mut scenario, P0, hidden);
        let gemrazer = in_hand(&mut scenario, P0, "Gemrazer");
        let mut runner = scenario.build();
        give_printing(&mut runner, hidden, number);
        let gemrazer_ref = runner.state().objects[&gemrazer].printed_ref.clone();
        play_face_down(&mut runner, hidden);
        mutate(&mut runner, gemrazer, hidden);
        assert_eq!(
            runner.state().objects[&hidden].component_face_down,
            Some(true),
            "reach guard: a face-down card is under it"
        );
        attack(&mut runner, &[hidden]);
        assert_eq!(counted(runner.state()), [(P0, "Gemrazer", 4)]);
        let card = &tally(runner.state()).cards[0].card;
        assert_eq!(card.printed_ref, gemrazer_ref);
        assert_eq!(card.printing, None);
        concede(&mut runner, P1);
        assert_eq!(rows(&only_result(&runner).top_cards), [(P0, "Gemrazer", 4)]);
        record_wire(&runner, None)
    });
    assert_eq!(sent[0], sent[1]);
}

/// CR 731.3: once a pile has come apart, the engine can't say for certain which card dealt the
/// damage, also when its cards have moved on.
#[test]
fn a_pile_that_left_is_left_out() {
    for moved_on in [false, true] {
        let mut scenario = duel();
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        let longbow = on_board(&mut scenario, P0, "Viridian Longbow");
        let gemrazer = in_hand(&mut scenario, P0, "Gemrazer");
        let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
        let murder = in_hand(&mut scenario, P1, "Murder");
        let relic = moved_on.then(|| in_hand(&mut scenario, P1, "Relic of Progenitus"));
        let mut runner = scenario.build();
        equip(&mut runner, longbow, bears, &[RED; 3]);
        mutate(&mut runner, gemrazer, bears);
        next_turn_of(&mut runner, P1);
        if let Some(relic) = relic {
            ready(&mut runner, P1, &[RED]);
            runner.cast(relic).resolve();
            assert_eq!(
                runner.state().objects[&relic].zone,
                Zone::Battlefield,
                "reach guard: the Relic was cast"
            );
        }
        ping(&mut runner, bears);
        ready(&mut runner, P1, &[BLACK, BLACK, BLACK]);
        runner.cast(murder).target_object(bears).commit();
        runner.resolve_top();
        for card in [bears, gemrazer] {
            assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
        }
        assert_eq!(runner.state().stack.len(), 1, "reach guard: the ping waits");
        if let Some(relic) = relic {
            ready(&mut runner, P1, &[RED]);
            let exile_all = runner.state().objects[&relic]
                .abilities
                .iter()
                .position(|ability| matches!(*ability.effect, Effect::ChangeZoneAll { .. }))
                .expect("reach guard: Exile all graveyards");
            runner.activate(relic, exile_all).resolve();
            for card in [bears, gemrazer] {
                assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
            }
            let mark = runner.state().objects[&gemrazer].split_from_merge_survivor;
            assert_eq!(mark, None, "reach guard");
        }
        runner.advance_until_stack_empty();
        assert_eq!(hits_from(runner.state(), bears), [1]);
        cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
        assert_eq!(runner.life(P1), 16);
        assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 3)]);
    }
}

/// CR 608.2h: the card is seen in the graveyard before the ability it was discarded for resolves.
#[test]
fn a_card_discarded_for_its_own_ability_counts() {
    let mut scenario = duel();
    let sniper = in_hand(&mut scenario, P0, "Twinshot Sniper");
    let mut runner = scenario.build();
    let channel = runner.state().objects[&sniper]
        .abilities
        .iter()
        .position(|ability| ability.activation_zone == Some(Zone::Hand))
        .expect("reach guard: the Channel ability");
    ready(&mut runner, P0, &[RED, RED]);
    runner.activate(sniper, channel).target_player(P1).resolve();
    let state = runner.state();
    assert_eq!(runner.life(P1), 18);
    assert_eq!(state.objects[&sniper].zone, Zone::Graveyard);
    assert_eq!(hits_from(state, sniper), [2]);
    assert_eq!(
        state.damage_dealt_this_turn[0].source_name,
        "Twinshot Sniper"
    );
    assert_eq!(counted(state), [(P0, "Twinshot Sniper", 2)]);
}

/// The damage belongs to the card as it was in the hand, and only the card in the graveyard shows
/// which one that was. Once it has moved on, the hit is left out of the count.
#[test]
fn a_channel_hit_is_left_out_when_the_graveyard_is_emptied_first() {
    let mut scenario = duel();
    let sniper = in_hand(&mut scenario, P0, "Twinshot Sniper");
    let relic = in_hand(&mut scenario, P1, "Relic of Progenitus");
    let mut runner = scenario.build();
    next_turn_of(&mut runner, P1);
    ready(&mut runner, P1, &[RED]);
    runner.cast(relic).resolve();
    assert_eq!(
        runner.state().objects[&relic].zone,
        Zone::Battlefield,
        "reach guard: the Relic was cast"
    );
    let channel = runner.state().objects[&sniper]
        .abilities
        .iter()
        .position(|ability| ability.activation_zone == Some(Zone::Hand))
        .expect("reach guard: the Channel ability");
    ready(&mut runner, P0, &[RED, RED]);
    runner
        .act(GameAction::ActivateAbility {
            source_id: sniper,
            ability_index: channel,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the Channel ability");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target P1");
    }
    assert_eq!(
        runner.state().objects[&sniper].zone,
        Zone::Graveyard,
        "reach guard: the Channel cost discarded the card"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the ability waits"
    );
    ready(&mut runner, P1, &[RED]);
    let exile_all = runner.state().objects[&relic]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::ChangeZoneAll { .. }))
        .expect("reach guard: Exile all graveyards");
    runner.activate(relic, exile_all).resolve();
    assert_eq!(
        runner.state().objects[&sniper].zone,
        Zone::Exile,
        "reach guard: the Relic exiled the graveyard"
    );
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(runner.life(P1), 18);
    assert_eq!(state.objects[&sniper].zone, Zone::Exile);
    assert_eq!(hits_from(state, sniper), [2]);
    assert_eq!(
        state.damage_dealt_this_turn[0].source_name,
        "Twinshot Sniper"
    );
    assert!(counted(state).is_empty(), "{:?}", counted(state));
}

/// CR 114.3: most emblems have no name, so the card that made it is shown, with
/// its own printing when it had one and none when it did not.
#[test]
fn an_emblem_is_shown_as_the_card_that_made_it() {
    let mut scenario = duel();
    let chandra = on_board(&mut scenario, P0, "Chandra, Torch of Defiance");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    give_printing(&mut runner, chandra, "1");
    let chandra_ref = runner.state().objects[&chandra].printed_ref.clone();
    let plus_two_red = two_red_mana_ability(&runner, chandra);
    let ultimate = emblem_ability(&runner, chandra);
    for _ in 0..3 {
        runner.activate(chandra, plus_two_red).resolve();
        next_turn_of(&mut runner, P1);
        next_turn_of(&mut runner, P0);
    }
    assert_eq!(
        runner.state().objects[&chandra].loyalty(Reader::Outside),
        Some(7)
    );
    runner.activate(chandra, ultimate).resolve();
    let state = runner.state();
    assert_eq!(state.objects[&chandra].zone, Zone::Graveyard);
    let emblem = *state.command_zone.last().expect("reach guard: an emblem");
    let source = state.objects[&emblem]
        .emblem_source
        .as_ref()
        .expect("reach guard: the emblem names its maker");
    assert_eq!(source.name, "Chandra, Torch of Defiance");
    assert_eq!(source.printed_ref, chandra_ref);
    assert_eq!(
        source.printing.get().as_deref(),
        Some(&CardPrinting::owner("tst", "1"))
    );

    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 13);
    assert_eq!(
        counted(runner.state()),
        [(P0, "Chandra, Torch of Defiance", 5), (P0, "Shock", 2)]
    );
    let card = &tally(runner.state()).cards[0].card;
    assert!(chandra_ref.is_some());
    assert_eq!(card.printed_ref, chandra_ref);
    assert_eq!(
        card.printing.as_deref(),
        Some(&CardPrinting::owner("tst", "1"))
    );
}

/// CR 114.4 + CR 114.5: Chandra's emblem kills before Shock resolves. The emblem is not a card
/// or permanent; its damage does not name its maker as the final blow.
#[test]
fn an_emblems_lethal_hit_names_no_card() {
    let mut scenario = duel();
    let chandra = on_board(&mut scenario, P0, "Chandra, Torch of Defiance");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    let plus_two_red = two_red_mana_ability(&runner, chandra);
    let ultimate = emblem_ability(&runner, chandra);
    for _ in 0..3 {
        runner.activate(chandra, plus_two_red).resolve();
        next_turn_of(&mut runner, P1);
        next_turn_of(&mut runner, P0);
    }
    runner.activate(chandra, ultimate).resolve();
    let emblem = *runner
        .state()
        .command_zone
        .last()
        .expect("Chandra's emblem");
    set_life(&mut runner, &[P1], 5);
    ready(&mut runner, P0, &[RED]);
    runner.cast(shock).target_player(P1).resolve();
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(state.objects[&shock].zone, Zone::Stack);
    assert_eq!(hit_amounts(state, emblem, P1), [5]);
    assert!(hit_amounts(state, shock, P1).is_empty());
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(final_blow(state, P1), None);
}

/// CR 114.3 + CR 608.2h: an emblem made by a copy of Chandra credits Chandra
/// with her picture, and the copy never appears in the published record.
#[test]
fn a_copy_that_made_an_emblem_credits_the_copied_card() {
    let mut scenario = duel();
    let chandra = on_board(&mut scenario, P0, "Chandra, Torch of Defiance");
    let spark = in_hand(&mut scenario, P0, "Spark Double");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    give_printing(&mut runner, chandra, "1");
    give_printing(&mut runner, spark, "2");
    let chandra_ref = runner.state().objects[&chandra].printed_ref.clone();
    assert!(chandra_ref.is_some(), "reach guard: a real card");

    ready(&mut runner, P0, &[BLUE; 4]);
    runner
        .cast(spark)
        .replacement_choice(0)
        .copy_target(chandra)
        .resolve();
    let copy = &runner.state().objects[&spark];
    assert_eq!(copy.name, "Chandra, Torch of Defiance");
    assert_eq!(copy.printed_ref, chandra_ref);
    assert_ne!(copy.base_printed_ref, chandra_ref);
    assert_eq!(copy.loyalty(Reader::Outside), Some(5));

    let plus_two_red = two_red_mana_ability(&runner, spark);
    let ultimate = emblem_ability(&runner, spark);
    ready(&mut runner, P0, &[]);
    runner.activate(spark, plus_two_red).resolve();
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    ready(&mut runner, P0, &[]);
    runner.activate(spark, plus_two_red).resolve();
    assert_eq!(
        runner.state().objects[&spark].loyalty(Reader::Outside),
        Some(7)
    );
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    ready(&mut runner, P0, &[]);
    runner.activate(spark, ultimate).resolve();

    let state = runner.state();
    assert_eq!(state.objects[&spark].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spark].name, "Spark Double");
    let emblem = *state.command_zone.last().expect("reach guard: an emblem");
    let source = state.objects[&emblem]
        .emblem_source
        .as_ref()
        .expect("reach guard: the emblem names its maker");
    assert_eq!(source.name, "Chandra, Torch of Defiance");
    assert_eq!(source.printed_ref, chandra_ref);
    assert!(source.printing.get().is_none());

    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 13);
    assert_eq!(
        counted(runner.state()),
        [(P0, "Chandra, Torch of Defiance", 5), (P0, "Shock", 2)]
    );
    let card = &tally(runner.state()).cards[0].card;
    assert_eq!(card.printed_ref, chandra_ref);
    assert!(card.printing.is_none());

    concede(&mut runner, P1);
    let result = only_result(&runner);
    assert_eq!(
        rows(&result.top_cards),
        [(P0, "Chandra, Torch of Defiance", 5)]
    );
    assert_eq!(
        result.headline_card.as_ref().map(row),
        Some((P0, "Chandra, Torch of Defiance", 5))
    );
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = record_wire(&runner, viewer);
        assert!(!wire.contains("Spark Double"), "{wire}");
    }
}

/// The count is sent to nobody while the game goes on, and to everybody alike once it is over.
#[test]
fn damage_is_published_when_the_game_ends() {
    let mut runner = bolts_and_a_spike();
    assert_eq!(counted(runner.state()).len(), 3);
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = serde_json::to_string(&ClientGameStateRef::wrap(runner.state(), viewer));
        let wire = wire.expect("wire");
        for key in ["damage_tally", "top_cards"] {
            assert!(!wire.contains(key), "{key} for {viewer:?}");
        }
    }
    concede(&mut runner, P1);
    let sent = [None, Some(P0), Some(P1)].map(|viewer| record_wire(&runner, viewer));
    assert!(sent[0].contains("top_cards"), "{}", sent[0]);
    assert!(sent.iter().all(|wire| *wire == sent[0]));
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = serde_json::to_string(&ClientGameStateRef::wrap(runner.state(), viewer));
        assert!(!wire.expect("wire").contains("damage_tally"), "{viewer:?}");
    }
}

/// CR 702.4b: Fencing Ace deals damage in both combat damage steps, with a save between them.
#[test]
fn a_save_between_two_hits_keeps_the_count() {
    let mut scenario = duel();
    let ace = on_board(&mut scenario, P0, "Fencing Ace");
    let mut runner = scenario.build();
    give_printing(&mut runner, ace, "1");
    declare_attack(&mut runner, &[ace]);
    play_until(&mut runner, "the first strike", |runner| {
        runner.between_combat_damage_steps()
    });
    assert_eq!(counted(runner.state()), [(P0, "Fencing Ace", 1)]);
    assert_eq!(
        tally(runner.state()).cards[0].card.printing.as_deref(),
        Some(&CardPrinting::owner("tst", "1"))
    );
    let saved = save(runner.state());
    assert_eq!(tally(&restore(saved.clone())), tally(runner.state()));
    let mut older = saved.clone();
    older["state"]
        .as_object_mut()
        .expect("an object")
        .remove("damage_tally")
        .expect("the key an older version did not write");

    // Without another hit, the missing count itself says so.
    let mut ended = GameRunner::from_state(restore(older.clone()));
    concede(&mut ended, P1);
    let result = only_result(&ended);
    assert!(result.top_cards.is_empty());
    assert_eq!(result.damage_count, DamageCount::Partial);

    for (saved, damage, count) in [
        (saved, 2, DamageCount::Complete),
        (older, 1, DamageCount::Partial),
    ] {
        let mut runner = GameRunner::from_state(restore(saved));
        play_until(&mut runner, "the end of combat", |runner| {
            runner.state().phase == Phase::PostCombatMain
        });
        assert_eq!(runner.life(P1), 18, "reach guard: both hits");
        concede(&mut runner, P1);
        let result = only_result(&runner);
        assert_eq!(rows(&result.top_cards), [(P0, "Fencing Ace", damage)]);
        assert_eq!(result.damage_count, count);
        assert_eq!(record(&restore(save(runner.state()))).finished, [result]);
    }
}

/// The running count copies with the state, so a snapshot keeps its total after a later hit.
#[test]
fn a_counted_hit_leaves_an_earlier_copy_of_the_state_alone() {
    let mut scenario = duel();
    let bolts = [(); 2].map(|()| in_hand(&mut scenario, P0, "Lightning Bolt"));
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, bolts[0], &[RED], TargetRef::Player(P1));
    let before = runner.state().clone();
    cast_at(&mut runner, P0, bolts[1], &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 14, "reach guard: both Bolts hit");
    assert_eq!(counted(&before), [(P0, "Lightning Bolt", 3)]);
    assert_eq!(counted(runner.state()), [(P0, "Lightning Bolt", 6)]);
}

#[test]
fn the_next_game_of_a_match_counts_from_nothing() {
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = best_of_three(scenario);
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    concede(&mut runner, P1);
    start_the_next_game(&mut runner);

    assert!(tally(runner.state()).cards.is_empty());
    assert_eq!(tally(runner.state()).count, DamageCount::Complete);
    let record = record(runner.state());
    assert_eq!(
        rows(&record.finished[0].top_cards),
        [(P0, "Lightning Bolt", 3)]
    );
}

/// A version without the count wrote no word about it into a finished game, so that game must not
/// read as one in which nobody dealt damage.
#[test]
fn a_finished_game_of_an_older_save_says_it_was_not_counted() {
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = best_of_three(scenario);
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    concede(&mut runner, P1);
    start_the_next_game(&mut runner);
    let saved = save(runner.state());
    let mut older = saved.clone();
    let state = older["state"].as_object_mut().expect("the state");
    state.remove("damage_tally").expect("the running count");
    let game_one = state["game_record"]["finished"][0]
        .as_object_mut()
        .expect("game one");
    for key in ["top_cards", "headline_card", "damage_partial"] {
        game_one
            .remove(key)
            .expect("a key an older version did not write");
    }

    for (saved, cards, count) in [
        (
            saved,
            vec![(P0, "Lightning Bolt", 3)],
            DamageCount::Complete,
        ),
        (older, vec![], DamageCount::Partial),
    ] {
        let mut runner = GameRunner::from_state(restore(saved));
        concede(&mut runner, P0);
        let record = record(runner.state());
        let [game_one, game_two] = &record.finished[..] else {
            panic!("two finished games: {record:?}");
        };
        assert_eq!(rows(&game_one.top_cards), cards);
        assert_eq!(
            (game_one.damage_count, game_two.damage_count),
            (count, count)
        );
    }
}

// The commander behind a loss to commander damage.

/// A three-player Commander game in P0's precombat main phase. Each seat's library
/// holds four basic lands its commander's color identity allows.
fn commander_game(lands: [&str; 3]) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, land) in lands.into_iter().enumerate() {
        for _ in 0..4 {
            scenario.add_real_card(PlayerId(seat as u8), land, Zone::Library, db());
        }
    }
    scenario
}

/// Puts a real card from `player`'s hand into the command zone as their commander.
fn commander_in_command_zone(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
) -> ObjectId {
    let commander = in_hand(scenario, player, name);
    scenario.with_commander(commander);
    commander
}

/// P0 casts `commander` from the command zone, paying `mana`.
fn cast_commander(runner: &mut GameRunner, commander: ObjectId, mana: &[ManaType]) {
    ready(runner, P0, mana);
    runner.cast(commander).resolve();
    let object = &runner.state().objects[&commander];
    assert_eq!(
        (object.zone, object.cast_from_zone),
        (Zone::Battlefield, Some(Zone::Command)),
        "reach guard: cast from the command zone onto the battlefield"
    );
}

/// Passes the other seats' turns so P0's next turn begins.
fn next_round(runner: &mut GameRunner) {
    for player in [P1, P2, P0] {
        next_turn_of(runner, player);
    }
}

/// The damage `commander` has dealt to `player`.
fn commander_damage_on(state: &GameState, player: PlayerId, commander: ObjectId) -> u32 {
    state
        .commander_damage
        .iter()
        .filter(|entry| entry.player == player && entry.commander == commander)
        .map(|entry| entry.damage)
        .sum()
}

/// This turn's combat hits on `player` from `source`, as `(name, controller, amount)`.
fn combat_hits_on(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
) -> Vec<(&str, PlayerId, u32)> {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|hit| {
            hit.source_id == source && hit.target == TargetRef::Player(player) && hit.is_combat
        })
        .map(|hit| (hit.source_name.as_str(), hit.source_controller, hit.amount))
        .collect()
}

/// `player` left as the only player in the last departure with `reason`; returns the commander
/// recorded for the loss.
fn left_with(runner: &GameRunner, player: PlayerId, reason: LossReason) -> Option<LethalCommander> {
    let record = record(runner.state());
    let departure = record.departures.last().expect("a departure");
    let [departed] = &departure.players[..] else {
        panic!("only {player:?} should have left: {record:?}");
    };
    assert_eq!(departed.player, player);
    assert_eq!(departed.reasons, BTreeSet::from([reason]));
    departed.commander.clone()
}

fn commander_named(name: &str, controller: PlayerId) -> Option<LethalCommander> {
    Some(LethalCommander {
        name: name.into(),
        controller,
    })
}

/// P0 casts Ghalta from the command zone on turn 2 and hits P2 on turn 5. On turn 6 P1 takes it
/// with Act of Treason and hits P2 for 12 more.
fn stolen_ghalta_hits(mut scenario: GameScenario) -> (GameRunner, ObjectId) {
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let treason = in_hand(&mut scenario, P1, "Act of Treason");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    attack_player(&mut runner, &[ghalta], P2);
    assert_eq!(runner.life(P2), 28, "reach guard: 12 of 40");
    assert_eq!(commander_damage_on(runner.state(), P2, ghalta), 12);

    next_turn_of(&mut runner, P1);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (6, P1),
        "reach guard: P1's turn 6"
    );
    cast_at(
        &mut runner,
        P1,
        treason,
        &[RED; 3],
        TargetRef::Object(ghalta),
    );
    assert_eq!(
        runner.state().objects[&ghalta].controller,
        P1,
        "reach guard: P1 took Ghalta"
    );
    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(state.turn_number, 6);
    assert_eq!(runner.life(P2), 16, "reach guard: 12 more");
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P1, 12)],
        "reach guard: the hit of this turn"
    );
    (runner, ghalta)
}

/// P2 has lost to Ghalta, which P1 controlled when it hit.
fn assert_lost_to_the_thief(runner: &GameRunner) {
    assert_eq!(
        left_with(runner, P2, LossReason::CommanderDamage),
        commander_named("Ghalta, Primal Hunger", P1)
    );
}

/// P1 attacked with it, so P1 is named, not its owner.
#[test]
fn a_stolen_commanders_kill_names_the_thief() {
    let (runner, ghalta) = stolen_ghalta_hits(commander_game(["Forest", "Island", "Plains"]));
    assert_eq!(runner.state().objects[&ghalta].owner, P0);
    assert_lost_to_the_thief(&runner);
    let loaded = GameRunner::from_state(restore(save(runner.state())));
    assert_lost_to_the_thief(&loaded);
}

/// Platinum Angel delays the loss until the commander is back in its owner's hand.
#[test]
fn a_delayed_loss_still_names_the_thief() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let angel = on_board(&mut scenario, P2, "Platinum Angel");
    let unsummon = in_hand(&mut scenario, P1, "Unsummon");
    let murder = in_hand(&mut scenario, P1, "Murder");
    let (mut runner, ghalta) = stolen_ghalta_hits(scenario);
    let state = runner.state();
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel delays P2's loss"
    );
    assert_eq!(runner.life(P2), 16);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert!(
        derive_views(state, None).game_record.is_none(),
        "reach guard: no departure yet"
    );

    ready(&mut runner, P1, &[BLUE]);
    runner.cast(unsummon).target_object(ghalta).resolve();
    // CR 903.9b: its owner lets it go to hand.
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("a choice for P0: {:?}", runner.state().waiting_for);
    };
    let index = candidates
        .iter()
        .position(|choice| choice.description.to_lowercase().contains("hand"))
        .expect("the hand is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the hand");
    runner.advance_until_stack_empty();
    let returned = &runner.state().objects[&ghalta];
    assert_eq!((returned.zone, returned.controller), (Zone::Hand, P0));

    let mana = [BLACK, BLACK, BLACK];
    cast_at(&mut runner, P1, murder, &mana, TargetRef::Object(angel));
    let state = runner.state();
    assert_eq!(state.turn_number, 6);
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P1, 12)],
        "reach guard: the hit landed this turn"
    );
    assert_lost_to_the_thief(&runner);
}

/// CR 903.10a: Ghalta hit P2 face up this turn and turned face down before the loss,
/// so the departure still names Ghalta and P0.
#[test]
fn a_commander_turned_face_down_after_its_public_hit_is_still_named() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let angel = on_board(&mut scenario, P2, "Platinum Angel");
    let conversion = in_hand(&mut scenario, P1, "Cyber Conversion");
    let murder = in_hand(&mut scenario, P1, "Murder");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    attack_player(&mut runner, &[ghalta], P2);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (8, P0),
        "reach guard: P0's turn 8"
    );
    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), 16, "reach guard: two hits of 12");
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel delays the loss"
    );

    cast_at(
        &mut runner,
        P1,
        conversion,
        &[BLUE, BLUE],
        TargetRef::Object(ghalta),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert!(state.objects[&ghalta].face_down);
    assert_eq!(state.objects[&ghalta].name, "");
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel holds the loss"
    );

    cast_at(
        &mut runner,
        P1,
        murder,
        &[BLACK; 3],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named("Ghalta, Primal Hunger", P0)
    );
}

/// P2 starts at 100 life, and P0's legal partner commanders, Dargo, the Shipwrecker
/// and Alena, Kessig Trapper, are on the battlefield from turn 2; Alena wears a
/// Fireshrieker, so Alena deals 8 and Dargo 7 commander damage per attack.
fn two_commanders_on_the_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = commander_game(["Mountain", "Island", "Plains"]);
    scenario.with_life(P2, 100);
    let dargo = commander_in_command_zone(&mut scenario, P0, "Dargo, the Shipwrecker");
    let alena = commander_in_command_zone(&mut scenario, P0, "Alena, Kessig Trapper");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let fireshrieker = on_board(&mut scenario, P0, "Fireshrieker");
    let mut runner = scenario.build();
    cast_commander(&mut runner, dargo, &[RED; 7]);
    cast_commander(&mut runner, alena, &[RED; 5]);
    equip(&mut runner, fireshrieker, alena, &[RED; 2]);
    (runner, dargo, alena)
}

/// One of P0's commanders reached the limit alone, with the other below it.
#[test]
fn a_single_commander_at_the_limit_is_named() {
    let (mut runner, dargo, alena) = two_commanders_on_the_board();
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    attack_player(&mut runner, &[dargo, alena], P2);
    let state = runner.state();
    assert_eq!(
        (
            commander_damage_on(state, P2, dargo),
            commander_damage_on(state, P2, alena)
        ),
        (7, 8)
    );
    assert!(!state.players[2].is_eliminated, "reach guard: below 21");

    next_round(&mut runner);
    assert_eq!(runner.state().turn_number, 8);
    attack_player(&mut runner, &[dargo, alena], P2);
    let state = runner.state();
    assert_eq!(
        (
            commander_damage_on(state, P2, dargo),
            commander_damage_on(state, P2, alena)
        ),
        (14, 16)
    );
    assert_eq!(runner.life(P2), 70, "reach guard: 30 of 100");
    assert!(!state.players[2].is_eliminated, "reach guard: below 21");

    next_round(&mut runner);
    assert_eq!(runner.state().turn_number, 11);
    attack_player(&mut runner, &[dargo], P2);
    let state = runner.state();
    assert_eq!(
        (
            commander_damage_on(state, P2, dargo),
            commander_damage_on(state, P2, alena)
        ),
        (21, 16)
    );
    assert_eq!(runner.life(P2), 63, "reach guard: 37 of 100");
    assert_eq!(
        combat_hits_on(state, P2, dargo),
        [("Dargo, the Shipwrecker", P0, 7)],
        "reach guard: the hit of this turn"
    );
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named("Dargo, the Shipwrecker", P0)
    );
}

/// Both of P0's commanders reached the limit, so neither is named.
#[test]
fn a_loss_to_two_commanders_at_the_limit_names_neither() {
    let (mut runner, dargo, alena) = two_commanders_on_the_board();
    next_round(&mut runner);
    attack_player(&mut runner, &[dargo, alena], P2);
    assert!(!runner.state().players[2].is_eliminated);
    next_round(&mut runner);
    assert_eq!(runner.state().turn_number, 8);
    attack_player(&mut runner, &[dargo, alena], P2);
    let state = runner.state();
    assert_eq!(
        (
            commander_damage_on(state, P2, dargo),
            commander_damage_on(state, P2, alena)
        ),
        (14, 16)
    );
    assert!(!state.players[2].is_eliminated, "reach guard: below 21");

    next_round(&mut runner);
    assert_eq!(runner.state().turn_number, 11);
    attack_player(&mut runner, &[dargo, alena], P2);
    let state = runner.state();
    assert_eq!(
        (
            commander_damage_on(state, P2, dargo),
            commander_damage_on(state, P2, alena)
        ),
        (21, 24)
    );
    assert_eq!(runner.life(P2), 55, "reach guard: 45 of 100");
    assert_eq!(
        combat_hits_on(state, P2, dargo),
        [("Dargo, the Shipwrecker", P0, 7)],
        "reach guard: Dargo hit in the turn of the loss"
    );
    assert_eq!(
        combat_hits_on(state, P2, alena),
        [
            ("Alena, Kessig Trapper", P0, 4),
            ("Alena, Kessig Trapper", P0, 4)
        ],
        "reach guard: Alena hit in both damage steps"
    );
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
    assert_eq!(final_blow(state, P2), None);
}

/// Ghalta has hit P2 on turns 5 and 8 while P2 controls Platinum Angel, so P2 has 24 commander
/// damage and 16 life and is still in the game.
fn ghalta_through_an_angel(mut scenario: GameScenario) -> (GameRunner, ObjectId, ObjectId) {
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let angel = on_board(&mut scenario, P2, "Platinum Angel");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    attack_player(&mut runner, &[ghalta], P2);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (8, P0),
        "reach guard: P0's turn 8"
    );
    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), 16, "reach guard: two hits of 12");
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)],
        "reach guard: the hit of this turn"
    );
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel delays the loss"
    );
    assert!(
        derive_views(state, None).game_record.is_none(),
        "reach guard: no departure yet"
    );
    (runner, ghalta, angel)
}

/// The limit was reached on an earlier turn, so no commander is named.
#[test]
fn a_limit_reached_in_an_earlier_turn_names_no_commander() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let murder = in_hand(&mut scenario, P1, "Murder");
    let (mut runner, ghalta, angel) = ghalta_through_an_angel(scenario);
    next_turn_of(&mut runner, P1);
    assert_eq!(runner.state().turn_number, 9);
    assert!(
        runner.state().damage_dealt_this_turn.is_empty(),
        "reach guard: no hit this turn"
    );
    cast_at(
        &mut runner,
        P1,
        murder,
        &[BLACK; 3],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 9);
    assert!(state.damage_dealt_this_turn.is_empty());
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// A non-combat hit in the turn of the loss does not name the commander.
#[test]
fn a_non_combat_hit_in_the_turn_of_the_loss_names_no_commander() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let longbow = on_board(&mut scenario, P0, "Viridian Longbow");
    let naturalize = in_hand(&mut scenario, P0, "Naturalize");
    let (mut runner, ghalta, angel) = ghalta_through_an_angel(scenario);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (11, P0),
        "reach guard: P0's turn 11"
    );
    equip(&mut runner, longbow, ghalta, &[GREEN; 3]);
    ping_player(&mut runner, ghalta, P2);
    runner.resolve_top();
    assert_eq!(runner.life(P2), 15, "reach guard: the ping hit P2");
    let state = runner.state();
    assert!(combat_hits_on(state, P2, ghalta).is_empty());
    let ping_hit = state
        .damage_dealt_this_turn
        .iter()
        .find(|hit| hit.source_id == ghalta && hit.target == TargetRef::Player(P2))
        .expect("reach guard: the ping is recorded");
    assert_eq!((ping_hit.is_combat, ping_hit.amount), (false, 1));
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel holds the loss"
    );

    cast_at(
        &mut runner,
        P0,
        naturalize,
        &[GREEN, GREEN],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 11);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// A combat hit on another player in the turn of the loss does not name the commander.
#[test]
fn a_hit_on_another_player_in_the_turn_of_the_loss_names_no_commander() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let naturalize = in_hand(&mut scenario, P0, "Naturalize");
    let (mut runner, ghalta, angel) = ghalta_through_an_angel(scenario);
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (11, P0),
        "reach guard: P0's turn 11"
    );
    attack_player(&mut runner, &[ghalta], P1);
    assert_eq!(runner.life(P1), 28, "reach guard: Ghalta hit P1");
    let state = runner.state();
    assert_eq!(
        combat_hits_on(state, P1, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    assert!(combat_hits_on(state, P2, ghalta).is_empty());
    assert!(
        !state
            .damage_dealt_this_turn
            .iter()
            .any(|hit| hit.target == TargetRef::Player(P2)),
        "reach guard: nothing hit P2 this turn"
    );

    cast_at(
        &mut runner,
        P0,
        naturalize,
        &[GREEN, GREEN],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 11);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// A player who concedes at the limit did not lose to the commander.
#[test]
fn a_player_at_the_limit_who_concedes_did_not_lose_to_the_commander() {
    let (mut runner, ghalta, _) =
        ghalta_through_an_angel(commander_game(["Forest", "Island", "Plains"]));
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)],
        "reach guard: the hit of this turn"
    );
    concede(&mut runner, P2);
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(left_with(&runner, P2, LossReason::Conceded), None);
}

/// P0's commander Aveline de Grandpré, cast face down from the command zone on turn 2, is on the
/// battlefield face down at the start of P0's turn 5.
fn face_down_aveline(mut scenario: GameScenario) -> (GameRunner, ObjectId) {
    let aveline = commander_in_command_zone(&mut scenario, P0, "Aveline de Grandpré");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let mut runner = scenario.build();
    play_face_down(&mut runner, aveline);
    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    assert!(state.objects[&aveline].face_down);
    (runner, aveline)
}

/// A commander that dealt its damage face down and stayed face down is not named.
#[test]
fn a_commander_that_dealt_its_damage_face_down_is_not_named() {
    let mut scenario = commander_game(["Swamp", "Island", "Plains"]);
    let hammer = on_board(&mut scenario, P0, "Colossus Hammer");
    let (mut runner, aveline) = face_down_aveline(scenario);
    equip(&mut runner, hammer, aveline, &[BLACK; 8]);
    attack_player(&mut runner, &[aveline], P2);
    assert_eq!(runner.life(P2), 28, "reach guard: 12 of 40");
    assert_eq!(commander_damage_on(runner.state(), P2, aveline), 12);
    next_round(&mut runner);
    attack_player(&mut runner, &[aveline], P2);
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert!(
        state.objects[&aveline].face_down,
        "reach guard: still face down"
    );
    assert_eq!(runner.life(P2), 16, "reach guard: 12 more");
    assert_eq!(commander_damage_on(state, P2, aveline), 24);
    assert_eq!(
        combat_hits_on(state, P2, aveline),
        [("", P0, 12)],
        "reach guard: the hit landed face down"
    );
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// Turning the commander face up after it dealt the damage does not name it.
#[test]
fn a_face_down_commander_turned_up_before_the_loss_is_not_named() {
    let mut scenario = commander_game(["Swamp", "Island", "Plains"]);
    let hammer = on_board(&mut scenario, P0, "Colossus Hammer");
    let angel = on_board(&mut scenario, P2, "Platinum Angel");
    let murder = in_hand(&mut scenario, P0, "Murder");
    let (mut runner, aveline) = face_down_aveline(scenario);
    equip(&mut runner, hammer, aveline, &[BLACK; 8]);
    attack_player(&mut runner, &[aveline], P2);
    next_round(&mut runner);
    attack_player(&mut runner, &[aveline], P2);
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert!(state.objects[&aveline].face_down);
    assert_eq!(commander_damage_on(state, P2, aveline), 24);
    assert_eq!(combat_hits_on(state, P2, aveline), [("", P0, 12)]);
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: the Angel delays the loss"
    );
    assert!(
        derive_views(state, None).game_record.is_none(),
        "reach guard: no departure yet"
    );

    ready(&mut runner, P0, &[BLACK, GREEN]);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: aveline,
            x: Some(0),
        })
        .expect("turn her face up");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&aveline].name, "Aveline de Grandpré");
    cast_at(
        &mut runner,
        P0,
        murder,
        &[BLACK; 3],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert_eq!(commander_damage_on(state, P2, aveline), 24);
    assert_eq!(combat_hits_on(state, P2, aveline), [("", P0, 12)]);
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// A name given by an effect is shown once the commander is turned face up, and not while it is
/// still face down at the loss.
#[test]
fn a_face_down_commander_given_a_name_is_named_after_it_is_turned_up() {
    for (turned_up, expected) in [
        (true, commander_named("Legitimate Businessperson", P0)),
        (false, None),
    ] {
        let mut scenario = commander_game(["Swamp", "Island", "Plains"]);
        let aveline = commander_in_command_zone(&mut scenario, P0, "Aveline de Grandpré");
        commander_in_command_zone(&mut scenario, P1, "Brago, King Eternal");
        commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
        let hammer = on_board(&mut scenario, P0, "Colossus Hammer");
        let angel = on_board(&mut scenario, P2, "Platinum Angel");
        let aura = in_hand(&mut scenario, P1, "Witness Protection");
        let conversion = in_hand(&mut scenario, P1, "Cyber Conversion");
        let disenchant = in_hand(&mut scenario, P1, "Disenchant");
        let murder = in_hand(&mut scenario, P0, "Murder");
        let mut runner = scenario.build();
        ready(&mut runner, P0, &[GREEN; 4]);
        runner
            .cast(aveline)
            .alternative_cast(AlternativeCastDecision::Normal)
            .resolve();
        assert!(
            !runner.state().objects[&aveline].face_down,
            "reach guard: cast face up"
        );
        next_turn_of(&mut runner, P1);
        cast_at(&mut runner, P1, aura, &[BLUE], TargetRef::Object(aveline));
        next_turn_of(&mut runner, P2);
        next_turn_of(&mut runner, P0);
        assert_eq!(runner.state().turn_number, 5);
        cast_at(
            &mut runner,
            P1,
            conversion,
            &[BLUE, BLUE],
            TargetRef::Object(aveline),
        );
        assert!(runner.state().objects[&aveline].face_down);
        equip(&mut runner, hammer, aveline, &[BLACK; 8]);
        attack_player(&mut runner, &[aveline], P2);
        next_round(&mut runner);
        attack_player(&mut runner, &[aveline], P2);
        let state = runner.state();
        assert_eq!(state.turn_number, 8);
        assert_eq!(runner.life(P2), 18, "reach guard: two hits of 11");
        assert_eq!(commander_damage_on(state, P2, aveline), 22);
        assert_eq!(
            combat_hits_on(state, P2, aveline),
            [("Legitimate Businessperson", P0, 11)],
            "reach guard: the given name at the hit"
        );
        assert!(
            !state.players[2].is_eliminated,
            "reach guard: the Angel delays the loss"
        );
        assert!(
            derive_views(state, None).game_record.is_none(),
            "reach guard: no departure yet"
        );

        cast_at(
            &mut runner,
            P1,
            disenchant,
            &[WHITE, WHITE],
            TargetRef::Object(aura),
        );
        assert_eq!(runner.state().objects[&aura].zone, Zone::Graveyard);
        assert!(runner.state().objects[&aveline].face_down);
        if turned_up {
            ready(&mut runner, P0, &[BLACK, GREEN]);
            runner
                .act(GameAction::TurnFaceUp {
                    object_id: aveline,
                    x: Some(0),
                })
                .expect("turn her face up");
            runner.advance_until_stack_empty();
            assert_eq!(runner.state().objects[&aveline].name, "Aveline de Grandpré");
        }
        cast_at(
            &mut runner,
            P0,
            murder,
            &[BLACK; 3],
            TargetRef::Object(angel),
        );
        let state = runner.state();
        assert_eq!(state.turn_number, 8);
        assert_eq!(commander_damage_on(state, P2, aveline), 22);
        assert_eq!(
            combat_hits_on(state, P2, aveline),
            [("Legitimate Businessperson", P0, 11)],
            "reach guard: the hit landed while the name was given"
        );
        assert_eq!(
            left_with(&runner, P2, LossReason::CommanderDamage),
            expected,
            "turned up: {turned_up}"
        );
    }
}

/// CR 903.10a: a public hit followed by a face-down hit under a given name takes
/// the earlier public note back, so the loss is not named.
#[test]
fn a_public_hit_then_a_face_down_hit_takes_the_note_back() {
    let mut scenario = commander_game(["Island", "Plains", "Plains"]);
    let kess = commander_in_command_zone(&mut scenario, P0, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P1, "Brago, King Eternal");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let hammer = on_board(&mut scenario, P0, "Colossus Hammer");
    let fireshrieker = on_board(&mut scenario, P0, "Fireshrieker");
    let aura = in_hand(&mut scenario, P0, "Witness Protection");
    let conversion = in_hand(&mut scenario, P0, "Cyber Conversion");
    let mut runner = scenario.build();
    cast_commander(&mut runner, kess, &[BLUE, BLACK, RED, RED]);
    cast_at(&mut runner, P0, aura, &[BLUE], TargetRef::Object(kess));
    equip(&mut runner, hammer, kess, &[RED; 8]);
    equip(&mut runner, fireshrieker, kess, &[RED; 2]);
    next_round(&mut runner);
    declare_attack_on(&mut runner, &[kess], P2);
    play_until(&mut runner, "the first strike", |runner| {
        runner.between_combat_damage_steps()
    });
    let state = runner.state();
    assert_eq!(state.turn_number, 5);
    assert!(!state.objects[&kess].face_down);
    assert_eq!(
        runner.life(P2),
        29,
        "reach guard: 11 in the first strike step"
    );
    assert_eq!(commander_damage_on(state, P2, kess), 11);
    assert_eq!(
        combat_hits_on(state, P2, kess),
        [("Legitimate Businessperson", P0, 11)],
        "reach guard: the public hit"
    );
    assert_eq!(
        tally(state).seen_commander_hits.len(),
        1,
        "reach guard: the public hit is noted"
    );

    cast_at(
        &mut runner,
        P0,
        conversion,
        &[BLUE, BLUE],
        TargetRef::Object(kess),
    );
    assert!(runner.state().objects[&kess].face_down);
    play_until(&mut runner, "the end of combat", |runner| {
        runner.state().phase == Phase::PostCombatMain
    });
    let state = runner.state();
    assert_eq!(state.turn_number, 5);
    assert!(state.objects[&kess].face_down);
    assert_eq!(state.objects[&kess].name, "Legitimate Businessperson");
    assert_eq!(runner.life(P2), 18, "reach guard: 11 more while face down");
    assert_eq!(commander_damage_on(state, P2, kess), 22);
    assert_eq!(
        combat_hits_on(state, P2, kess),
        [
            ("Legitimate Businessperson", P0, 11),
            ("Legitimate Businessperson", P0, 11)
        ],
        "reach guard: one public hit, one face-down hit"
    );
    assert!(
        tally(state).seen_commander_hits.is_empty(),
        "reach guard: the face-down hit took the public note back"
    );
    assert_eq!(left_with(&runner, P2, LossReason::CommanderDamage), None);
}

/// CR 903.10a: after being turned face up between the two combat damage steps, the
/// commander is named by its last combat hit in the turn.
#[test]
fn a_face_down_commander_is_named_by_its_last_hit_after_it_is_turned_up() {
    let mut scenario = commander_game(["Swamp", "Island", "Plains"]);
    let hammer = on_board(&mut scenario, P0, "Colossus Hammer");
    let fireshrieker = on_board(&mut scenario, P0, "Fireshrieker");
    let (mut runner, aveline) = face_down_aveline(scenario);
    equip(&mut runner, hammer, aveline, &[BLACK; 8]);
    equip(&mut runner, fireshrieker, aveline, &[BLACK; 2]);
    declare_attack_on(&mut runner, &[aveline], P2);
    play_until(&mut runner, "the first strike", |runner| {
        runner.between_combat_damage_steps()
    });
    let state = runner.state();
    assert!(state.objects[&aveline].face_down);
    assert_eq!(commander_damage_on(state, P2, aveline), 12);
    assert_eq!(
        combat_hits_on(state, P2, aveline),
        [("", P0, 12)],
        "reach guard: the first-strike hit"
    );

    ready(&mut runner, P0, &[BLACK, GREEN]);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: aveline,
            x: Some(0),
        })
        .expect("turn her face up");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&aveline].name, "Aveline de Grandpré");

    play_until(&mut runner, "the end of combat", |runner| {
        runner.state().phase == Phase::PostCombatMain
    });
    let state = runner.state();
    assert_eq!(state.turn_number, 5);
    assert_eq!(runner.life(P2), 15, "reach guard: 12 then 13");
    assert_eq!(commander_damage_on(state, P2, aveline), 25);
    assert_eq!(
        combat_hits_on(state, P2, aveline),
        [("", P0, 12), ("Aveline de Grandpré", P0, 13)],
        "reach guard: the face-down hit came first"
    );
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named("Aveline de Grandpré", P0)
    );
}

// The finished games of a best-of-three.

/// Game one of a best-of-three between two decks of Mountains.
fn best_of_three(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let db = db();
    let mountains = || PlayerDeckPayload {
        main_deck: vec![DeckEntry {
            card: db.get_face_by_name("Mountain").expect("a card").clone(),
            count: 60,
        }],
        ..Default::default()
    };
    let decks = DeckPayload {
        player: mountains(),
        opponent: mountains(),
        ..Default::default()
    };
    load_deck_into_state(runner.state_mut(), &decks);
    runner.state_mut().set_match_config(MatchConfig {
        match_type: MatchType::Bo3,
        loop_detection: LoopDetectionMode::Interactive,
    });
    runner
}

fn mana_pool(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count]
}

/// CR 100.4 + CR 103.1: both players keep their decks, and the chooser takes the first turn.
fn start_the_next_game(runner: &mut GameRunner) {
    let game_number = runner.state().game_number;
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::BetweenGamesSideboard { .. }
        ));
        let main = vec![DeckCardCount {
            name: "Mountain".into(),
            count: 60,
        }];
        runner
            .act(GameAction::SubmitSideboard {
                main,
                sideboard: vec![],
            })
            .expect("keep the deck");
    }
    runner
        .act(GameAction::ChoosePlayDraw { play_first: true })
        .expect("start the next game");
    let state = runner.state();
    assert_eq!(
        (state.match_phase, state.game_number),
        (MatchPhase::InGame, game_number)
    );
}

/// `(game number, winners)` per finished game of the match.
fn finished(state: &GameState) -> Vec<(u8, Vec<PlayerId>)> {
    record(state)
        .finished
        .iter()
        .map(|game| (game.game_number, game.winners.clone()))
        .collect()
}

fn shown(state: &GameState) -> Option<usize> {
    derive_views(state, Some(P0)).shown_result
}

/// The match after P0 forfeits it.
fn forfeited(state: &GameState) -> GameState {
    let mut state = state.clone();
    apply_trusted_match_forfeit(&mut state, P0, MatchForfeitCause::MatchConcede).expect("forfeit");
    state
}

/// The match after its event settled it without a winner.
fn settled(state: &GameState) -> GameState {
    let mut state = state.clone();
    apply_trusted_match_settlement(&mut state, None).expect("settle the match");
    state
}

/// Each finished game of a match keeps its result through sideboarding and the next game.
/// Neither a concession in the sideboarding window nor a match forfeit adds one.
#[test]
fn a_match_keeps_the_record_of_its_finished_games() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 3);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Red, 1));
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = best_of_three(scenario);
    assert!(
        forfeited(runner.state()).game_record.is_none(),
        "a forfeit in game one"
    );

    runner.cast(bolt).target_player(P1).resolve();
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    let first = (1, vec![P0]);
    assert_eq!(finished(state), std::slice::from_ref(&first));
    assert_eq!(shown(state), Some(0));
    let game_one = record(state);
    assert_eq!(game_one.departures.len(), 1);
    assert_eq!(departed(&game_one.departures[0]), [(P1, Some(2), false)]);
    for decided in [forfeited(state), settled(state)] {
        assert_eq!(finished(&decided), std::slice::from_ref(&first));
        assert_eq!(shown(&decided), None, "game one did not decide the match");
    }

    // `game_end` is not saved, so after a load only the match phase says that game one is over.
    let mut left = GameRunner::from_state(restore(save(state)));
    assert!(left.state().game_end.is_none());
    assert_eq!(left.state().match_phase, MatchPhase::BetweenGames);
    concede(&mut left, P0);
    assert!(left.state().players[0].is_eliminated);
    assert_eq!(record(left.state()), game_one);

    start_the_next_game(&mut runner);
    let state = runner.state();
    let game_two = record(state);
    assert_eq!(game_two.finished, game_one.finished);
    assert!(game_two.departures.is_empty(), "nobody has left game two");
    assert_eq!(shown(state), None, "game two is being played");
    for decided in [forfeited(state), settled(state)] {
        assert_eq!(finished(&decided), std::slice::from_ref(&first));
        assert_eq!(shown(&decided), None, "game one did not decide the match");
    }

    let mut won = GameRunner::from_state(state.clone());
    concede(&mut won, P1);
    assert_eq!(won.state().match_phase, MatchPhase::Completed);
    assert_eq!(finished(won.state()), [first.clone(), (2, vec![P0])]);
    assert_eq!(shown(won.state()), Some(1));
    assert_eq!(
        shown(&settled(won.state())),
        None,
        "the event took the result back"
    );

    concede(&mut runner, P0);
    assert_eq!(finished(runner.state()), [first, (2, vec![P1])]);
    assert_eq!(shown(runner.state()), Some(1));
}

/// A drawn game has no winners, and neither has a match its event settles without one, so only
/// the game's number tells the two results apart. CR 104.4b: Animate Dead on Worldgorger Dragon
/// is a loop of mandatory actions, which draws game one.
#[test]
fn a_drawn_game_is_not_the_result_of_a_match_settled_without_a_winner() {
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Black, 2));
    let mut runner = best_of_three(scenario);
    runner.cast(animate).target_object(dragon).resolve();
    for _ in 0..500 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => break,
        };
        runner.act(action).expect("the loop goes on");
    }

    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    assert_eq!(state.match_score.draws, 1, "reach guard: a draw");
    let first = [(1, vec![])];
    assert_eq!(finished(state), first);
    assert_eq!(shown(state), Some(0));
    let decided = settled(state);
    assert!(decided.match_forfeit_result.is_none());
    assert_eq!(finished(&decided), first);
    assert_eq!(shown(&decided), None, "settled between the games");

    start_the_next_game(&mut runner);
    let state = runner.state();
    assert_eq!(finished(state), first);
    assert_eq!(shown(state), None);
    let decided = settled(state);
    assert_eq!(finished(&decided), first);
    assert_eq!(shown(&decided), None, "settled during game two");
}

// The one card that made a player lose.

/// `player`'s departure as `state` recorded it.
fn departed_player(state: &GameState, player: PlayerId) -> DepartedPlayer {
    let recorded = record(state);
    recorded
        .departures
        .iter()
        .flat_map(|departure| &departure.players)
        .find(|departed| departed.player == player)
        .cloned()
        .unwrap_or_else(|| panic!("reach guard: {player:?} has left the game"))
}

/// A departed player's final blow as (card name, controller, cause, amount, taken_by).
fn final_blow(
    state: &GameState,
    player: PlayerId,
) -> Option<(String, PlayerId, BlowCause, u32, Option<PlayerId>)> {
    departed_player(state, player).final_blow.map(|blow| {
        (
            blow.card.name.clone(),
            blow.controller,
            blow.cause,
            blow.amount,
            blow.taken_by,
        )
    })
}

/// The same tuple a named final blow is asserted against.
fn blow(
    name: &str,
    controller: PlayerId,
    cause: BlowCause,
    amount: u32,
    taken_by: Option<PlayerId>,
) -> Option<(String, PlayerId, BlowCause, u32, Option<PlayerId>)> {
    Some((name.to_owned(), controller, cause, amount, taken_by))
}

/// This turn's damage `source` dealt to `player`, as amounts.
fn hit_amounts(state: &GameState, source: ObjectId, player: PlayerId) -> Vec<u32> {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|hit| hit.source_id == source && hit.target == TargetRef::Player(player))
        .map(|hit| hit.amount)
        .collect()
}

/// One attacker alone names the card; two at the same life are two sources.
#[test]
fn one_attacker_names_the_final_blow_and_two_name_nobody() {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    attack(&mut runner, &[bears]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(combat_hits_on(state, P1, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(
        final_blow(state, P1),
        blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P1))
    );

    let mut scenario = duel();
    let bears = [(); 2].map(|()| on_board(&mut scenario, P0, "Grizzly Bears"));
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    attack(&mut runner, &bears);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-2), "two hits of 2 from 2 life");
    assert_eq!(
        combat_hits_on(state, P1, bears[0]),
        [("Grizzly Bears", P0, 2)]
    );
    assert_eq!(
        combat_hits_on(state, P1, bears[1]),
        [("Grizzly Bears", P0, 2)]
    );
    assert_eq!(final_blow(state, P1), None);
}

/// CR 615.1 + CR 120.3a: a hit prevented completely leaves no note beside one that
/// lands in the same combat damage step. P0 attacks P1 with Hill Giant ({3}{R}, red,
/// 3/3) and Grizzly Bears ({1}{G}, green, 2/2). P1 activates Circle of Protection: Red
/// ("{1}: The next time a red source of your choice would deal damage to you this
/// turn, prevent that damage.") choosing Hill Giant, so all 3 of the Giant's damage is
/// prevented and the Bears' 2 is dealt; the final blow names the Bears alone.
#[test]
fn a_prevented_hit_beside_a_landed_one_names_only_the_landed_hit() {
    let mut scenario = duel();
    let giant = on_board(&mut scenario, P0, "Hill Giant");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let circle = on_board(&mut scenario, P1, "Circle of Protection: Red");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    ready(&mut runner, P1, &[WHITE]);
    let prevention = runner.state().objects[&circle]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::PreventDamage { .. }))
        .expect("reach guard: Circle of Protection: Red's prevention ability");
    let activated = runner.activate(circle, prevention).resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = activated.final_waiting_for()
    else {
        panic!(
            "reach guard: the Circle asks for its source, got {:?}",
            activated.final_waiting_for()
        );
    };
    assert_eq!(*player, P1);
    assert!(
        options.contains(&giant),
        "the red attacker is offered: {options:?}"
    );
    assert!(
        !options.contains(&bears),
        "the green attacker is not offered: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source: giant })
        .expect("P1 prevents Hill Giant's damage");
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the Circle's ability resolves"
    );
    assert_eq!(runner.life(P1), 2, "reach guard: no damage yet");

    attack_player(&mut runner, &[giant, bears], P1);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert!(
        combat_hits_on(state, P1, giant).is_empty(),
        "the red hit was prevented: {:?}",
        combat_hits_on(state, P1, giant)
    );
    assert_eq!(combat_hits_on(state, P1, bears), [("Grizzly Bears", P0, 2)]);
    assert!(
        hit_amounts(state, giant, P1).is_empty(),
        "nothing of Hill Giant's damage reached P1"
    );
    assert_eq!(hit_amounts(state, bears, P1), [2]);
    assert_eq!(
        final_blow(state, P1),
        blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P1))
    );
}

/// Suppressing another attacker's lifelink does not erase the source of a redirected lethal hit.
#[test]
fn suppressed_lifelink_preserves_the_redirected_final_blow() {
    let mut scenario = duel();
    scenario.with_life(P0, 1);
    let dawn = on_board(&mut scenario, P0, "Dawn of Hope");
    let vortex = in_hand(&mut scenario, P0, "Sulfuric Vortex");
    let mirror = in_hand(&mut scenario, P1, "Mirror Strike");
    let mut runner = scenario.build();
    let make_soldier = runner.state().objects[&dawn]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::Token { .. }))
        .expect("Dawn of Hope's Soldier ability");
    let [redirected, other] = [(); 2].map(|()| {
        ready(&mut runner, P0, &[WHITE; 4]);
        let activation = runner.activate(dawn, make_soldier).resolve();
        activation
            .events()
            .iter()
            .find_map(|event| match event {
                GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .expect("Dawn of Hope creates a Soldier")
    });
    next_turn_of(&mut runner, P1);
    next_turn_of(&mut runner, P0);
    // Cast Vortex after P0's upkeep so its upkeep damage cannot be the final blow.
    ready(&mut runner, P0, &[RED; 3]);
    runner.cast(vortex).resolve();
    assert_eq!(runner.life(P0), 1);

    declare_attack(&mut runner, &[redirected, other]);
    play_until(&mut runner, "priority after blockers", |runner| {
        runner.state().phase == Phase::DeclareBlockers
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    cast_at(
        &mut runner,
        P1,
        mirror,
        &[WHITE; 4],
        TargetRef::Object(redirected),
    );
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(hit_amounts(state, redirected, P0), [1]);
    assert_eq!(hit_amounts(state, other, P1), [1]);
    assert_eq!(departed_player(state, P0).life, Some(0));
    assert_eq!(
        final_blow(state, P0),
        blow("Soldier", P0, BlowCause::Damage, 1, Some(P0))
    );
}

/// Harm's Way ({W}, "The next 2 damage that a source of your choice would deal to you
/// and/or permanents you control this turn is dealt to any target instead."): P1 casts it
/// targeting P0 and chooses the unblocked Grizzly Bears. All 2 damage of the Bears' attack is
/// redirected to P0, who is at 2 life. The Bears dealt the lethal damage, so the final blow
/// names Grizzly Bears for 2, taken by P0.
#[test]
fn a_whole_harms_way_redirect_names_the_attacker_for_the_lethal_hit() {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let harms_way = in_hand(&mut scenario, P1, "Harm's Way");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0, P1], 2);
    ready(&mut runner, P1, &[WHITE]);
    let cast = runner.cast(harms_way).target_player(P0).commit().resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = cast.final_waiting_for()
    else {
        panic!(
            "reach guard: Harm's Way asks for its source, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert_eq!(*player, P1, "P1 chooses the source of its own redirection");
    assert!(
        options.contains(&bears),
        "the unblocked attacker is a legal redirection source: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source: bears })
        .expect("P1 redirects all 2 of Grizzly Bears' damage to P0");
    let state = runner.state();
    assert!(state.stack.is_empty(), "reach guard: Harm's Way resolves");
    assert_eq!(
        state.objects[&harms_way].zone,
        Zone::Graveyard,
        "reach guard: Harm's Way is in the graveyard"
    );
    assert_eq!(
        runner.life(P0),
        2,
        "reach guard: no damage has been dealt yet"
    );
    assert_eq!(
        runner.life(P1),
        2,
        "reach guard: no damage has been dealt yet"
    );

    attack_player(&mut runner, &[bears], P1);
    // CR 614.9 + CR 120.3a + CR 704.5a: the same Bears deal all 2 to P0,
    // whose life falls to zero; P1 takes none.
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(runner.life(P1), 2, "no residual damage reached P1");
    assert!(!state.players[1].is_eliminated, "P1 survives");
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert!(
        hit_amounts(state, bears, P1).is_empty(),
        "none of the Bears' damage reached P1"
    );
    assert_eq!(hit_amounts(state, bears, P0), [2]);
    assert_eq!(
        combat_hits_on(state, P0, bears),
        [("Grizzly Bears", P0, 2)],
        "the redirected damage is still the Bears' combat damage"
    );
    assert_eq!(
        final_blow(state, P0),
        blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P0))
    );
}

/// CR 614.9: Harm's Way redirects only 2 of Hill Giant's 3 damage. The record leaves
/// the entire combat batch unnamed, even the unrelated lethal hit on P2.
#[test]
fn split_combat_batch_leaves_unrelated_bears_unnamed() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let giant = on_board(&mut scenario, P0, "Hill Giant");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let harms_way = in_hand(&mut scenario, P1, "Harm's Way");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0, P2], 2);
    ready(&mut runner, P1, &[WHITE]);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.life(P1), 20);

    // CR 601.2c + CR 609.7a: P1 targets P0 at cast time and chooses a permanent on resolution.
    let cast = runner.cast(harms_way).target_player(P0).resolve();
    assert!(matches!(
        cast.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P1, options, .. }
            if options.contains(&giant) && options.contains(&bears)
    ));
    runner
        .act(GameAction::ChooseDamageSource { source: giant })
        .expect("P1 chooses Hill Giant, not Grizzly Bears");
    let state = runner.state();
    assert_eq!(state.objects[&harms_way].zone, Zone::Graveyard);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.damage_dealt_this_turn.is_empty());

    // CR 802.3 + CR 802.4: choose a defender per attacker; neither defender blocks.
    play_until(&mut runner, "the attack", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    runner
        .declare_attackers(&[
            (giant, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P2)),
        ])
        .expect("attack both defenders together");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    // CR 510.1a + CR 510.1b + CR 510.2: the unblocked attackers deal their power simultaneously.
    assert_eq!(state.damage_dealt_this_turn.len(), 3);
    assert_eq!(combat_hits_on(state, P1, giant), [("Hill Giant", P0, 1)]);
    assert_eq!(combat_hits_on(state, P0, giant), [("Hill Giant", P0, 2)]);
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);

    // CR 120.3a + CR 704.5a + CR 704.3: P0 and P2 reach zero and lose in the same check.
    let result = only_result(&runner);
    assert_eq!(result.winners, [P1]);
    assert_eq!(runner.life(P1), 19);
    assert_eq!(result.departures.len(), 1);
    assert_eq!(result.departures[0].players.len(), 2);
    for player in [P0, P2] {
        let left = departed_player(state, player);
        assert_eq!(left.life, Some(0));
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    }
    assert_eq!(final_blow(state, P2), None);
    assert_eq!(final_blow(state, P0), None);
}

/// CR 601.2c + CR 608.2b + CR 609.7a: Harm's Way targets P0 and, as it resolves with
/// that target still legal, P1 chooses the spell waiting underneath it on the stack.
fn fresh_stack_harms_way(
    name: &str,
    hits_on_p1: &[u32],
    life_p1: i32,
    expected: Option<(String, PlayerId, BlowCause, u32, Option<PlayerId>)>,
) {
    let mut scenario = duel();
    let spell = in_hand(&mut scenario, P0, name);
    let harms_way = in_hand(&mut scenario, P1, "Harm's Way");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 2);
    ready(&mut runner, P0, &[RED]);
    runner
        .state_mut()
        .add_mana_to_pool(P1, ManaUnit::new(WHITE, ObjectId(0), false, vec![]));

    let mut commit = runner.cast(spell).target_player(P1).commit();
    commit
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    let response = commit.cast(harms_way).target_player(P0).resolve();
    assert!(matches!(
        response.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&spell)
    ));
    commit
        .act(GameAction::ChooseDamageSource { source: spell })
        .expect("P1 chooses the original spell");
    let state = commit.state();
    assert_eq!(state.objects[&harms_way].zone, Zone::Graveyard);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, spell);
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    assert_eq!((state.players[0].life, state.players[1].life), (2, 20));
    assert!(state.damage_dealt_this_turn.is_empty());

    let shield = state
        .pending_damage_replacements
        .iter()
        .find(|shield| {
            !shield.is_consumed
                && matches!(
                    shield.shield_kind,
                    ShieldKind::Redirection {
                        amount: PreventionAmount::Next(2),
                        lifetime: RedirectionLifetime::OneOpportunity,
                        ..
                    }
                )
        })
        .expect("Harm's Way left an unspent two-damage redirect");
    assert_eq!(shield.source_controller, Some(P1));
    assert_eq!(
        shield.damage_source_filter,
        Some(TargetFilter::SpecificObject { id: spell })
    );
    assert_eq!(
        shield
            .chosen_damage_source
            .map(|chosen| (chosen.object_id, chosen.incarnation)),
        Some((spell, state.objects[&spell].incarnation))
    );
    assert_eq!(
        shield.damage_target_filter,
        Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
            player: DamageTargetPlayerScope::Controller,
            permanent_type: None,
            source_scope: SourceExclusion::Include,
        })
    );
    assert_eq!(
        shield.redirect_target,
        Some(TargetFilter::SpecificPlayer { id: P0 })
    );

    let outcome = commit.resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::GameOver { .. }
    ));
    assert_over(&runner, false);
    let state = runner.state();
    // CR 614.9: the original spell deals the redirected damage as well as any remainder.
    assert_eq!(state.damage_dealt_this_turn.len(), 1 + hits_on_p1.len());
    assert!(state
        .damage_dealt_this_turn
        .iter()
        .all(|hit| !hit.is_combat && hit.source_id == spell && hit.source_controller == P0));
    assert_eq!(hit_amounts(state, spell, P0), [2]);
    assert_eq!(hit_amounts(state, spell, P1), hits_on_p1);

    // CR 120.3a + CR 704.5a: P0 loses the last 2 life to the redirected damage.
    assert_eq!(only_result(&runner).winners, [P1]);
    assert_eq!(runner.life(P1), life_p1);
    let left = departed_player(state, P0);
    assert_eq!(left.life, Some(0));
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(final_blow(state, P0), expected);
}

#[test]
fn fresh_stack_harms_way_bolt_split_is_unnamed() {
    fresh_stack_harms_way("Lightning Bolt", &[1], 19, None);
}

#[test]
fn fresh_stack_harms_way_shock_whole_is_named() {
    fresh_stack_harms_way(
        "Shock",
        &[],
        20,
        blow("Shock", P0, BlowCause::Damage, 2, Some(P0)),
    );
}

/// CR 120.4a + CR 120.8 + CR 120.3a + CR 704.5a: under P1's Zilortha, an
/// undamaged Yoked Ox's lethal damage is its power 0, so all 4 of Flame Spill's
/// damage is excess and goes to P1 instead. The Ox is dealt no damage, P1 loses,
/// and the final blow names Flame Spill for 4, taken by P1.
#[test]
fn whole_excess_redirect_names_the_lethal_flame_spill() {
    let mut scenario = duel();
    let zilortha = on_board(&mut scenario, P1, "Zilortha, Strength Incarnate");
    let ox = on_board(&mut scenario, P1, "Yoked Ox");
    let spill = in_hand(&mut scenario, P0, "Flame Spill");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 4);
    assert!(
        runner.state().pending_damage_replacements.is_empty(),
        "reach guard: no replacement shield selects the batch; the unscheduled path runs"
    );
    assert_eq!(
        runner.state().objects[&zilortha].zone,
        Zone::Battlefield,
        "reach guard: Zilortha is on the battlefield"
    );

    ready(&mut runner, P0, &[RED, RED, RED]);
    let outcome = runner.cast(spill).target_object(ox).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::GameOver { .. }),
        "reach guard: the damage resolved to the loss, got {:?}",
        outcome.final_waiting_for()
    );
    assert_over(&runner, false);
    let state = runner.state();
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { target: TargetRef::Object(object), .. } if *object == ox
        )),
        "CR 120.8: the Ox is dealt no damage: {:?}",
        outcome.events()
    );
    assert!(
        state
            .damage_dealt_this_turn
            .iter()
            .all(|record| record.target != TargetRef::Object(ox)),
        "CR 120.8: the Ox has no damage record"
    );
    assert_eq!(state.objects[&ox].zone, Zone::Battlefield);
    assert_eq!(state.objects[&ox].damage_marked(Reader::Outside), 0);
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, spill, P1), [4]);
    assert_eq!(
        final_blow(state, P1),
        blow("Flame Spill", P0, BlowCause::Damage, 4, Some(P1))
    );
}

/// The same three-card witness with P0's Harm's Way shield active on Zilortha:
/// the unspent finite redirect makes Flame Spill take the scheduled batch path,
/// though it cannot match Flame Spill's source or P1 as recipient. The whole
/// redirect still names Flame Spill for 4, taken by P1.
#[test]
fn scheduled_whole_excess_redirect_names_the_lethal_flame_spill() {
    let mut scenario = duel();
    let zilortha = on_board(&mut scenario, P1, "Zilortha, Strength Incarnate");
    let ox = on_board(&mut scenario, P1, "Yoked Ox");
    let harms_way = in_hand(&mut scenario, P0, "Harm's Way");
    let spill = in_hand(&mut scenario, P0, "Flame Spill");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 4);
    ready(&mut runner, P0, &[WHITE]);
    let cast = runner.cast(harms_way).target_player(P1).commit().resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = cast.final_waiting_for()
    else {
        panic!(
            "reach guard: Harm's Way asks for its source, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "P0 chooses the source of its own redirection");
    assert!(
        options.contains(&zilortha),
        "Zilortha is a legal redirection source: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source: zilortha })
        .expect("P0 selects Zilortha for Harm's Way");
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: Harm's Way resolves"
    );
    assert_eq!(
        runner.state().objects[&harms_way].zone,
        Zone::Graveyard,
        "reach guard: Harm's Way is in the graveyard"
    );
    assert!(
        runner
            .state()
            .pending_damage_replacements
            .iter()
            .any(|shield| {
                !shield.is_consumed
                    && matches!(
                        shield.shield_kind,
                        ShieldKind::Redirection {
                            amount: PreventionAmount::Next(2),
                            lifetime: RedirectionLifetime::OneOpportunity,
                            ..
                        }
                    )
            }),
        "reach guard: an unspent finite redirect selects the batch scheduler"
    );

    ready(&mut runner, P0, &[RED, RED, RED]);
    let outcome = runner.cast(spill).target_object(ox).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::GameOver { .. }),
        "reach guard: the damage resolved to the loss, got {:?}",
        outcome.final_waiting_for()
    );
    assert_over(&runner, false);
    let state = runner.state();
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { target: TargetRef::Object(object), .. } if *object == ox
        )),
        "CR 120.8: the Ox is dealt no damage: {:?}",
        outcome.events()
    );
    assert!(
        state
            .damage_dealt_this_turn
            .iter()
            .all(|record| record.target != TargetRef::Object(ox)),
        "CR 120.8: the Ox has no damage record"
    );
    assert_eq!(state.objects[&ox].zone, Zone::Battlefield);
    assert_eq!(state.objects[&ox].damage_marked(Reader::Outside), 0);
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, spill, P1), [4]);
    assert_eq!(
        final_blow(state, P1),
        blow("Flame Spill", P0, BlowCause::Damage, 4, Some(P1))
    );
}

/// CR 120.4a: a true excess split deals the lethal portion to the creature and
/// the remainder to its controller. The split stays unnamed; only a whole
/// redirect to one controller is one named leg.
#[test]
fn true_excess_split_does_not_name_the_final_blow() {
    let mut scenario = duel();
    on_board(&mut scenario, P1, "Zilortha, Strength Incarnate");
    let bears = on_board(&mut scenario, P1, "Grizzly Bears");
    let spill = in_hand(&mut scenario, P0, "Flame Spill");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(
        &mut runner,
        P0,
        spill,
        &[RED, RED, RED],
        TargetRef::Object(bears),
    );
    assert_over(&runner, false);
    let state = runner.state();
    assert!(
        state
            .damage_dealt_this_turn
            .iter()
            .any(|hit| hit.target == TargetRef::Object(bears) && hit.amount == 2),
        "CR 120.4a: the creature takes its lethal 2"
    );
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, spill, P1), [2]);
    assert_eq!(final_blow(state, P1), None);
}

/// CR 120.4a + CR 120.3a + CR 704.5a: Harm's Way ("The next 2 damage that a
/// source of your choice would deal to you and/or permanents you control this
/// turn is dealt to any target instead.") names P1's Prodigal Pyromancer
/// ("{T}: This creature deals 1 damage to any target.") as its source and
/// protects P0 and permanents P0 controls. The unspent finite redirect makes
/// Flame Spill ("Flame Spill deals 4 damage to target creature. Excess damage
/// is dealt to that creature's controller instead.") take the scheduled batch
/// path, though the shield cannot match its source or protected set. The 1/1
/// Pyromancer takes its lethal 1 and P1 takes the excess 3, falling from 3 life
/// to 0 and losing; the true excess split names no final blow.
#[test]
fn scheduled_true_excess_split_does_not_name_the_final_blow() {
    let mut scenario = duel();
    let pyromancer = on_board(&mut scenario, P1, "Prodigal Pyromancer");
    let harms_way = in_hand(&mut scenario, P0, "Harm's Way");
    let spill = in_hand(&mut scenario, P0, "Flame Spill");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);
    ready(&mut runner, P0, &[WHITE]);
    let cast = runner.cast(harms_way).target_player(P1).commit().resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = cast.final_waiting_for()
    else {
        panic!(
            "reach guard: Harm's Way asks for its source, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "P0 chooses the source of its own redirection");
    assert!(
        options.contains(&pyromancer),
        "Prodigal Pyromancer is a legal redirection source: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source: pyromancer })
        .expect("P0 selects Prodigal Pyromancer for Harm's Way");
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: Harm's Way resolves"
    );
    assert_eq!(
        runner.state().objects[&harms_way].zone,
        Zone::Graveyard,
        "reach guard: Harm's Way is in the graveyard"
    );
    let state = runner.state();
    let shield = state
        .pending_damage_replacements
        .iter()
        .find(|shield| {
            !shield.is_consumed
                && matches!(
                    shield.shield_kind,
                    ShieldKind::Redirection {
                        amount: PreventionAmount::Next(2),
                        lifetime: RedirectionLifetime::OneOpportunity,
                        ..
                    }
                )
        })
        .expect("reach guard: an unspent finite redirect selects the batch scheduler");
    assert_eq!(
        shield.source_controller,
        Some(P0),
        "reach guard: Harm's Way protects its caster P0"
    );
    assert_eq!(
        shield.damage_source_filter,
        Some(TargetFilter::SpecificObject { id: pyromancer }),
        "reach guard: the shield names Pyromancer, not the Flame Spill spell"
    );
    assert_eq!(
        shield
            .chosen_damage_source
            .map(|chosen| (chosen.object_id, chosen.incarnation)),
        Some((pyromancer, state.objects[&pyromancer].incarnation)),
        "reach guard: the pinned source is the live Pyromancer incarnation"
    );
    assert_eq!(
        shield.damage_target_filter,
        Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
            player: DamageTargetPlayerScope::Controller,
            permanent_type: None,
            source_scope: SourceExclusion::Include,
        }),
        "reach guard: the shield protects P0 and permanents P0 controls"
    );
    assert_eq!(
        shield.redirect_target,
        Some(TargetFilter::SpecificPlayer { id: P1 }),
        "reach guard: Harm's Way redirects to its target P1"
    );
    assert_eq!(
        state.objects[&pyromancer].controller, P1,
        "reach guard: Prodigal Pyromancer is outside P0's protected set"
    );

    ready(&mut runner, P0, &[RED, RED, RED]);
    let outcome = runner.cast(spill).target_object(pyromancer).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::GameOver { .. }),
        "reach guard: the damage resolved to the loss, got {:?}",
        outcome.final_waiting_for()
    );
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    let pyromancer_hits: Vec<u32> = state
        .damage_dealt_this_turn
        .iter()
        .filter(|hit| hit.source_id == spill && hit.target == TargetRef::Object(pyromancer))
        .map(|hit| hit.amount)
        .collect();
    assert_eq!(
        pyromancer_hits,
        [1],
        "CR 120.4a: the 1/1 Pyromancer takes its lethal 1"
    );
    assert_eq!(hit_amounts(state, spill, P1), [3]);
    assert_eq!(final_blow(state, P1), None);
}

/// A spell that takes a player from above the limit to it names its damage; an earlier spell is
/// not added to it.
#[test]
fn one_bolt_names_itself_and_an_earlier_bolt_is_not_added() {
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(departed_player(state, P1).life, Some(0));
    assert_eq!(hit_amounts(state, bolt, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1))
    );

    let mut scenario = duel();
    let bolts = [(); 2].map(|()| in_hand(&mut scenario, P0, "Lightning Bolt"));
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 6);
    cast_at(&mut runner, P0, bolts[0], &[RED], TargetRef::Player(P1));
    assert_eq!(
        runner.life(P1),
        3,
        "reach guard: the first Bolt hit and left the limit"
    );
    assert_eq!(hit_amounts(runner.state(), bolts[0], P1), [3]);
    cast_at(&mut runner, P0, bolts[1], &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, bolts[1], P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1)),
        "only the second Bolt is since the last check"
    );
}

/// Char aimed at its controller hits the same player twice in one resolution, so the damage adds
/// up under the one card.
#[test]
fn one_spell_that_hits_twice_names_itself_once() {
    let mut scenario = duel();
    let char = in_hand(&mut scenario, P0, "Char");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 6);
    cast_at(
        &mut runner,
        P0,
        char,
        &[RED, RED, RED],
        TargetRef::Player(P0),
    );
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, char, P0), [4, 2]);
    assert_eq!(
        final_blow(state, P0),
        blow("Char", P0, BlowCause::Damage, 6, Some(P0))
    );
}

/// A gain turned into a life loss in the same resolution as the hit names nobody: Lightning Helix
/// at its controller under Furnace of Rath deals 6, and P1's Tainted Remedy turns its gain of 3
/// into a loss of 3. Without Tainted Remedy the gain leaves 0 life and the Helix is named.
#[test]
fn a_loss_in_the_same_resolution_as_a_hit_names_nobody() {
    let mut scenario = duel();
    on_board(&mut scenario, P0, "Furnace of Rath");
    let helix = in_hand(&mut scenario, P0, "Lightning Helix");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 3);
    cast_at(&mut runner, P0, helix, &[RED, WHITE], TargetRef::Player(P0));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0), "6 damage then 3 life gained");
    assert_eq!(hit_amounts(state, helix, P0), [6]);
    assert_eq!(
        final_blow(state, P0),
        blow("Lightning Helix", P0, BlowCause::Damage, 6, Some(P0))
    );

    let mut scenario = duel();
    on_board(&mut scenario, P0, "Furnace of Rath");
    let remedy = on_board(&mut scenario, P1, "Tainted Remedy");
    let helix = in_hand(&mut scenario, P0, "Lightning Helix");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 3);
    cast_at(&mut runner, P0, helix, &[RED, WHITE], TargetRef::Player(P0));
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(
        state.objects[&remedy].zone,
        Zone::Battlefield,
        "reach guard: Tainted Remedy is there"
    );
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-6), "6 damage then 3 life lost");
    assert_eq!(hit_amounts(state, helix, P0), [6]);
    assert_eq!(final_blow(state, P0), None);
}

/// Exsanguinate kills by life loss alone, so nobody is named; the same life killed by Lightning
/// Bolt is the Bolt's.
#[test]
fn a_drain_that_kills_names_nobody() {
    let mut scenario = duel();
    let exsanguinate = in_hand(&mut scenario, P0, "Exsanguinate");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    ready(&mut runner, P0, &[BLACK; 4]);
    runner.cast(exsanguinate).x(2).resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert!(state.damage_dealt_this_turn.is_empty(), "nothing hit P1");
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-1));
    assert_eq!(hit_amounts(state, bolt, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1))
    );
}

/// Platinum Angel holds the loss at 0 life; when it leaves in a later resolution, or in the
/// combat of another small hit, nobody is named. Without the Angel the first hit is named.
#[test]
fn platinum_angel_holds_back_the_final_blow() {
    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(
        departed_player(state, P1).reasons,
        BTreeSet::from([LossReason::LifeTotal])
    );
    assert_eq!(departed_player(state, P1).life, Some(0));
    assert_eq!(hit_amounts(state, shock, P1), [2]);
    assert_eq!(
        final_blow(state, P1),
        blow("Shock", P0, BlowCause::Damage, 2, Some(P1))
    );

    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let murder = in_hand(&mut scenario, P0, "Murder");
    let angel = on_board(&mut scenario, P1, "Platinum Angel");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 0, "reach guard: the Angel holds the loss");
    assert_eq!(runner.state().objects[&angel].zone, Zone::Battlefield);
    cast_at(
        &mut runner,
        P0,
        murder,
        &[BLACK; 3],
        TargetRef::Object(angel),
    );
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, shock, P1), [2]);
    assert_eq!(state.objects[&angel].zone, Zone::Graveyard);
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let yargle = on_board(&mut scenario, P0, "Yargle and Multani");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let angel = on_board(&mut scenario, P1, "Platinum Angel");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 0, "reach guard: the Angel holds the loss");
    declare_attack_on(&mut runner, &[yargle, bears], P1);
    play_until(&mut runner, "the blockers", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        )
    });
    runner
        .declare_blockers(&[(angel, yargle)])
        .expect("block Yargle");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-2), "0 life, then 2 from the Bears");
    assert_eq!(state.objects[&angel].zone, Zone::Graveyard);
    assert_eq!(hit_amounts(state, bears, P1), [2]);
    assert!(
        combat_hits_on(state, P1, yargle).is_empty(),
        "Yargle hit the Angel"
    );
    assert_eq!(final_blow(state, P1), None);
}

/// The team shares the one card; two sources name nobody. Earthquake on teammates adds both
/// hits under the one spell and has no single taker.
#[test]
fn a_two_headed_team_shares_the_final_blow() {
    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2, P3], 1);
    attack_player(&mut runner, &[bears], P2);
    assert_over(&runner, false);
    let state = runner.state();
    let both = blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P2));
    for player in [P2, P3] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), both);
    }
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);
    assert!(combat_hits_on(state, P3, bears).is_empty());

    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let giant = on_board(&mut scenario, P0, "Hill Giant");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2], 2);
    set_life(&mut runner, &[P3], 3);
    play_until(&mut runner, "the attack", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P2)),
            (giant, AttackTarget::Player(P3)),
        ])
        .expect("declare the attack");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    for player in [P2, P3] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), None);
    }
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(combat_hits_on(state, P3, giant), [("Hill Giant", P0, 3)]);

    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let quake = in_hand(&mut scenario, P0, "Earthquake");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2, P3], 1);
    cast_earthquake(&mut runner, P0, quake);
    assert_over(&runner, false);
    let state = runner.state();
    let both = blow("Earthquake", P0, BlowCause::Damage, 2, None);
    for player in [P2, P3] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), both);
    }
    assert_eq!(hit_amounts(state, quake, P2), [1]);
    assert_eq!(hit_amounts(state, quake, P3), [1]);
}

/// CR 903.9a: Murder puts the commander into the graveyard, then its owner moves it back.
fn murder_commander(
    runner: &mut GameRunner,
    caster: PlayerId,
    murder: ObjectId,
    commander: ObjectId,
) {
    cast_at(
        runner,
        caster,
        murder,
        &[BLACK; 3],
        TargetRef::Object(commander),
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CommanderZoneChoice {
            player: P0,
            commander_id,
            current_zone: Zone::Graveyard,
        } if commander_id == commander
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("return the commander to the command zone");
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
}

fn recast_ghalta_names_its_lethal_hit(serra_ascendant: bool) {
    let mut scenario = commander_game(["Forest", "Swamp", "Plains"]);
    let name = "Ghalta, Primal Hunger";
    let ghalta = commander_in_command_zone(&mut scenario, P0, name);
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let murder = in_hand(&mut scenario, P1, "Murder");
    if serra_ascendant {
        on_board(&mut scenario, P2, "Serra Ascendant");
    }
    let mut runner = scenario.build();
    let starting_life = if serra_ascendant { 50 } else { 40 };
    set_life(&mut runner, &[P2], starting_life);
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    let first_incarnation = runner.state().objects[&ghalta].incarnation;
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    assert_eq!(runner.life(P2), starting_life - 12);
    assert_eq!(combat_hits_on(runner.state(), P2, ghalta), [(name, P0, 12)]);
    assert_eq!(commander_damage_on(runner.state(), P2, ghalta), 12);

    murder_commander(&mut runner, P1, murder, ghalta);
    next_round(&mut runner);
    cast_commander(&mut runner, ghalta, &[GREEN; 14]);
    assert_ne!(
        runner.state().objects[&ghalta].incarnation,
        first_incarnation
    );
    next_round(&mut runner);
    // With the Ascendant, this hit also takes its controller from 38 to 26 life.
    attack_player(&mut runner, &[ghalta], P2);

    let state = runner.state();
    assert_eq!(runner.life(P2), starting_life - 24);
    assert_eq!(combat_hits_on(state, P2, ghalta), [(name, P0, 12)]);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named(name, P0)
    );
    assert_eq!(
        final_blow(state, P2),
        blow(name, P0, BlowCause::CommanderDamage, 12, Some(P2))
    );
}

/// CR 400.7 + CR 903.10a: a new permanent, still the same commander.
#[test]
fn a_recast_ghaltas_lethal_hit_names_it() {
    recast_ghalta_names_its_lethal_hit(false);
}

#[test]
fn a_recast_ghaltas_lethal_hit_names_it_with_serra_ascendant() {
    recast_ghalta_names_its_lethal_hit(true);
}

/// CR 903.10a: one hit for 21 is enough, even with life to spare.
#[test]
fn a_commanders_first_hit_for_twenty_one_names_it() {
    let mut scenario = commander_game(["Swamp", "Forest", "Plains"]);
    let name = "Yargle and Multani";
    let yargle = commander_in_command_zone(&mut scenario, P0, name);
    commander_in_command_zone(&mut scenario, P1, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let growth = in_hand(&mut scenario, P0, "Giant Growth");
    let mut runner = scenario.build();
    cast_commander(
        &mut runner,
        yargle,
        &[BLACK, BLACK, GREEN, GREEN, GREEN, GREEN],
    );
    next_round(&mut runner);
    assert_eq!(commander_damage_on(runner.state(), P1, yargle), 0);
    cast_at(&mut runner, P0, growth, &[GREEN], TargetRef::Object(yargle));
    attack(&mut runner, &[yargle]);

    let state = runner.state();
    assert_eq!(runner.life(P1), 19);
    assert_eq!(combat_hits_on(state, P1, yargle), [(name, P0, 21)]);
    assert_eq!(commander_damage_on(state, P1, yargle), 21);
    assert_eq!(
        left_with(&runner, P1, LossReason::CommanderDamage),
        commander_named(name, P0)
    );
    assert_eq!(
        final_blow(state, P1),
        blow(name, P0, BlowCause::CommanderDamage, 21, Some(P1))
    );
}

/// Ghalta's hit that takes P2 to 0 life and past 21 commander damage names Ghalta, and it stays
/// named with life left over beside another attacker. Life 0 from an ordinary attacker names
/// nobody, and a loss held back by Platinum Angel names nobody while the commander is named.
#[test]
fn a_commander_at_the_limit_names_itself() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2], 18);
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    assert_eq!(runner.life(P2), 6, "reach guard: the first hit");
    assert_eq!(commander_damage_on(runner.state(), P2, ghalta), 12);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), -6);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    let left = departed_player(state, P2);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::CommanderDamage])
    );
    assert_eq!(left.life, Some(-6));
    assert_eq!(left.commander, commander_named("Ghalta, Primal Hunger", P0));
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    assert_eq!(
        final_blow(state, P2),
        blow(
            "Ghalta, Primal Hunger",
            P0,
            BlowCause::CommanderDamage,
            12,
            Some(P2)
        )
    );

    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta, bears], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), 14, "plenty of life left");
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named("Ghalta, Primal Hunger", P0)
    );
    assert_eq!(
        final_blow(state, P2),
        blow(
            "Ghalta, Primal Hunger",
            P0,
            BlowCause::CommanderDamage,
            12,
            Some(P2)
        )
    );

    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2], 26);
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    assert_eq!(runner.life(P2), 14);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta, bears], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), 0);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    let left = departed_player(state, P2);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::CommanderDamage])
    );
    assert_eq!(left.life, Some(0));
    assert_eq!(left.commander, commander_named("Ghalta, Primal Hunger", P0));
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(final_blow(state, P2), None);

    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let naturalize = in_hand(&mut scenario, P0, "Naturalize");
    let (mut runner, ghalta, angel) = ghalta_through_an_angel(scenario);
    cast_at(
        &mut runner,
        P0,
        naturalize,
        &[GREEN, GREEN],
        TargetRef::Object(angel),
    );
    let state = runner.state();
    assert_eq!(state.turn_number, 8);
    assert_eq!(runner.life(P2), 16);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        left_with(&runner, P2, LossReason::CommanderDamage),
        commander_named("Ghalta, Primal Hunger", P0)
    );
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    assert_eq!(final_blow(state, P2), None);

    // Twin without the Angel: the second hit itself takes P2 out and is named.
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    next_round(&mut runner);
    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(runner.life(P2), 16);
    assert_eq!(commander_damage_on(state, P2, ghalta), 24);
    assert_eq!(
        final_blow(state, P2),
        blow(
            "Ghalta, Primal Hunger",
            P0,
            BlowCause::CommanderDamage,
            12,
            Some(P2)
        )
    );
}

/// Shield Broker lets P1 survive 24 commander damage by taking Platinum Angel. In the third
/// combat, the Angel blocks Colossapede and loses its shield counter during damage delivery.
/// It returns to P0 before the loss check, while Ghalta's latest hit is still in the notes.
#[test]
fn a_commander_hit_at_the_limit_behind_an_angel_names_nobody() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (player, land, count) in [(P0, "Forest", 97), (P1, "Island", 98)] {
        for _ in 0..count {
            scenario.add_real_card(player, land, Zone::Library, db());
        }
    }
    let ghalta = commander_in_command_zone(&mut scenario, P0, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P1, "Kenrith, the Returned King");
    let colossapede = on_board(&mut scenario, P0, "Colossapede");
    let angel = on_board(&mut scenario, P0, "Platinum Angel");
    let broker = in_hand(&mut scenario, P1, "Shield Broker");
    let mut runner = scenario.build();
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    next_turn_of(&mut runner, P1);
    ready(&mut runner, P1, &[BLUE; 5]);
    runner.cast(broker).target_object(angel).resolve();

    next_turn_of(&mut runner, P0);
    attack_player(&mut runner, &[ghalta], P1);
    assert_eq!(
        commander_damage_on(runner.state(), P1, ghalta),
        12,
        "reach guard: the first commander hit"
    );
    // The Angel hits Colossapede before Ghalta's third hit is noted. Make that a
    // repeat combat hit so it doesn't dirty layers and mask the at-limit veto.
    next_turn_of(&mut runner, P1);
    attack_player(&mut runner, &[angel], P0);
    assert_eq!(
        combat_hits_on(runner.state(), P0, angel),
        [("Platinum Angel", P1, 4)]
    );
    next_turn_of(&mut runner, P0);
    attack_player(&mut runner, &[ghalta], P1);
    let state = runner.state();
    assert_eq!(commander_damage_on(state, P1, ghalta), 24);
    assert_eq!(runner.life(P1), 16);
    assert_eq!(state.objects[&angel].controller, P1);
    assert!(engine::game::sba::player_has_cant_lose(state, P1));
    assert!(!state.players[1].is_eliminated);
    assert!(
        state
            .loss_notes
            .get()
            .as_ref()
            .is_some_and(|kept| kept.notes.is_empty()),
        "reach guard: the loss check at 24 cleared the notes and the Angel kept P1 alive"
    );

    next_turn_of(&mut runner, P0);
    assert_eq!(
        runner.state().objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    declare_attack_on(&mut runner, &[ghalta, colossapede], P1);
    play_until(&mut runner, "the blockers", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        )
    });
    runner
        .declare_blockers(&[(angel, colossapede)])
        .expect("block Colossapede");
    let combat = runner.combat_damage();
    assert!(
        combat.events().iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Shield,
                count: 1,
                ..
            } if *object_id == angel
        )),
        "reach guard: combat removes the Angel's only shield"
    );
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(
        (state.objects[&angel].zone, state.objects[&angel].controller),
        (Zone::Battlefield, P0),
        "reach guard: the Angel survives and returns to P0"
    );
    assert_eq!(runner.life(P1), 4);
    assert_eq!(commander_damage_on(state, P1, ghalta), 36);
    assert_eq!(
        combat_hits_on(state, P1, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    // The terminal loss check returns before clearing the notes it used.
    let total = LossTotal::Commander {
        player: P1,
        commander: ghalta,
    };
    let note = state
        .loss_notes
        .get()
        .as_ref()
        .and_then(|kept| kept.notes.iter().find(|note| note.total == total))
        .expect("reach guard: the loss check saw a note for Ghalta's third hit");
    assert_eq!(note.before, TotalBefore::AtLimit);
    assert!(
        matches!(
            &note.by,
            NotedSource::Alone {
                controller: P0,
                card,
                amount: 12,
                taken_by: Some(P1),
                ..
            } if card.name == "Ghalta, Primal Hunger"
        ),
        "reach guard: the at-limit note could name Ghalta"
    );
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::CommanderDamage]));
    assert_eq!(left.life, Some(4));
    assert_eq!(left.commander, commander_named("Ghalta, Primal Hunger", P0));
    assert_eq!(final_blow(state, P1), None);
}

/// Yargle and Multani has infect through Phyresis and P2 controls Solemnity, so its 18 damage is
/// combat damage that makes no poison counters. On turn 8 it (18 more commander damage) and Grizzly
/// Bears (2 life) take P2 to 0 life and 36 commander damage in one combat damage step: the life
/// note is the Bears alone and the commander note is the commander alone, so neither is named.
#[test]
fn two_sources_behind_one_loss_name_nobody() {
    let mut scenario = commander_game(["Forest", "Island", "Plains"]);
    let yargle = commander_in_command_zone(&mut scenario, P0, "Yargle and Multani");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    on_board(&mut scenario, P2, "Solemnity");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let phyresis = in_hand(&mut scenario, P0, "Phyresis");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2], 2);
    cast_commander(
        &mut runner,
        yargle,
        &[BLACK, BLACK, GREEN, GREEN, GREEN, GREEN],
    );
    cast_at(
        &mut runner,
        P0,
        phyresis,
        &[BLACK, BLACK],
        TargetRef::Object(yargle),
    );
    assert_eq!(
        runner.state().objects[&phyresis].attached_to,
        Some(AttachTarget::Object(yargle)),
        "reach guard: Phyresis enchants the commander"
    );
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (5, P0),
        "reach guard: P0's turn 5"
    );
    attack_player(&mut runner, &[yargle], P2);
    let state = runner.state();
    assert_eq!(
        state.players[2].poison_counters, 0,
        "reach guard: Solemnity stops the poison counters"
    );
    assert_eq!(runner.life(P2), 2, "reach guard: infect deals no life loss");
    assert_eq!(commander_damage_on(state, P2, yargle), 18);
    assert_eq!(
        combat_hits_on(state, P2, yargle),
        [("Yargle and Multani", P0, 18)],
        "reach guard: the infect hit is still combat damage"
    );
    next_round(&mut runner);
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (8, P0),
        "reach guard: P0's turn 8"
    );
    attack_player(&mut runner, &[yargle, bears], P2);
    let state = runner.state();
    assert_eq!(
        state.players[2].poison_counters, 0,
        "reach guard: Solemnity still stops the poison counters"
    );
    assert_eq!(
        runner.life(P2),
        0,
        "reach guard: Grizzly Bears took the last 2 life"
    );
    assert_eq!(commander_damage_on(state, P2, yargle), 36);
    assert_eq!(
        combat_hits_on(state, P2, yargle),
        [("Yargle and Multani", P0, 18)]
    );
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);
    let left = departed_player(state, P2);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::CommanderDamage])
    );
    assert_eq!(left.life, Some(0));
    assert_eq!(left.commander, commander_named("Yargle and Multani", P0));
    assert_eq!(final_blow(state, P2), None);
}

/// A face-down creature that deals the last damage names nobody, and no viewer receives
/// its name or a final_blow key. Turned face up first, it is named.
#[test]
fn a_face_down_attacker_names_nobody() {
    let mut scenario = duel();
    let hidden = in_hand(&mut scenario, P0, "Willbender");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 1);
    give_printing(&mut runner, hidden, "1");
    play_face_down(&mut runner, hidden);
    attack(&mut runner, &[hidden]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-1));
    assert_eq!(hit_amounts(state, hidden, P1), [2]);
    assert_eq!(final_blow(state, P1), None);
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = record_wire(&runner, viewer);
        assert!(!wire.contains("Willbender"), "viewer {viewer:?}: {wire}");
        assert!(!wire.contains("final_blow"), "viewer {viewer:?}: {wire}");
    }

    let mut scenario = duel();
    let willbender = in_hand(&mut scenario, P0, "Willbender");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 1);
    play_face_down(&mut runner, willbender);
    ready(&mut runner, P0, &[BLUE, BLUE]);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: willbender,
            x: Some(0),
        })
        .expect("turn it face up");
    runner.advance_until_stack_empty();
    attack(&mut runner, &[willbender]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, willbender, P1), [1]);
    assert_eq!(
        final_blow(state, P1),
        blow("Willbender", P0, BlowCause::Damage, 1, Some(P1))
    );
}

/// Bloodletter of Aclazotz doubles the life P1 loses during P0's turn; the amount is the damage
/// Lightning Bolt dealt, 3, not the 6 life.
#[test]
fn a_doubled_loss_names_the_damage_dealt() {
    let mut scenario = duel();
    on_board(&mut scenario, P0, "Bloodletter of Aclazotz");
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let mut runner = scenario.build();
    assert_eq!(
        (runner.state().active_player, runner.state().turn_number),
        (P0, 2),
        "Bloodletter applies during its controller's turn"
    );
    set_life(&mut runner, &[P1], 6);
    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0), "3 damage cost 6 life");
    assert_eq!(hit_amounts(state, bolt, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1))
    );
}

/// Act of Treason gives the thief the creature until end of turn; its kill names the thief.
#[test]
fn a_stolen_creature_names_its_thief() {
    let mut scenario = duel();
    let giant = on_board(&mut scenario, P1, "Hill Giant");
    let treason = in_hand(&mut scenario, P0, "Act of Treason");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);
    cast_at(
        &mut runner,
        P0,
        treason,
        &[RED, RED, RED],
        TargetRef::Object(giant),
    );
    assert_eq!(runner.state().objects[&giant].controller, P0);
    assert_eq!(runner.state().objects[&giant].owner, P1);
    attack(&mut runner, &[giant]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(combat_hits_on(state, P1, giant), [("Hill Giant", P0, 3)]);
    assert_eq!(
        final_blow(state, P1),
        blow("Hill Giant", P0, BlowCause::Damage, 3, Some(P1))
    );
}

/// Players who leave in one check each get the card that killed them; two non-teammates killed
/// by one Earthquake get it with their own amounts and takers.
#[test]
fn two_players_out_in_one_check_each_name_their_own_card() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let giant = on_board(&mut scenario, P0, "Hill Giant");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    set_life(&mut runner, &[P2], 3);
    next_round(&mut runner);
    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.active_player, state.phase),
        (5, P0, Phase::PreCombatMain),
        "reach guard: P0's turn 5 begins"
    );
    assert_eq!(runner.life(P1), 2, "reach guard: P1 is at 2 life");
    assert_eq!(runner.life(P2), 3, "reach guard: P2 is at 3 life");
    assert!(
        state.damage_dealt_this_turn.is_empty(),
        "reach guard: neither attacker has hit this turn"
    );
    for (creature, name) in [(bears, "Grizzly Bears"), (giant, "Hill Giant")] {
        let object = &state.objects[&creature];
        assert_eq!(object.name, name);
        assert!(!object.tapped, "{name} is untapped");
        assert!(
            !engine::game::combat::has_summoning_sickness(object),
            "{name} is not summoning sick"
        );
    }
    play_until(&mut runner, "the attack", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P2)),
        ])
        .expect("declare the attack");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    // CR 510.2 + CR 120.3a + CR 704.5a: both attackers deal damage
    // simultaneously, taking their respective defenders to zero life.
    for (player, name, source, amount) in [
        (P1, "Grizzly Bears", bears, 2),
        (P2, "Hill Giant", giant, 3),
    ] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(combat_hits_on(state, player, source), [(name, P0, amount)]);
        assert_eq!(
            final_blow(state, player),
            blow(name, P0, BlowCause::Damage, amount, Some(player))
        );
    }

    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let quake = in_hand(&mut scenario, P0, "Earthquake");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1, P2], 1);
    cast_earthquake(&mut runner, P0, quake);
    assert_over(&runner, false);
    let state = runner.state();
    for player in [P1, P2] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(hit_amounts(state, quake, player), [1]);
        assert_eq!(
            final_blow(state, player),
            blow("Earthquake", P0, BlowCause::Damage, 1, Some(player))
        );
    }
}

/// Mogg Fanatic sacrifices itself for its damage, so the loss names no card.
#[test]
fn a_source_that_left_before_its_hit_is_not_named() {
    let mut scenario = duel();
    let mogg = on_board(&mut scenario, P0, "Mogg Fanatic");
    let mut runner = scenario.build();
    give_printing(&mut runner, mogg, "1");
    let printed = runner.state().objects[&mogg].printed_ref.clone();
    assert!(printed.is_some(), "reach guard: the card's printing id");
    set_life(&mut runner, &[P1], 1);
    ready(&mut runner, P0, &[]);
    let ability = damage_ability(&runner, mogg);
    runner.activate(mogg, ability).target_player(P1).resolve();
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(state.objects[&mogg].zone, Zone::Graveyard);
    assert_eq!(hit_amounts(state, mogg, P1), [1]);
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(final_blow(state, P1), None);
}

/// CR 510.1 + CR 510.2 + CR 702.19b: the player takes lethal trample damage after assignment.
#[test]
fn lethal_damage_after_a_combat_assignment_is_unnamed() {
    let mut scenario = duel();
    let dreadmaw = on_board(&mut scenario, P0, "Colossal Dreadmaw");
    let wall = on_board(&mut scenario, P1, "Wall of Omens");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    declare_attack(&mut runner, &[dreadmaw]);
    play_until(&mut runner, "declare blockers", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        )
    });
    runner
        .declare_blockers(&[(wall, dreadmaw)])
        .expect("block Dreadmaw");
    play_until(&mut runner, "assign trample damage", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage { player: P0, attacker_id, total_damage: 6, .. }
                if attacker_id == dreadmaw
        )
    });
    assert_eq!(runner.life(P1), 2);
    runner
        .act(GameAction::AssignCombatDamage {
            mode: Default::default(),
            assignments: vec![(wall, 4)],
            trample_damage: 2,
            controller_damage: 0,
        })
        .expect("assign four to the Wall and two to P1");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    assert_eq!(hit_amounts(runner.state(), dreadmaw, P1), [2]);
    assert_eq!(departed_player(runner.state(), P1).life, Some(0));
    assert_eq!(final_blow(runner.state(), P1), None);
}

/// CR 510.1c + CR 510.4: a division for the blocked Knight holds up the
/// unblocked Knight's lethal first-strike damage too.
#[test]
fn first_strike_assignment_pause_leaves_the_unblocked_hit_unnamed() {
    for prompted in [false, true] {
        let mut scenario = duel();
        let unblocked = on_board(&mut scenario, P0, "Youthful Knight");
        let blocked = on_board(&mut scenario, P0, "White Knight");
        let giant = on_board(&mut scenario, P1, "Hill Giant");
        let second = on_board(&mut scenario, P1, "Hill Giant");
        let mut runner = scenario.build();
        set_life(&mut runner, &[P1], 2);
        declare_attack(&mut runner, &[unblocked, blocked]);
        play_until(&mut runner, "declare first-strike blockers", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player: P1, .. }
            )
        });
        let blocks = [(giant, blocked), (second, blocked)];
        runner
            .declare_blockers(if prompted { &blocks } else { &blocks[..1] })
            .expect("block only White Knight");

        if prompted {
            play_until(&mut runner, "divide first-strike damage", |runner| {
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::AssignCombatDamage { player: P0, attacker_id, total_damage: 2, .. }
                        if attacker_id == blocked
                )
            });
            let state = runner.state();
            assert!(!state.combat.as_ref().expect("in combat").first_strike_done);
            assert_eq!(runner.life(P1), 2);
            assert!(combat_hits_on(state, P1, unblocked).is_empty());
            runner
                .act(GameAction::AssignCombatDamage {
                    mode: Default::default(),
                    assignments: vec![(giant, 2)],
                    trample_damage: 0,
                    controller_damage: 0,
                })
                .expect("assign all of White Knight's damage to the first Giant");
        }

        play_out_combat(&mut runner);
        assert_over(&runner, false);
        let state = runner.state();
        let left = departed_player(state, P1);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(
            combat_hits_on(state, P1, unblocked),
            [("Youthful Knight", P0, 2)]
        );
        assert_eq!(
            final_blow(state, P1),
            if prompted {
                None
            } else {
                blow("Youthful Knight", P0, BlowCause::Damage, 2, Some(P1))
            }
        );
    }
}

/// CR 702.140c + CR 731.2a: Gemrazer merges underneath the Bears. Neither a matching printed
/// face nor a copied face makes the pile a single card for the final blow.
#[test]
fn lethal_damage_from_a_merged_permanent_is_unnamed() {
    for copy in [false, true] {
        let mut scenario = duel();
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        let alteration = copy.then(|| {
            let colossapede = on_board(&mut scenario, P1, "Colossapede");
            (
                in_hand(&mut scenario, P0, "Metamorphic Alteration"),
                colossapede,
            )
        });
        let gemrazer = in_hand(&mut scenario, P0, "Gemrazer");
        let mut runner = scenario.build();
        if let Some((alteration, colossapede)) = alteration {
            ready(&mut runner, P0, &[BLUE, ManaType::Colorless]);
            runner
                .cast(alteration)
                .target_object(bears)
                .copy_target(colossapede)
                .resolve();
        }
        ready(&mut runner, P0, &[GREEN; 3]);
        runner
            .cast(gemrazer)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Mutate)
            .target_object(bears)
            .resolve();
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: MergeSide::Bottom,
            })
            .expect("merge below the Bears");
        runner.advance_until_stack_empty();

        let (name, damage) = if copy {
            ("Colossapede", 5)
        } else {
            ("Grizzly Bears", 2)
        };
        let merged = &runner.state().objects[&bears];
        assert_eq!(merged.merged_components.len(), 2);
        assert_eq!(merged.name, name);
        assert_eq!(
            merged
                .printed_ref
                .as_ref()
                .expect("merged printing")
                .face_name
                == name,
            !copy
        );
        set_life(&mut runner, &[P1], damage);
        attack(&mut runner, &[bears]);
        assert_over(&runner, false);
        assert_eq!(
            combat_hits_on(runner.state(), P1, bears),
            [(name, P0, damage as u32)]
        );
        assert_eq!(departed_player(runner.state(), P1).life, Some(0));
        assert_eq!(final_blow(runner.state(), P1), None);
    }
}

/// CR 112.2 + CR 615.5: the borrowed spell's prevention rider deals damage after the
/// spell has left the stack. Its owner isn't the controller who cast the spell.
#[test]
fn a_borrowed_deflecting_palm_names_nobody() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let palm = scenario.add_real_card(P2, "Deflecting Palm", Zone::Library, db());
    let grasp = in_hand(&mut scenario, P0, "Praetor's Grasp");
    let bears = on_board(&mut scenario, P1, "Grizzly Bears");
    for seat in [P0, P1] {
        scenario.add_real_card(seat, "Mountain", Zone::Library, db());
    }
    let mut runner = scenario.build();
    ready(&mut runner, P0, &[BLACK; 3]);
    runner
        .cast(grasp)
        .target_player(P2)
        .search_first_legal()
        .accept_optional()
        .resolve();
    assert_eq!(runner.state().objects[&palm].zone, Zone::Exile);

    next_turn_of(&mut runner, P1);
    set_life(&mut runner, &[P1], 2);
    ready(&mut runner, P0, &[RED, WHITE]);
    runner.cast(palm).commit();
    let state = runner.state();
    assert_eq!(state.objects[&palm].owner, P2);
    assert!(state
        .stack
        .back()
        .is_some_and(|entry| entry.id == palm && entry.controller == P0));
    play_until(&mut runner, "Palm asks for a source", |runner| {
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DamageSourceChoice { player: P0, options, .. } if options.contains(&bears)
        )
    });
    runner
        .act(GameAction::ChooseDamageSource { source: bears })
        .expect("P0 shields against the Bears");
    assert_eq!(runner.state().objects[&palm].zone, Zone::Graveyard);

    declare_attack_on(&mut runner, &[bears], P0);
    play_until(&mut runner, "the Palm's rider kills P1", |runner| {
        runner.state().players[1].is_eliminated
    });
    let state = runner.state();
    assert!(hit_amounts(state, bears, P0).is_empty());
    assert_eq!(hit_amounts(state, palm, P1), [2]);
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(final_blow(state, P1), None);
}

/// Conceding at 1 life after the hit has been checked, losing by drawing from an empty library
/// the same turn, and conceding at 0 life while the hit's life gain waits for a replacement order
/// all name nobody; a hit that kills on its own is named. Conceding at 0 life with no replacement
/// pending is tested separately.
#[test]
fn conceding_or_drawing_from_an_empty_library_names_nobody() {
    let hit_that_kills = || {
        let mut scenario = duel();
        let shock = in_hand(&mut scenario, P0, "Shock");
        let mut runner = scenario.build();
        set_life(&mut runner, &[P1], 2);
        cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
        assert_over(&runner, false);
        let state = runner.state();
        assert_eq!(
            departed_player(state, P1).reasons,
            BTreeSet::from([LossReason::LifeTotal])
        );
        assert_eq!(departed_player(state, P1).life, Some(0));
        assert_eq!(hit_amounts(state, shock, P1), [2]);
        final_blow(state, P1)
    };
    let killed = blow("Shock", P0, BlowCause::Damage, 2, Some(P1));
    assert_eq!(hit_that_kills(), killed);

    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 1, "reach guard: the hit left 1 life");
    concede(&mut runner, P1);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::Conceded]));
    assert_eq!(left.life, Some(1));
    assert_eq!(hit_amounts(state, shock, P1), [2]);
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let shock = in_hand(&mut scenario, P0, "Shock");
    let recall = in_hand(&mut scenario, P0, "Ancestral Recall");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 5);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), 3, "reach guard: the hit");
    cast_at(&mut runner, P0, recall, &[BLUE], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::DrewFromEmptyLibrary])
    );
    assert_eq!(left.life, Some(3), "the hit left 3 life");
    assert_eq!(hit_amounts(state, shock, P1), [2]);
    assert_eq!(final_blow(state, P1), None);

    let (mut runner, helix, _, _) = helix_at_gain_choice();
    let noted = runner
        .state()
        .loss_notes
        .get()
        .as_ref()
        .expect("reach guard: the hit is noted at the pause");
    assert!(
        !noted.notes.is_empty(),
        "reach guard: the hit is noted at the pause"
    );
    concede(&mut runner, P1);
    assert_eq!(
        runner.state().eliminated_players,
        vec![P1],
        "P0 and P2 play on"
    );
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::Conceded]));
    assert_eq!(left.life, Some(0), "the hit left P1 at 0 life");
    assert_eq!(hit_amounts(state, helix, P1), [3]);
    assert_eq!(final_blow(state, P1), None);
}

/// P1 at 0 life, hit by Magma Jet and waiting for P0's scry, concedes before any check takes
/// them out: only the concession decides the loss, so Magma Jet is not named.
#[test]
fn conceding_during_a_scry_names_nobody() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let jet = in_hand(&mut scenario, P0, "Magma Jet");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    ready(&mut runner, P0, &[RED, RED]);
    runner.cast(jet).target_player(P1).commit();
    play_until(&mut runner, "P0's scry", |runner| {
        matches!(runner.state().waiting_for, WaitingFor::ScryChoice { .. })
    });
    let state = runner.state();
    let WaitingFor::ScryChoice { player, .. } = &state.waiting_for else {
        unreachable!("reach guard stopped at the scry");
    };
    assert_eq!(*player, P0, "P0 chooses for Magma Jet's scry");
    assert_eq!(runner.life(P1), 0, "reach guard: Magma Jet dealt 2");
    assert_eq!(
        hit_amounts(state, jet, P1),
        [2],
        "reach guard: Magma Jet's hit is recorded"
    );
    assert!(
        state.pending_replacement.is_none(),
        "reach guard: no replacement is pending"
    );
    assert!(state.pending_damage_post_loss.is_none());
    assert!(state.pending_damage_post_counter.is_none());
    assert!(
        state.active_batch_delivery().is_none(),
        "reach guard: no staged batch is choosing"
    );
    assert!(
        derive_views(state, None).game_record.is_none(),
        "reach guard: nobody has left yet"
    );
    let notes = state
        .loss_notes
        .get()
        .as_ref()
        .expect("reach guard: Magma Jet's hit is noted")
        .notes
        .clone();
    assert_eq!(notes.len(), 1, "reach guard: only the life note: {notes:?}");
    assert_eq!(notes[0].total, LossTotal::Life(P1));
    assert_eq!(notes[0].before, TotalBefore::Safe);
    assert!(
        matches!(
            &notes[0].by,
            NotedSource::Alone {
                controller,
                cause,
                amount,
                taken_by,
                ..
            } if *controller == P0
                && *cause == BlowCause::Damage
                && *amount == 2
                && *taken_by == Some(P1)
        ),
        "reach guard: Magma Jet alone is behind the 2: {:?}",
        notes[0].by
    );

    concede(&mut runner, P1);
    assert_eq!(
        runner.state().eliminated_players,
        vec![P1],
        "P0 and P2 play on"
    );
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "reach guard: the game goes on"
    );
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::Conceded]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, jet, P1), [2]);
    assert_eq!(final_blow(state, P1), None);
}

/// CR 117.2e + CR 704.4: Magma Jet's lethal hit is recorded before scrying, but
/// neither its caster nor an opponent leaves until the resolution is done.
#[test]
fn magma_jet_keeps_its_final_blow_through_scry() {
    for target in [P0, P1] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 3);
        let jet = in_hand(&mut scenario, P0, "Magma Jet");
        let mut runner = scenario.build();
        set_life(&mut runner, &[target], 2);
        ready(&mut runner, P0, &[RED, RED]);
        runner.cast(jet).target_player(target).commit();
        play_until(&mut runner, "P0's scry", |runner| {
            matches!(runner.state().waiting_for, WaitingFor::ScryChoice { .. })
        });

        let state = runner.state();
        let WaitingFor::ScryChoice { player, cards } = &state.waiting_for else {
            unreachable!("reach guard stopped at the scry");
        };
        assert_eq!(*player, P0);
        assert_eq!(runner.life(target), 0);
        assert_eq!(hit_amounts(state, jet, target), [2]);
        assert!(state.eliminated_players.is_empty());
        let cards = cards.clone();
        runner
            .act(GameAction::SelectCards { cards })
            .expect("finish Magma Jet's scry");
        let state = runner.state();
        let left = departed_player(state, target);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(
            final_blow(state, target),
            blow("Magma Jet", P0, BlowCause::Damage, 2, Some(target)),
            "target {target:?}"
        );
    }
}

/// P0 can cast Lightning Helix at P1, who is at 3 life; its gain of 3 life then has to be ordered
/// between P1's Tainted Remedy and P0's Boon Reflection.
fn helix_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let helix = in_hand(&mut scenario, P0, "Lightning Helix");
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let remedy = on_board(&mut scenario, P1, "Tainted Remedy");
    on_board(&mut scenario, P0, "Boon Reflection");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1, P2], 3);
    (runner, helix, bolt, remedy)
}

/// The Helix of `helix_board` has hit P1 for 3, and its gain waits for an order.
fn helix_at_gain_choice() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut runner, helix, bolt, remedy) = helix_board();
    play_helix_to_gain_choice(&mut runner, helix);
    (runner, helix, bolt, remedy)
}

fn play_helix_to_gain_choice(runner: &mut GameRunner, helix: ObjectId) {
    ready(runner, P0, &[RED, WHITE]);
    runner.cast(helix).target_player(P1).commit();
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        pass(runner);
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach guard: the gain waits for its order"
    );
    assert_eq!(runner.life(P1), 0, "reach guard: the hit landed");
    assert_eq!(hit_amounts(runner.state(), helix, P1), [3]);
}

/// Answers the gain-replacement choice with P1's Tainted Remedy and lets the spell finish.
fn answer_tainted_remedy(runner: &mut GameRunner, remedy: ObjectId) {
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "reach guard: a replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == remedy)
        .expect("reach guard: Tainted Remedy is a candidate");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose Tainted Remedy");
    runner.advance_until_stack_empty();
}

/// A save while the gain waits for the replacement choice keeps the hit's note; without the
/// notes in the save nobody is named, and a later kill is named again.
#[test]
fn a_saved_replacement_choice_keeps_the_notes() {
    let (runner, helix, bolt, remedy) = helix_at_gain_choice();
    let saved = save(runner.state());
    assert!(
        saved["state"].get("loss_notes").is_some(),
        "reach guard: the running notes are saved"
    );
    let mut loaded = GameRunner::from_state(restore(saved.clone()));
    answer_tainted_remedy(&mut loaded, remedy);
    assert_eq!(
        loaded.life(P0),
        17,
        "Tainted Remedy turned the gain into a loss"
    );
    let state = loaded.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, helix, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Helix", P0, BlowCause::Damage, 3, Some(P1))
    );

    let mut older = saved;
    older["state"]
        .as_object_mut()
        .expect("the state")
        .remove("loss_notes")
        .expect("the notes an older version did not write");
    let mut loaded = GameRunner::from_state(restore(older));
    answer_tainted_remedy(&mut loaded, remedy);
    assert_eq!(loaded.life(P0), 17);
    let state = loaded.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, helix, P1), [3]);
    assert_eq!(final_blow(state, P1), None);

    cast_at(&mut loaded, P0, bolt, &[RED], TargetRef::Player(P2));
    assert_over(&loaded, false);
    let state = loaded.state();
    let left = departed_player(state, P2);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, bolt, P2), [3]);
    assert_eq!(
        final_blow(state, P2),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P2)),
        "the next check clears the missing notes"
    );
}

/// The running notes are withheld from every filtered state and from every viewer's bytes while
/// the real state holds the hit.
#[test]
fn the_running_notes_are_never_sent() {
    let (runner, ..) = helix_at_gain_choice();
    let state = runner.state();
    let notes = &state
        .loss_notes
        .get()
        .as_ref()
        .expect("reach guard: the hit is noted")
        .notes;
    assert!(!notes.is_empty());
    for viewer in [None, Some(P0), Some(P1), Some(P2)] {
        let filtered = match viewer {
            Some(viewer) => filter_state_for_viewer(state, viewer),
            None => filter_state_for_unseated_viewer(state),
        };
        assert!(filtered.loss_notes.get().is_none(), "viewer {viewer:?}");
        let wire = serde_json::to_string(&ClientGameStateRef::wrap(state, viewer)).expect("wire");
        assert!(!wire.contains("loss_notes"), "viewer {viewer:?}");
    }
}

/// Answers the open replacement-order choice of `player` by applying `source` first.
fn choose_replacement_first(runner: &mut GameRunner, player: PlayerId, source: ObjectId) {
    let WaitingFor::ReplacementChoice {
        player: chooser,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "reach guard: a replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        *chooser, player,
        "reach guard: {player:?} orders the damage"
    );
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == source)
        .expect("reach guard: the source is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the replacement order");
}

/// Metamorphic Alteration makes Grizzly Bears a copy of Colossapede. Boggart Ram-Gang's
/// blocker asks for a counter order before the hit is recorded. Whether the Aura stays
/// or leaves with its owner (CR 800.4a), the resumed hit names no card.
#[test]
fn a_copy_whose_hit_resumes_after_a_counter_order_is_not_named() {
    for (aura_owner_leaves, with_opening_hit) in [(false, false), (true, false), (false, true)] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 3);
        let opening = with_opening_hit.then(|| on_board(&mut scenario, P0, "Grizzly Bears"));
        let ram_gang = on_board(&mut scenario, P0, "Boggart Ram-Gang");
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        on_board(&mut scenario, P0, "Vorinclex, Monstrous Raider");
        // A blocker with power would deal damage to Ram-Gang first and dirty
        // layers before the opening Bears' life note.
        let blocker = on_board(&mut scenario, P1, "Ornithopter");
        let constrictor = on_board(&mut scenario, P1, "Winding Constrictor");
        let colossapede = on_board(&mut scenario, P2, "Colossapede");
        let alteration = in_hand(&mut scenario, P2, "Metamorphic Alteration");
        let mut runner = scenario.build();
        for player in [P1, P2] {
            next_turn_of(&mut runner, player);
        }
        ready(&mut runner, P2, &[BLUE, ManaType::Colorless]);
        runner
            .cast(alteration)
            .target_object(bears)
            .copy_target(colossapede)
            .resolve();
        assert_eq!(
            runner.state().objects[&bears].name,
            "Colossapede",
            "reach guard: the Bears are a copy"
        );
        next_turn_of(&mut runner, P0);
        set_life(&mut runner, &[P1], if with_opening_hit { 7 } else { 5 });
        let attackers: Vec<_> = opening.into_iter().chain([ram_gang, bears]).collect();

        declare_attack_on(&mut runner, &attackers, P1);
        play_until(&mut runner, "the blockers", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            )
        });
        runner
            .declare_blockers(&[(blocker, ram_gang)])
            .expect("block Boggart Ram-Gang");
        play_until(&mut runner, "the counter order", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            )
        });
        assert_eq!(
            runner.life(P1),
            5,
            "reach guard: the copy's hit comes after the choice"
        );
        if let Some(opening) = opening {
            let state = runner.state();
            assert_eq!(hit_amounts(state, opening, P1), [2]);
            let notes = &state
                .loss_notes
                .get()
                .as_ref()
                .expect("live loss notes")
                .notes;
            assert!(matches!(
                notes.as_slice(),
                [note] if note.total == LossTotal::Life(P1)
                    && matches!(&note.by, NotedSource::Alone { card, amount: 2, .. }
                        if card.name == "Grizzly Bears")
            ));
        }
        if aura_owner_leaves {
            concede(&mut runner, P2);
            assert_eq!(
                runner.state().objects[&bears].name,
                "Grizzly Bears",
                "reach guard: the Aura left with its owner"
            );
        }
        choose_replacement_first(&mut runner, P1, constrictor);
        play_until(&mut runner, "P1 is out", |runner| {
            runner.state().players[1].is_eliminated
        });

        let state = runner.state();
        let left = departed_player(state, P1);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(hit_amounts(state, bears, P1), [5]);
        assert_eq!(
            final_blow(state, P1),
            None,
            "the resumed hit counts even when an earlier hit was named"
        );
    }
}

/// The same with nobody leaving: P1 owns the Aura and sacrifices it in the middle of the combat
/// damage. P1's blocker is Dralnu, Lich Lord ("If damage would be dealt to Dralnu, sacrifice that
/// many permanents instead."), and P1 chooses the permanents before any damage is dealt. The
/// counters from Boggart Ram-Gang ask P1 once more before the copy's hit is noted.
#[test]
fn a_copy_whose_aura_is_sacrificed_before_its_hit_is_not_named() {
    for aura_is_sacrificed in [false, true] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 3);
        let hill_giant = on_board(&mut scenario, P0, "Hill Giant");
        let ram_gang = on_board(&mut scenario, P0, "Boggart Ram-Gang");
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        on_board(&mut scenario, P0, "Vorinclex, Monstrous Raider");
        let dralnu = on_board(&mut scenario, P1, "Dralnu, Lich Lord");
        let constrictor = on_board(&mut scenario, P1, "Winding Constrictor");
        let blocker = on_board(&mut scenario, P1, "Hill Giant");
        let mut given_up = [(); 3].map(|()| on_board(&mut scenario, P1, "Hill Giant"));
        let colossapede = on_board(&mut scenario, P2, "Colossapede");
        let alteration = in_hand(&mut scenario, P1, "Metamorphic Alteration");
        let mut runner = scenario.build();
        next_turn_of(&mut runner, P1);
        ready(&mut runner, P1, &[BLUE, ManaType::Colorless]);
        runner
            .cast(alteration)
            .target_object(bears)
            .copy_target(colossapede)
            .resolve();
        for player in [P2, P0] {
            next_turn_of(&mut runner, player);
        }
        set_life(&mut runner, &[P1], 5);

        declare_attack_on(&mut runner, &[hill_giant, ram_gang, bears], P1);
        play_until(&mut runner, "the blockers", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            )
        });
        runner
            .declare_blockers(&[(dralnu, hill_giant), (blocker, ram_gang)])
            .expect("block the other two attackers");
        play_until(&mut runner, "P1's sacrifice", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            )
        });
        if aura_is_sacrificed {
            given_up[0] = alteration;
        }
        runner
            .act(GameAction::SelectCards {
                cards: given_up.to_vec(),
            })
            .expect("sacrifice three permanents");
        assert_eq!(
            runner.state().objects[&bears].name,
            if aura_is_sacrificed {
                "Grizzly Bears"
            } else {
                "Colossapede"
            },
            "reach guard: the copy ends with its Aura"
        );
        assert_eq!(runner.life(P1), 5, "reach guard: its hit is still to come");
        choose_replacement_first(&mut runner, P1, constrictor);
        play_until(&mut runner, "P1 is out", |runner| {
            runner.state().players[1].is_eliminated
        });

        let state = runner.state();
        let left = departed_player(state, P1);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(hit_amounts(state, bears, P1), [5]);
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, P1), None);
    }
}

/// Lightning-Rig Crew: "{T}: This creature deals 1 damage to each opponent." Metamorphic
/// Alteration makes P0's Grizzly Bears a copy of it, and P1 orders Furnace of Rath ("deals double
/// that damage") and Torbran ("deals that much damage plus 2") for their hit. P3, who owns the
/// Aura, concedes at P2's ordering choice (CR 800.4a). Furnace alone applies to the green Bears.
/// P2's hit comes from Grizzly Bears, different from the name recorded when damage began, so
/// nobody is named.
#[test]
fn a_copys_ability_names_nobody_once_the_copy_ends_between_its_hits() {
    for aura_owner_leaves in [false, true] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 4);
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        let furnace = on_board(&mut scenario, P0, "Furnace of Rath");
        on_board(&mut scenario, P0, "Torbran, Thane of Red Fell");
        let crew = on_board(&mut scenario, P3, "Lightning-Rig Crew");
        let alteration = in_hand(&mut scenario, P3, "Metamorphic Alteration");
        let mut runner = scenario.build();
        for player in [P1, P2, P3] {
            next_turn_of(&mut runner, player);
        }
        ready(&mut runner, P3, &[BLUE, ManaType::Colorless]);
        runner
            .cast(alteration)
            .target_object(bears)
            .copy_target(crew)
            .resolve();
        next_turn_of(&mut runner, P0);
        set_life(&mut runner, &[P2], 2);

        ping(&mut runner, bears);
        play_until(&mut runner, "P1's damage order", |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P1, .. }
            )
        });
        choose_replacement_first(&mut runner, P1, furnace);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P2, .. }
            ),
            "reach guard: P2 still has to order the damage"
        );
        assert_eq!(hit_amounts(runner.state(), bears, P1), [4]);
        assert_eq!(runner.life(P2), 2, "reach guard: P2's hit is still to come");
        assert!(hit_amounts(runner.state(), bears, P2).is_empty());
        if aura_owner_leaves {
            concede(&mut runner, P3);
            assert_eq!(
                runner.state().objects[&bears].name,
                "Grizzly Bears",
                "reach guard: the Aura left with its owner"
            );
        } else {
            choose_replacement_first(&mut runner, P2, furnace);
            if matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ) {
                choose_replacement_first(&mut runner, P3, furnace);
            }
        }
        play_until(&mut runner, "P2 is out", |runner| {
            runner.state().players[2].is_eliminated
        });

        let state = runner.state();
        let left = departed_player(state, P2);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        let (last_name, dealt) = if aura_owner_leaves {
            ("Grizzly Bears", 2)
        } else {
            ("Lightning-Rig Crew", 4)
        };
        let hits: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .filter(|hit| hit.source_id == bears)
            .filter_map(|hit| match hit.target {
                TargetRef::Player(player @ (P1 | P2)) => {
                    Some((player, hit.source_name.as_str(), hit.amount))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            hits,
            [(P1, "Lightning-Rig Crew", 4), (P2, last_name, dealt)],
            "reach guard: the two hits record the source's name when dealt"
        );
        assert_eq!(left.life, Some(2 - dealt as i32));
        assert_eq!(final_blow(state, P2), None);
    }
}

/// Lightning-Rig Crew: "{T}: This creature deals 1 damage to each opponent." In a three-player
/// free-for-all, Earthquake for 19 leaves every player at 1 life before the Crew is deployed.
/// Activating the Crew deals 1 damage to both opponents at once, so both lose in one check and
/// each departure names the Crew for its own hit (CR 608.2f: actions on multiple players are
/// processed simultaneously; CR 120.4b + CR 120.4c: damage is dealt before its results are
/// processed; CR 704.5a: a player with 0 or less life loses the game).
#[test]
fn lightning_rig_crew_names_both_opponents_it_kills_at_once() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let earthquake = in_hand(&mut scenario, P0, "Earthquake");
    let crew = in_hand(&mut scenario, P0, "Lightning-Rig Crew");
    let mut runner = scenario.build();
    assert_eq!(
        (runner.life(P0), runner.life(P1), runner.life(P2)),
        (20, 20, 20),
        "reach guard: three-player free-for-all starts at 20 life"
    );
    let mut mana = [ManaType::Colorless; 20];
    mana[0] = RED;
    ready(&mut runner, P0, &mana);
    runner.cast(earthquake).x(19).resolve();
    assert_eq!(
        (runner.life(P0), runner.life(P1), runner.life(P2)),
        (1, 1, 1),
        "reach guard: Earthquake left every player at 1 life"
    );
    assert!(
        runner
            .state()
            .players
            .iter()
            .all(|seat| !seat.is_eliminated),
        "reach guard: nobody has left the game after Earthquake"
    );

    ready(
        &mut runner,
        P0,
        &[RED, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(crew).resolve();
    assert_eq!(
        runner.state().objects[&crew].zone,
        Zone::Battlefield,
        "reach guard: the Crew is deployed after the Earthquake"
    );
    assert_eq!(runner.state().objects[&crew].name, "Lightning-Rig Crew");

    next_round(&mut runner);
    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.active_player, state.phase),
        (5, P0, Phase::PreCombatMain),
        "reach guard: P0's turn 5 begins"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1), runner.life(P2)),
        (1, 1, 1),
        "reach guard: every player is still at 1 life"
    );
    let deployed = &state.objects[&crew];
    assert_eq!(deployed.name, "Lightning-Rig Crew");
    assert!(!deployed.tapped, "reach guard: the Crew is untapped");
    assert!(
        !engine::game::combat::has_summoning_sickness(deployed),
        "reach guard: the Crew is not summoning sick"
    );

    ping(&mut runner, crew);
    assert!(
        runner.state().objects[&crew].tapped,
        "reach guard: the Crew tapped for its ability"
    );
    play_until(&mut runner, "both opponents leave", |runner| {
        matches!(runner.state().waiting_for, WaitingFor::GameOver { .. })
    });
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(runner.life(P0), 1, "the Crew does not hit its controller");
    for player in [P1, P2] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(hit_amounts(state, crew, player), [1]);
        assert_eq!(
            final_blow(state, player),
            blow("Lightning-Rig Crew", P0, BlowCause::Damage, 1, Some(player)),
            "{player:?} must name the Crew that dealt its lethal damage"
        );
    }
}

/// CR 113.7a + CR 608.2h: the Crew's ability resolves independently of its source.
/// Slip Out the Back phases the Crew out without changing zones or control (CR 702.26d).
#[test]
fn a_phased_out_lightning_rig_crew_names_its_lethal_hit() {
    let mut scenario = duel();
    let crew = on_board(&mut scenario, P0, "Lightning-Rig Crew");
    let slip = in_hand(&mut scenario, P1, "Slip Out the Back");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 1);

    ping(&mut runner, crew);
    assert!(runner.state().objects[&crew].tapped);
    ready(&mut runner, P1, &[BLUE]);
    runner.cast(slip).target_object(crew).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&slip].zone, Zone::Graveyard);
    assert!(runner.state().objects[&crew].is_phased_out());
    assert_eq!(runner.state().stack.len(), 1, "the Crew's ability waits");
    assert_eq!(runner.life(P1), 1);

    runner.resolve_top();
    assert_over(&runner, false);
    let state = runner.state();
    assert!(state.objects[&crew].is_phased_out());
    assert_eq!(hit_amounts(state, crew, P1), [1]);
    assert_eq!(departed_player(state, P1).life, Some(0));
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning-Rig Crew", P0, BlowCause::Damage, 1, Some(P1))
    );
}

/// CR 120.3f + CR 614.1a: Lich replaces the Crew's lifelink gain with draws.
/// The first hit keeps its name, but the record doesn't reuse it across the draw.
#[test]
fn an_inline_lich_draw_leaves_the_crews_second_hit_unnamed() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let crew = on_board(&mut scenario, P0, "Lightning-Rig Crew");
    on_board(&mut scenario, P0, "Lich");
    let courage = in_hand(&mut scenario, P0, "Unflinching Courage");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 0);
    set_life(&mut runner, &[P1, P2], 1);
    cast_at(
        &mut runner,
        P0,
        courage,
        &[GREEN, WHITE, ManaType::Colorless],
        TargetRef::Object(crew),
    );
    assert_eq!(
        runner.state().objects[&courage].attached_to,
        Some(AttachTarget::Object(crew))
    );
    assert!(runner.state().objects[&crew].has_keyword(&Keyword::Lifelink));

    ping(&mut runner, crew);
    let hand_before = runner.state().players[0].hand.len();
    // Only pass priority: no replacement choice or other prompt is answered.
    runner.resolve_top();
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(state.players[0].hand.len(), hand_before + 2);
    assert_eq!(runner.life(P0), 0);
    // CR 120.3a + CR 704.5a: each opponent loses their last point of life.
    for player in [P1, P2] {
        assert_eq!(hit_amounts(state, crew, player), [1]);
        let left = departed_player(state, player);
        assert_eq!(left.life, Some(0));
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    }
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning-Rig Crew", P0, BlowCause::Damage, 1, Some(P1))
    );
    assert_eq!(final_blow(state, P2), None);
}

/// Orcish Artillery's two damage clauses resolve on either side of the Lich's exile choice.
/// The copy has the Artillery's name for the first clause. If its Aura leaves at the choice,
/// the second clause can kill the controller after the creature has reverted to Grizzly Bears.
#[test]
fn a_copys_ability_names_nobody_once_the_copy_ends_between_damage_clauses() {
    for aura_owner_leaves in [false, true] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 3);
        let bears = on_board(&mut scenario, P0, "Grizzly Bears");
        let artillery = on_board(&mut scenario, P2, "Orcish Artillery");
        on_board(&mut scenario, P1, "Nefarious Lich");
        let graveyard = ["Hill Giant", "Grizzly Bears", "Colossapede"]
            .map(|name| scenario.add_real_card(P1, name, Zone::Graveyard, db()));
        let alteration = in_hand(&mut scenario, P2, "Metamorphic Alteration");
        let mut runner = scenario.build();
        next_turn_of(&mut runner, P1);
        next_turn_of(&mut runner, P2);
        ready(&mut runner, P2, &[BLUE, ManaType::Colorless]);
        runner
            .cast(alteration)
            .target_object(bears)
            .copy_target(artillery)
            .resolve();
        next_turn_of(&mut runner, P0);
        set_life(&mut runner, &[P0], 3);
        assert_eq!(runner.state().objects[&bears].name, "Orcish Artillery");

        ping(&mut runner, bears);
        let lich_choice = |runner: &GameRunner| {
            matches!(
                &runner.state().waiting_for,
                WaitingFor::EffectZoneChoice {
                    player: P1,
                    count: 2,
                    min_count: 2,
                    cards,
                    ..
                } if cards.len() == 3 && graveyard.iter().all(|card| cards.contains(card))
            )
        };
        play_until(
            &mut runner,
            "P1 chooses two cards for Nefarious Lich",
            lich_choice,
        );
        assert_eq!(runner.life(P0), 3, "reach guard: the self-hit still waits");
        assert!(hit_amounts(runner.state(), bears, P1).is_empty());
        if aura_owner_leaves {
            concede(&mut runner, P2);
            assert_eq!(runner.state().objects[&bears].name, "Grizzly Bears");
            assert!(
                lich_choice(&runner),
                "reach guard: P1 still owns the exile choice"
            );
            assert_eq!(runner.life(P0), 3, "reach guard: the self-hit still waits");
        }
        runner
            .act(GameAction::SelectCards {
                cards: graveyard[..2].to_vec(),
            })
            .expect("exile two cards instead of taking damage");
        play_until(&mut runner, "the Artillery's controller is out", |runner| {
            runner.state().players[0].is_eliminated
        });

        let state = runner.state();
        assert_eq!(state.objects[&graveyard[0]].zone, Zone::Exile);
        assert_eq!(state.objects[&graveyard[1]].zone, Zone::Exile);
        assert_eq!(state.objects[&graveyard[2]].zone, Zone::Graveyard);
        assert!(hit_amounts(state, bears, P1).is_empty());
        assert_eq!(hit_amounts(state, bears, P0), [3]);
        let left = departed_player(state, P0);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, P0), None);
    }
}

/// P0's Orcish Artillery is enchanted by Unflinching Courage, which gives it +2/+2,
/// trample and lifelink. Activating "{T}: This creature deals 2 damage to any target and
/// 3 damage to you." at P1, who is at 2 life, deals P1 lethal damage and P0 3 damage.
/// The one source's damage causes a single lifelink gain of 5, and P1's final blow names
/// Orcish Artillery for 2.
#[test]
fn a_lifelinking_orcish_artillery_names_its_lethal_hit_and_gains_five_once() {
    let mut scenario = duel();
    let artillery = on_board(&mut scenario, P0, "Orcish Artillery");
    let courage = in_hand(&mut scenario, P0, "Unflinching Courage");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    assert_eq!(runner.life(P0), 20, "reach guard: P0 starts with 20 life");
    cast_at(
        &mut runner,
        P0,
        courage,
        &[GREEN, WHITE, ManaType::Colorless],
        TargetRef::Object(artillery),
    );
    assert_eq!(
        runner.state().objects[&courage].attached_to,
        Some(AttachTarget::Object(artillery)),
        "reach guard: Unflinching Courage enchants Orcish Artillery"
    );
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&artillery].has_keyword(&Keyword::Lifelink),
        "reach guard: Unflinching Courage gives Orcish Artillery lifelink"
    );

    let shot = damage_ability(&runner, artillery);
    let outcome = runner.activate(artillery, shot).target_player(P1).resolve();
    let gains: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } if *player_id == P0 && *amount > 0 => Some((*amount, damage_source.0)),
            _ => None,
        })
        .collect();
    // CR 120.3f + CR 702.15b: one lifelink source gains its controller
    // life for both portions in addition to their other results.
    assert_eq!(
        gains,
        [(5, Some(artillery))],
        "the source's 2 + 3 damage causes one lifelink gain of 5"
    );
    let losses: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } if *player_id == P0 && *amount < 0 => Some((*amount, damage_source.0)),
            _ => None,
        })
        .collect();
    assert_eq!(
        losses,
        [(-3, Some(artillery))],
        "Orcish Artillery deals 3 damage to P0"
    );
    assert_over(&runner, false);
    let state = runner.state();
    // CR 120.3a + CR 704.5a: both players lose life; only P1 reaches zero.
    assert_eq!(runner.life(P0), 22, "20 - 3 + 5");
    assert_eq!(runner.life(P1), 0, "the 2 damage dealt by Orcish Artillery");
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, artillery, P1), [2]);
    assert_eq!(
        final_blow(state, P1),
        blow("Orcish Artillery", P0, BlowCause::Damage, 2, Some(P1))
    );
}

/// CR 117.2e + CR 704.4: Fiery Confluence hits both opponents twice. P1 still
/// chooses the second damage order while at -2 life. Neither loss names a card.
#[test]
fn a_repeated_mode_hits_both_opponents_twice_before_either_leaves() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let furnace = on_board(&mut scenario, P0, "Furnace of Rath");
    on_board(&mut scenario, P0, "Torbran, Thane of Red Fell");
    let confluence = in_hand(&mut scenario, P0, "Fiery Confluence");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 4);
    set_life(&mut runner, &[P2], 8);
    ready(&mut runner, P0, &[RED; 4]);
    runner.cast(confluence).modes(&[0, 1, 1]).commit();

    play_until(&mut runner, "P1's first damage order", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
    });
    choose_replacement_first(&mut runner, P1, furnace);
    assert_eq!(
        runner.life(P1),
        -2,
        "reach guard: the first hit kills P1 on paper"
    );

    play_until(&mut runner, "P2's first damage order", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
    });
    choose_replacement_first(&mut runner, P2, furnace);
    assert_eq!(runner.life(P2), 2, "reach guard: P2 survives the first hit");

    let state = runner.state();
    assert!(state.eliminated_players.is_empty());
    assert_eq!(hit_amounts(state, confluence, P1), [6]);
    assert_eq!(hit_amounts(state, confluence, P2), [6]);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    let mut older = save(state);
    older["state"]
        .as_object_mut()
        .expect("the state")
        .remove("loss_notes")
        .expect("the notes an older version did not write");
    let mut loaded = GameRunner::from_state(restore(older));
    for runner in [&mut runner, &mut loaded] {
        choose_replacement_first(runner, P1, furnace);
        assert_eq!(runner.life(P1), -8);
        assert!(runner.state().eliminated_players.is_empty());
        choose_replacement_first(runner, P2, furnace);

        assert_over(runner, false);
        let state = runner.state();
        for (player, life) in [(P1, -8), (P2, -4)] {
            let left = departed_player(state, player);
            assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
            assert_eq!(left.life, Some(life));
            assert_eq!(hit_amounts(state, confluence, player), [6, 6]);
            assert_eq!(final_blow(state, player), None);
        }
    }
}

/// A life loss that waits for its own replacement order attributes no final blow after the answer.
#[test]
fn a_waiting_life_loss_names_nobody_after_restore() {
    let mut scenario = duel();
    let bolt = in_hand(&mut scenario, P0, "Lightning Bolt");
    let bloodletter = on_board(&mut scenario, P0, "Bloodletter of Aclazotz");
    // No printed replacement adds one to a life loss. The nearest, Bloodletter of
    // Aclazotz, doubles it; a second doubler would make the orders indistinguishable.
    scenario
        .add_creature(P1, "One More Life Lost", 0, 1)
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::Plus { value: 1 }),
        )
        .id();
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);
    ready(&mut runner, P0, &[RED]);
    runner.cast(bolt).target_player(P1).commit();
    play_until(&mut runner, "the order of the two replacements", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
    });
    assert_eq!(runner.life(P1), 3, "reach guard: the loss itself waits");

    let state = runner.state();
    assert!(matches!(
        state
            .pending_replacement
            .as_ref()
            .map(|pending| &pending.proposed),
        Some(ProposedEvent::LifeLoss { player_id: P1, .. })
    ));

    let mut loaded = GameRunner::from_state(restore(save(state)));
    choose_replacement_first(&mut loaded, P1, bloodletter);
    loaded.advance_until_stack_empty();
    assert_over(&loaded, false);
    assert_eq!(
        departed_player(loaded.state(), P1).life,
        Some(-4),
        "Bloodletter first: 3 - (3 × 2 + 1)"
    );
    assert_eq!(hit_amounts(loaded.state(), bolt, P1), [3]);
    assert_eq!(final_blow(loaded.state(), P1), None);
}

/// P0 casts Chandra's Fury at P1, who controls a Hill Giant and a Winding Constrictor. When
/// `torment` is set, Everlasting Torment makes the Fury's 1 damage to each of them wither, and
/// Doubling Season with Winding Constrictor turns the `-1/-1` counters into a CR 616.1 order for
/// P1.
fn fury_counter_order(
    life: i32,
    torment: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = duel();
    let fury = in_hand(&mut scenario, P0, "Chandra's Fury");
    if torment {
        on_board(&mut scenario, P0, "Everlasting Torment");
    }
    let giant = on_board(&mut scenario, P1, "Hill Giant");
    let doubling = on_board(&mut scenario, P1, "Doubling Season");
    let constrictor = on_board(&mut scenario, P1, "Winding Constrictor");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], life);
    ready(&mut runner, P0, &[RED; 5]);
    runner.cast(fury).target_player(P1).commit();
    (runner, fury, giant, doubling, constrictor)
}

/// CR 117.2e + CR 704.4: at 0 life from Chandra's Fury, P1 still orders the
/// `-1/-1` counter replacements. The already recorded hit remains named.
#[test]
fn a_counter_order_after_the_lethal_hit_does_not_hide_the_card() {
    let (mut runner, fury, giant, doubling, constrictor) = fury_counter_order(4, true);
    play_until(&mut runner, "the counter order", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
    });
    let state = runner.state();
    assert_eq!(runner.life(P1), 0, "reach guard: the 4 damage was lethal");
    assert!(!state.players[1].is_eliminated);
    assert_eq!(hit_amounts(state, fury, P1), [4]);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &state.waiting_for
    else {
        unreachable!("reach guard stopped at the choice");
    };
    assert_eq!(*player, P1, "P1 orders the counters on their creature");
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.source_id == doubling),
        "reach guard: Doubling Season is offered"
    );
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.source_id == constrictor),
        "reach guard: Winding Constrictor is offered"
    );
    let stash = state
        .pending_damage_post_counter
        .as_ref()
        .expect("reach guard: the counters wait behind the damage");
    assert!(
        matches!(&stash.target, TargetRef::Object(id) if *id == giant || *id == constrictor),
        "reach guard: a P1 creature's counters wait: {:?}",
        stash.target
    );

    choose_replacement_first(&mut runner, P1, doubling);
    assert!(!runner.state().players[1].is_eliminated);
    choose_replacement_first(&mut runner, P1, doubling);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, fury, P1), [4]);
    assert_eq!(
        final_blow(state, P1),
        blow("Chandra's Fury", P0, BlowCause::Damage, 4, Some(P1))
    );

    let (mut runner, fury, ..) = fury_counter_order(4, false);
    play_until(&mut runner, "the game over", |runner| {
        matches!(runner.state().waiting_for, WaitingFor::GameOver { .. })
    });
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, fury, P1), [4]);
    assert_eq!(
        final_blow(state, P1),
        blow("Chandra's Fury", P0, BlowCause::Damage, 4, Some(P1))
    );
}

/// Electrolyze takes its caster's last life and makes them draw from an empty library in one
/// resolution: two reasons, so nobody is named. With a card in the library the damage alone is.
#[test]
fn a_draw_in_the_same_resolution_as_the_last_damage_names_nobody() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let electrolyze = in_hand(&mut scenario, P0, "Electrolyze");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 1);
    assert!(
        runner.state().players[0].library.is_empty(),
        "reach guard: P0's library is empty"
    );
    ready(&mut runner, P0, &[BLUE, RED, RED]);
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P0);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::DrewFromEmptyLibrary])
    );
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, electrolyze, P0), [1]);
    assert_eq!(final_blow(state, P0), None);

    let mut scenario = duel();
    let electrolyze = in_hand(&mut scenario, P0, "Electrolyze");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 1);
    assert!(
        !runner.state().players[0].library.is_empty(),
        "reach guard: P0 has a card to draw"
    );
    ready(&mut runner, P0, &[BLUE, RED, RED]);
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, electrolyze, P0), [1]);
    assert_eq!(
        final_blow(state, P0),
        blow("Electrolyze", P0, BlowCause::Damage, 1, Some(P0))
    );
}

/// A duel where P0 holds `count` copies of Prologue to Phyresis and enough cards in the library
/// for their draws.
fn poison_prologues(count: usize) -> (GameScenario, Vec<ObjectId>) {
    let mut scenario = duel();
    for _ in 0..count {
        scenario.add_real_card(P0, "Mountain", Zone::Library, db());
    }
    let prologues = (0..count)
        .map(|_| in_hand(&mut scenario, P0, "Prologue to Phyresis"))
        .collect();
    (scenario, prologues)
}

/// P0 casts each Prologue to Phyresis; P1 gets one poison counter per cast.
fn cast_prologues(runner: &mut GameRunner, prologues: &[ObjectId]) {
    for &prologue in prologues {
        ready(runner, P0, &[BLUE, BLUE]);
        runner.cast(prologue).resolve();
    }
}

/// Bloodroot Apothecary's last 3 damage names it while the poison stays under ten; the same hit
/// that also brings poison to ten, and Glistener Elf's infect that brings poison to ten with
/// life left, name nobody.
#[test]
fn a_toxic_hit_names_itself_unless_poison_reaches_ten() {
    let (mut scenario, prologues) = poison_prologues(1);
    let apothecary = on_board(&mut scenario, P0, "Bloodroot Apothecary");
    let mut runner = scenario.build();
    cast_prologues(&mut runner, &prologues);
    set_life(&mut runner, &[P1], 3);
    assert_eq!(
        runner.state().players[1].poison_counters,
        1,
        "reach guard: the Prologue gave a poison counter"
    );
    attack(&mut runner, &[apothecary]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(state.players[1].poison_counters, 3, "3 damage and toxic 2");
    assert_eq!(hit_amounts(state, apothecary, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Bloodroot Apothecary", P0, BlowCause::Damage, 3, Some(P1)),
        "the damage dealt, not the 2 poison counters"
    );

    let (mut scenario, prologues) = poison_prologues(8);
    let apothecary = on_board(&mut scenario, P0, "Bloodroot Apothecary");
    let mut runner = scenario.build();
    cast_prologues(&mut runner, &prologues);
    set_life(&mut runner, &[P1], 3);
    assert_eq!(
        runner.state().players[1].poison_counters,
        8,
        "reach guard: eight poison counters"
    );
    attack(&mut runner, &[apothecary]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(
        left.reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::Poison])
    );
    assert_eq!(left.life, Some(0));
    assert_eq!(state.players[1].poison_counters, 10);
    assert_eq!(hit_amounts(state, apothecary, P1), [3]);
    assert_eq!(final_blow(state, P1), None);

    let (mut scenario, prologues) = poison_prologues(9);
    let elf = on_board(&mut scenario, P0, "Glistener Elf");
    let mut runner = scenario.build();
    cast_prologues(&mut runner, &prologues);
    assert_eq!(runner.life(P1), 20, "reach guard: plenty of life");
    assert_eq!(
        runner.state().players[1].poison_counters,
        9,
        "reach guard: nine poison counters"
    );
    attack(&mut runner, &[elf]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::Poison]));
    assert_eq!(left.life, Some(20), "infect deals no life damage");
    assert_eq!(state.players[1].poison_counters, 10);
    assert_eq!(hit_amounts(state, elf, P1), [1]);
    assert_eq!(final_blow(state, P1), None);
}

/// An unblocked hit gives P1 a CR 616.1 order for its poison counters.
fn play_to_poison_counter_order(
    runner: &mut GameRunner,
    attacker: ObjectId,
    doubler: ObjectId,
    halver: ObjectId,
) {
    declare_attack(runner, &[attacker]);
    play_until(runner, "the poison counter order", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
    });
    let state = runner.state();
    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!("P1 must order the poison counters");
    };
    assert_eq!(candidates.len(), 2);
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.source_id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([doubler, halver])
    );
    assert!(matches!(
        state
            .pending_replacement
            .as_ref()
            .map(|pending| &pending.proposed),
        Some(ProposedEvent::AddCounter {
            placement: CounterPlacement::Player {
                actor: P0,
                player_id: P1,
                counter_kind: PlayerCounterKind::Poison,
                ..
            },
            ..
        })
    ));
    assert_eq!(state.players[1].poison_counters, 0);
    assert!(!state.players[1].is_eliminated);
}

/// CR 120.3a + CR 120.3g: lethal life loss and the recorded hit are already
/// present while P1 orders the toxic counters.
#[test]
fn toxic_counter_order_keeps_the_recorded_final_blow() {
    let mut scenario = duel();
    let name = "Bloodroot Apothecary";
    let apothecary = on_board(&mut scenario, P0, name);
    let doubler = on_board(&mut scenario, P0, "Vorinclex, Monstrous Raider");
    let halver = on_board(&mut scenario, P1, "Vorinclex, Monstrous Raider");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 3);

    play_to_poison_counter_order(&mut runner, apothecary, doubler, halver);
    assert_eq!(runner.life(P1), 0);
    assert_eq!(
        combat_hits_on(runner.state(), P1, apothecary),
        [(name, P0, 3)]
    );

    choose_replacement_first(&mut runner, P1, doubler);
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    assert_eq!(state.players[1].poison_counters, 2);
    assert_eq!(combat_hits_on(state, P1, apothecary), [(name, P0, 3)]);
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(
        final_blow(state, P1),
        blow(name, P0, BlowCause::Damage, 3, Some(P1))
    );
}

/// CR 120.3b + CR 903.10a: infect's poison result can wait, but the recorded
/// hit already counts as commander damage and names the commander in its note.
#[test]
fn commander_counter_order_keeps_recorded_name() {
    let mut scenario = commander_game(["Swamp", "Forest", "Plains"]);
    let name = "Yargle and Multani";
    let yargle = commander_in_command_zone(&mut scenario, P0, name);
    commander_in_command_zone(&mut scenario, P1, "Ghalta, Primal Hunger");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    let formation = in_hand(&mut scenario, P0, "Assault Formation");
    let phyresis = in_hand(&mut scenario, P0, "Phyresis");
    let growth = in_hand(&mut scenario, P0, "Giant Growth");
    let murder = in_hand(&mut scenario, P0, "Murder");
    let doubler = in_hand(&mut scenario, P0, "Vorinclex, Monstrous Raider");
    let halver = on_board(&mut scenario, P1, "Vorinclex, Monstrous Raider");
    let mut runner = scenario.build();
    cast_commander(
        &mut runner,
        yargle,
        &[BLACK, BLACK, GREEN, GREEN, GREEN, GREEN],
    );
    next_round(&mut runner);
    attack(&mut runner, &[yargle]);
    assert_eq!(commander_damage_on(runner.state(), P1, yargle), 18);
    let first_incarnation = runner.state().objects[&yargle].incarnation;
    murder_commander(&mut runner, P0, murder, yargle);
    next_round(&mut runner);
    cast_commander(
        &mut runner,
        yargle,
        &[BLACK, BLACK, GREEN, GREEN, GREEN, GREEN, GREEN, GREEN],
    );
    assert_ne!(
        runner.state().objects[&yargle].incarnation,
        first_incarnation
    );
    next_round(&mut runner);
    // Assault Formation uses the boosted toughness (6 + 3): lethal commander
    // damage, but not lethal poison, so the departure isolates the commander note.
    ready(&mut runner, P0, &[GREEN; 2]);
    runner.cast(formation).resolve();
    cast_at(
        &mut runner,
        P0,
        phyresis,
        &[BLACK, BLACK],
        TargetRef::Object(yargle),
    );
    ready(&mut runner, P0, &[GREEN; 6]);
    runner.cast(doubler).resolve();
    cast_at(&mut runner, P0, growth, &[GREEN], TargetRef::Object(yargle));
    let life = runner.life(P1);

    play_to_poison_counter_order(&mut runner, yargle, doubler, halver);
    let state = runner.state();
    assert_eq!(runner.life(P1), life);
    assert_eq!(combat_hits_on(state, P1, yargle), [(name, P0, 9)]);
    assert_eq!(commander_damage_on(state, P1, yargle), 27);
    let total = LossTotal::Commander {
        player: P1,
        commander: yargle,
    };
    let note = state
        .loss_notes
        .get()
        .as_ref()
        .and_then(|kept| kept.notes.iter().find(|note| note.total == total))
        .expect("the recorded commander hit has a note before poison is applied");
    assert!(matches!(
        &note.by,
        NotedSource::Alone {
            controller: P0,
            card,
            cause: BlowCause::CommanderDamage,
            amount: 9,
            taken_by: Some(P1),
            ..
        } if card.name == name
    ));

    choose_replacement_first(&mut runner, P1, doubler);
    play_out_combat(&mut runner);
    let state = runner.state();
    assert_eq!(runner.life(P1), life);
    assert_eq!(state.players[1].poison_counters, 9);
    assert_eq!(combat_hits_on(state, P1, yargle), [(name, P0, 9)]);
    assert_eq!(commander_damage_on(state, P1, yargle), 27);
    assert_eq!(
        left_with(&runner, P1, LossReason::CommanderDamage),
        commander_named(name, P0)
    );
    assert_eq!(
        final_blow(state, P1),
        blow(name, P0, BlowCause::CommanderDamage, 9, Some(P1))
    );
}

/// Lightning Helix is taken back while its hit is still noted: the notes are again those from
/// before it, and the Lightning Bolt that then kills P1 names only itself.
#[test]
fn a_takeback_over_a_hit_leaves_no_note_of_it() {
    use engine::game::takeback::{
        RewindTarget, TakebackLedger, TakebackOutcome, TakebackResolution,
    };

    let (mut runner, helix, bolt, _) = helix_board();
    let before_hit = runner.state().clone();
    let mut ledger = TakebackLedger::new(before_hit.game_number);
    ledger.record_point(P0, before_hit.clone());
    play_helix_to_gain_choice(&mut runner, helix);
    assert_ne!(
        runner.state().loss_notes.get(),
        before_hit.loss_notes.get(),
        "reach guard: the hit is noted"
    );

    let outcome = ledger.request(runner.state_mut(), P0, RewindTarget::LastAction, &[]);
    assert_eq!(outcome, Ok(TakebackOutcome::Pending));
    let outcome = ledger.respond(runner.state_mut(), P1, true, &[]);
    assert_eq!(outcome, Ok(TakebackOutcome::Pending));
    let outcome = ledger.respond(runner.state_mut(), P2, true, &[]);
    assert_eq!(
        outcome,
        Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
    );
    let state = runner.state();
    assert_eq!(state.players[1].life, 3, "the Helix is taken back");
    assert_eq!(state.objects[&helix].zone, Zone::Hand);
    assert_eq!(state.loss_notes.get(), before_hit.loss_notes.get());

    cast_at(&mut runner, P0, bolt, &[RED], TargetRef::Player(P1));
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert!(hit_amounts(state, helix, P1).is_empty());
    assert_eq!(hit_amounts(state, bolt, P1), [3]);
    assert_eq!(
        final_blow(state, P1),
        blow("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1))
    );
}

/// A face-down Willbender and a Grizzly Bears attacking a player at 2 life in the same combat
/// name nobody, and no viewer receives a final blow. The Bears alone are named.
#[test]
fn a_face_down_attacker_beside_a_public_one_names_nobody() {
    let mut scenario = duel();
    let hidden = in_hand(&mut scenario, P0, "Willbender");
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    play_face_down(&mut runner, hidden);
    attack(&mut runner, &[hidden, bears]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-2), "4 damage from 2 life");
    assert_eq!(hit_amounts(state, hidden, P1), [2]);
    assert_eq!(combat_hits_on(state, P1, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(final_blow(state, P1), None);
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = record_wire(&runner, viewer);
        assert!(!wire.contains("Willbender"), "viewer {viewer:?}: {wire}");
        assert!(!wire.contains("final_blow"), "viewer {viewer:?}: {wire}");
    }

    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    attack(&mut runner, &[bears]);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(combat_hits_on(state, P1, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(
        final_blow(state, P1),
        blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P1))
    );
}

/// One source visible at one hit and face down at the next names nobody, even under a given
/// name: an equipped creature with double strike hits P1 in the first-strike step, Cyber
/// Conversion turns it face down between the steps, and its regular hit kills P1 from a hidden
/// source that still carries the name Witness Protection gave it.
#[test]
fn a_public_hit_then_a_face_down_hit_names_nobody() {
    let mut scenario = duel();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let fireshrieker = on_board(&mut scenario, P0, "Fireshrieker");
    let aura = in_hand(&mut scenario, P0, "Witness Protection");
    let conversion = in_hand(&mut scenario, P0, "Cyber Conversion");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, aura, &[BLUE], TargetRef::Object(bears));
    equip(&mut runner, fireshrieker, bears, &[RED; 2]);
    declare_attack_on(&mut runner, &[bears], P1);
    play_until(&mut runner, "the first strike", |runner| {
        runner.between_combat_damage_steps()
    });
    let state = runner.state();
    assert_eq!(runner.life(P1), 1, "reach guard: the visible hit left 1");
    assert!(
        !state.objects[&bears].face_down,
        "reach guard: the source is still face up"
    );
    assert_eq!(
        combat_hits_on(state, P1, bears),
        [("Legitimate Businessperson", P0, 1)],
        "reach guard: the visible hit landed"
    );
    assert_eq!(hit_amounts(state, bears, P1), [1]);

    cast_at(
        &mut runner,
        P0,
        conversion,
        &[BLUE, BLUE],
        TargetRef::Object(bears),
    );
    assert!(
        runner.state().objects[&bears].face_down,
        "reach guard: the source is face down"
    );
    assert_eq!(
        runner.state().objects[&bears].name,
        "Legitimate Businessperson",
        "reach guard: the given name stays on the hidden source"
    );
    assert_eq!(
        runner.state().objects[&fireshrieker].attached_to,
        Some(AttachTarget::Object(bears)),
        "reach guard: Fireshrieker still gives it double strike"
    );

    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0), "1 more from 1 life");
    assert_eq!(
        combat_hits_on(state, P1, bears),
        [
            ("Legitimate Businessperson", P0, 1),
            ("Legitimate Businessperson", P0, 1)
        ],
        "reach guard: one public hit and one face-down hit"
    );
    assert_eq!(hit_amounts(state, bears, P1), [1, 1]);
    assert_eq!(final_blow(state, P1), None);
    for viewer in [None, Some(P0), Some(P1)] {
        let wire = record_wire(&runner, viewer);
        assert!(!wire.contains("final_blow"), "viewer {viewer:?}: {wire}");
    }
}

/// P0 is the archenemy. The Mountains in the libraries fit all three commanders.
fn archenemy_commander_game() -> GameScenario {
    let mut scenario = card_game(FormatConfig::archenemy_commander(), 3);
    commander_in_command_zone(&mut scenario, P0, "Kenrith, the Returned King");
    commander_in_command_zone(&mut scenario, P1, "Kess, Dissident Mage");
    commander_in_command_zone(&mut scenario, P2, "Alena, Kessig Trapper");
    scenario
}

/// Archenemy Commander's heroes share one life total, so the archenemy's one attacker kills both
/// and both get the same final blow, taken by the hero who was hit. Two attackers, one on each
/// hero, name nobody.
#[test]
fn archenemy_heroes_share_the_final_blow() {
    let mut scenario = archenemy_commander_game();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1, P2], 1);
    attack_player(&mut runner, &[bears], P2);
    assert_over(&runner, false);
    let state = runner.state();
    let both = blow("Grizzly Bears", P0, BlowCause::Damage, 2, Some(P2));
    for player in [P1, P2] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), both);
    }
    assert_eq!(combat_hits_on(state, P2, bears), [("Grizzly Bears", P0, 2)]);
    assert!(combat_hits_on(state, P1, bears).is_empty());

    let mut scenario = archenemy_commander_game();
    let bears = on_board(&mut scenario, P0, "Grizzly Bears");
    let giant = on_board(&mut scenario, P0, "Hill Giant");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    set_life(&mut runner, &[P2], 3);
    play_until(&mut runner, "the attack", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P2)),
        ])
        .expect("declare the attack");
    play_out_combat(&mut runner);
    assert_over(&runner, false);
    let state = runner.state();
    for player in [P1, P2] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), None);
    }
    assert_eq!(combat_hits_on(state, P1, bears), [("Grizzly Bears", P0, 2)]);
    assert_eq!(combat_hits_on(state, P2, giant), [("Hill Giant", P0, 3)]);
}

/// A four-player Two-Headed Giant Commander game in P0's precombat main phase, with
/// teams P0+P1 and P2+P3. P0 has a green commander, P1 has Alena, P2 has Kenrith,
/// and P3 has Akroma. Each library holds four basics in its commander's color identity.
fn two_headed_giant_commander_game(p0_commander: &str) -> (GameScenario, ObjectId) {
    let mut scenario =
        GameScenario::new_with_format(FormatConfig::two_headed_giant_commander(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, land) in [
        (P0, "Forest"),
        (P1, "Mountain"),
        (P2, "Plains"),
        (P3, "Plains"),
    ] {
        for _ in 0..4 {
            scenario.add_real_card(seat, land, Zone::Library, db());
        }
    }
    let commander = commander_in_command_zone(&mut scenario, P0, p0_commander);
    commander_in_command_zone(&mut scenario, P1, "Alena, Kessig Trapper");
    commander_in_command_zone(&mut scenario, P2, "Kenrith, the Returned King");
    commander_in_command_zone(&mut scenario, P3, "Akroma, Angel of Wrath");
    (scenario, commander)
}

/// Gives `representative`'s team priority and `mana` to `representative`. Two-Headed
/// Giant teams share a turn, so priority parks on the team's representative and one
/// team passes with `pass_holding_team`.
fn ready_team(runner: &mut GameRunner, representative: PlayerId, mana: &[ManaType]) {
    for _ in 0..4 {
        if runner.state().waiting_for
            == (WaitingFor::Priority {
                player: representative,
            })
        {
            break;
        }
        runner
            .pass_holding_team()
            .expect("reach guard: the holding team passes priority");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority {
            player: representative
        },
        "reach guard: {representative:?}'s team has priority"
    );
    for &kind in mana {
        runner.state_mut().add_mana_to_pool(
            representative,
            ManaUnit::new(kind, ObjectId(0), false, vec![]),
        );
    }
}

/// CR 903.10a + CR 810.9 + CR 120.3a: one commander's one hit is behind both the
/// opponents' shared life loss and P2's commander-damage loss. P2 is already at 12
/// commander damage from Ghalta, and the opponents' shared life total is 20 (10 each).
/// Harm's Way ({W}, "The next 2 damage that a source of your choice would deal to you
/// and/or permanents you control this turn is dealt to any target instead."), cast by
/// P2 and aimed at its teammate P3, sends 2 of Ghalta's 12 damage to P3: P2 takes 10
/// (reaching 22 commander damage), P3 takes 2, and the shared total falls from 8 to
/// -4. The split damage still causes both losses, but names no final blow.
#[test]
fn a_split_commander_hit_leaves_no_final_blow_for_a_shared_life_loss() {
    let (mut scenario, ghalta) = two_headed_giant_commander_game("Ghalta, Primal Hunger");
    let harms_way = in_hand(&mut scenario, P2, "Harm's Way");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2, P3], 10);
    assert_eq!(
        players::team_life_total(runner.state(), P2),
        20,
        "reach guard: the opponents share a life total of 20"
    );
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);
    for player in [P2, P0] {
        next_turn_of(&mut runner, player);
    }
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (4, P0),
        "reach guard: P0's turn 4"
    );

    attack_player(&mut runner, &[ghalta], P2);
    let state = runner.state();
    assert_eq!(
        players::team_life_total(state, P2),
        8,
        "reach guard: the first 12 of the shared 20"
    );
    assert_eq!(commander_damage_on(state, P2, ghalta), 12);
    assert_eq!(commander_damage_on(state, P3, ghalta), 0);
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 12)]
    );
    assert!(
        !state.players[2].is_eliminated,
        "reach guard: P2 survives at 8 shared life and 12 commander damage"
    );

    for player in [P2, P0] {
        next_turn_of(&mut runner, player);
    }
    assert_eq!(
        (runner.state().turn_number, runner.state().active_player),
        (6, P0),
        "reach guard: P0's turn 6"
    );
    assert_eq!(
        players::team_life_total(runner.state(), P2),
        8,
        "reach guard: no damage between the two attacks"
    );

    ready_team(&mut runner, P2, &[WHITE]);
    let cast = runner.cast(harms_way).target_player(P3).commit().resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = cast.final_waiting_for()
    else {
        panic!(
            "reach guard: Harm's Way asks for its source, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert_eq!(*player, P2, "P2 chooses the source of its own redirection");
    assert!(
        options.contains(&ghalta),
        "Ghalta is a legal redirection source: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source: ghalta })
        .expect("P2 redirects 2 of Ghalta's damage to P3");
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: Harm's Way resolves"
    );
    assert_eq!(
        runner.state().objects[&harms_way].zone,
        Zone::Graveyard,
        "reach guard: Harm's Way is in the graveyard"
    );

    attack_player(&mut runner, &[ghalta], P2);
    assert_over(&runner, false);
    let state = runner.state();
    // Both heads have left. Use the damage records for the split and the departure records
    // below for their shared life at the loss.
    assert_eq!(
        combat_hits_on(state, P2, ghalta),
        [("Ghalta, Primal Hunger", P0, 10)],
        "reach guard: 10 combat damage reached P2"
    );
    assert_eq!(
        combat_hits_on(state, P3, ghalta),
        [("Ghalta, Primal Hunger", P0, 2)],
        "reach guard: 2 combat damage was redirected to P3"
    );
    assert_eq!(
        commander_damage_on(state, P2, ghalta),
        22,
        "12 + 10; the redirected 2 left"
    );
    assert_eq!(
        commander_damage_on(state, P3, ghalta),
        2,
        "the redirected 2"
    );
    for player in [P2, P3] {
        let left = departed_player(state, player);
        assert_eq!(
            left.reasons,
            BTreeSet::from([LossReason::LifeTotal, LossReason::CommanderDamage]),
            "player {player:?}"
        );
        assert_eq!(left.life, Some(-4), "player {player:?}");
        assert_eq!(final_blow(state, player), None, "player {player:?}");
    }
    assert_eq!(
        departed_player(state, P2).commander,
        commander_named("Ghalta, Primal Hunger", P0)
    );
    assert_eq!(departed_player(state, P3).commander, None);
}

/// CR 810.8a + CR 903.10a: two heads reach the commander limit in the same combat
/// without running out of shared life. Their split hit names neither a final blow.
#[test]
fn split_damage_can_take_both_heads_to_the_commander_limit() {
    let (mut scenario, ghalta) = two_headed_giant_commander_game("Ghalta, Primal Hunger");
    let harms_way = in_hand(&mut scenario, P2, "Harm's Way");
    let wall = in_hand(&mut scenario, P3, "Wall of Omens");
    // P3 draws on four team turns and once from Wall of Omens.
    scenario.add_real_card(P3, "Plains", Zone::Library, db());
    let mut runner = scenario.build();
    set_life(&mut runner, &[P2, P3], 30);
    assert_eq!(players::team_life_total(runner.state(), P2), 60);
    cast_commander(&mut runner, ghalta, &[GREEN; 12]);

    for (turn, defender, life, damage_p2, damage_p3) in [(4, P2, 48, 12, 0), (6, P3, 36, 12, 12)] {
        next_turn_of(&mut runner, P2);
        next_turn_of(&mut runner, P0);
        assert_eq!(runner.state().turn_number, turn);
        assert!(!runner.state().objects[&ghalta].tapped);
        attack_player(&mut runner, &[ghalta], defender);
        let state = runner.state();
        assert_eq!(hit_amounts(state, ghalta, defender), [12]);
        assert_eq!(players::team_life_total(state, P2), life);
        assert_eq!(commander_damage_on(state, P2, ghalta), damage_p2);
        assert_eq!(commander_damage_on(state, P3, ghalta), damage_p3);
    }

    next_turn_of(&mut runner, P2);
    assert_eq!(runner.state().turn_number, 7);
    let hand_before = runner.state().players[3].hand.len();
    let wall_card = runner.state().objects[&wall].card_id;
    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P3, ManaUnit::new(WHITE, ObjectId(0), false, vec![]));
    }
    engine::game::engine::apply(
        runner.state_mut(),
        P3,
        GameAction::CastSpell {
            object_id: wall,
            card_id: wall_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("reach guard: P3 casts Wall of Omens on the team's turn");
    assert_eq!(runner.state().objects[&wall].zone, Zone::Stack);
    play_until(
        &mut runner,
        "Wall of Omens and its draw to resolve",
        |runner| {
            let state = runner.state();
            state.objects[&wall].zone == Zone::Battlefield
                && state.stack.is_empty()
                && state.players[3].hand.len() == hand_before
        },
    );
    assert_eq!(runner.state().objects[&wall].controller, P3);
    assert_eq!(runner.state().turn_number, 7);

    next_turn_of(&mut runner, P0);
    assert_eq!(runner.state().turn_number, 8);
    assert!(!runner.state().objects[&ghalta].tapped);
    declare_attack_on(&mut runner, &[ghalta], P3);
    play_until(&mut runner, "P3 to block", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P3, .. }
        )
    });
    runner
        .declare_blockers(&[(wall, ghalta)])
        .expect("reach guard: P3 blocks Ghalta with Wall of Omens");
    // CR 702.19b: assign lethal to the Wall before trampling over to P3.
    play_until(&mut runner, "Ghalta's trample assignment", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage { .. }
        )
    });
    let WaitingFor::AssignCombatDamage {
        player,
        attacker_id,
        total_damage,
        blockers,
        defending_player,
        ..
    } = &runner.state().waiting_for
    else {
        unreachable!("the trample assignment prompt was reached");
    };
    assert_eq!((*player, *attacker_id, *total_damage), (P0, ghalta, 12));
    assert_eq!(*defending_player, P3);
    assert_eq!(blockers.len(), 1);
    assert_eq!(
        (blockers[0].blocker_id, blockers[0].lethal_minimum),
        (wall, 4)
    );
    runner
        .act(GameAction::AssignCombatDamage {
            mode: Default::default(),
            assignments: vec![(wall, 4)],
            trample_damage: 8,
            controller_damage: 0,
        })
        .expect("reach guard: assign 4 to the Wall and 8 to P3");
    play_out_combat(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&wall].zone, Zone::Graveyard);
    assert_eq!(hit_amounts(state, ghalta, P3), [8]);
    assert_eq!(players::team_life_total(state, P2), 28);
    assert_eq!(commander_damage_on(state, P2, ghalta), 12);
    assert_eq!(commander_damage_on(state, P3, ghalta), 20);

    next_turn_of(&mut runner, P2);
    next_turn_of(&mut runner, P0);
    assert_eq!(runner.state().turn_number, 10);
    assert!(!runner.state().objects[&ghalta].tapped);
    ready_team(&mut runner, P2, &[WHITE]);
    let cast = runner.cast(harms_way).target_player(P3).commit().resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = cast.final_waiting_for()
    else {
        panic!(
            "reach guard: Harm's Way asks for its source, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert_eq!(*player, P2);
    assert!(options.contains(&ghalta));
    // CR 614.9: the redirected 2 damage still comes from Ghalta.
    runner
        .act(GameAction::ChooseDamageSource { source: ghalta })
        .expect("reach guard: P2 redirects 2 of Ghalta's damage to P3");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&harms_way].zone, Zone::Graveyard);

    attack_player(&mut runner, &[ghalta], P2);
    assert_over(&runner, false);
    let state = runner.state();
    for (player, amount) in [(P2, 10), (P3, 2)] {
        assert_eq!(hit_amounts(state, ghalta, player), [amount]);
        assert_eq!(commander_damage_on(state, player, ghalta), 22);
        let left = departed_player(state, player);
        assert!(!left.with_teammate, "{player:?} lost independently");
        assert_eq!(left.reasons, BTreeSet::from([LossReason::CommanderDamage]));
        assert_eq!(left.life, Some(16), "shared life at {player:?}'s departure");
        assert_eq!(final_blow(state, player), None, "player {player:?}");
    }
    assert_eq!(
        record(state).departures.len(),
        1,
        "both heads leave together"
    );
}

/// Puts a real card into `player`'s hand in a game that is already running. Such a game was
/// started by the match or the challenge deck, not by a scenario, so its hands are dealt at random.
fn card_in_hand(state: &mut GameState, player: PlayerId, name: &str) -> ObjectId {
    let face = db()
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("{name} is in the card fixture"));
    let id = engine::game::deck_loading::create_object_from_card_face(state, face, player);
    engine::game::zones::remove_from_zone(state, id, Zone::Library, player);
    engine::game::zones::add_to_zone(state, id, Zone::Hand, player);
    state.objects.get_mut(&id).expect("the card").zone = Zone::Hand;
    id
}

/// Game one's killing Bolt keeps its final blow in the finished game, while game two starts with
/// no running notes and names its own Shock for its own 2 damage.
#[test]
fn the_next_game_starts_without_the_old_notes() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 3);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Red, 1));
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = best_of_three(scenario);
    runner.cast(bolt).target_player(P1).resolve();
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    let first = record(state);
    let game_one_blow = first.finished[0].departures[0].players[0]
        .final_blow
        .as_ref()
        .expect("reach guard: game one's Bolt is named");
    assert_eq!(
        (
            game_one_blow.card.name.as_str(),
            game_one_blow.controller,
            game_one_blow.cause,
            game_one_blow.amount,
            game_one_blow.taken_by
        ),
        ("Lightning Bolt", P0, BlowCause::Damage, 3, Some(P1))
    );

    start_the_next_game(&mut runner);
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::InGame);
    assert!(
        state
            .loss_notes
            .get()
            .as_ref()
            .is_some_and(|notes| notes.notes.is_empty()),
        "game two starts with empty notes"
    );
    while let WaitingFor::MulliganDecision { pending, .. } = &runner.state().waiting_for {
        let seat = pending.first().expect("a seat still decides").player;
        engine::game::engine::apply(
            runner.state_mut(),
            seat,
            GameAction::MulliganDecision {
                choice: engine::types::actions::MulliganChoice::Keep,
            },
        )
        .expect("keep the opening hand");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach guard: game two's first turn begins, got {:?}",
        runner.state().waiting_for
    );
    let shock = card_in_hand(runner.state_mut(), P0, "Shock");
    assert_eq!(runner.state().objects[&shock].zone, Zone::Hand);
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(hit_amounts(state, shock, P1), [2]);
    assert_eq!(
        final_blow(state, P1),
        blow("Shock", P0, BlowCause::Damage, 2, Some(P1))
    );
    let second = record(state);
    assert_eq!(
        second.finished[0].departures[0].players[0]
            .final_blow
            .as_ref()
            .map(|blow| (blow.card.name.as_str(), blow.amount)),
        Some(("Lightning Bolt", 3)),
        "game one still keeps its Bolt"
    );
}

/// Fiery Confluence deals 2 damage to P1 and destroys the Platinum Angel that protects them, all
/// before the next check. A player already at 0 did not lose to those 2; one at 2 did.
#[test]
fn a_hit_on_a_player_already_at_the_limit_is_not_the_blow() {
    for (life_before_shock, named) in [
        (2, None),
        (
            4,
            blow("Fiery Confluence", P0, BlowCause::Damage, 2, Some(P1)),
        ),
    ] {
        let mut scenario = duel();
        let shock = in_hand(&mut scenario, P0, "Shock");
        let confluence = in_hand(&mut scenario, P0, "Fiery Confluence");
        let angel = on_board(&mut scenario, P1, "Platinum Angel");
        let mut runner = scenario.build();
        set_life(&mut runner, &[P1], life_before_shock);
        cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
        assert_eq!(runner.life(P1), life_before_shock - 2);
        ready(&mut runner, P0, &[RED; 4]);
        runner
            .cast(confluence)
            .modes(&[0, 1, 2])
            .target_object(angel)
            .resolve();
        assert_over(&runner, false);
        let state = runner.state();
        assert_eq!(state.objects[&angel].zone, Zone::Graveyard);
        assert_eq!(hit_amounts(state, confluence, P1), [2]);
        let left = departed_player(state, P1);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(life_before_shock - 4));
        assert_eq!(final_blow(state, P1), named);
    }
}

/// A Horde game with one survivor at 2 life, the given number of Cyberman Patrols on the
/// Horde's side, and the Horde's next turn still to begin.
fn horde_patrol_game(patrols: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_with_format(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        2,
        42,
    );
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P1, "Mountain", Zone::Library, db());
    }
    let patrols = (0..patrols)
        .map(|_| on_board(&mut scenario, P0, "Cyberman Patrol"))
        .collect();
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    next_turn_of(&mut runner, P0);
    (runner, patrols)
}

/// A Horde creature that deals the last damage to a survivor is named; two of them name nobody.
#[test]
fn a_horde_creature_that_kills_a_survivor_is_named() {
    let (mut runner, patrols) = horde_patrol_game(1);
    let patrol = patrols[0];
    attack_player(&mut runner, &[patrol], P1);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(
        combat_hits_on(state, P1, patrol),
        [("Cyberman Patrol", P0, 2)]
    );
    assert_eq!(
        final_blow(state, P1),
        blow("Cyberman Patrol", P0, BlowCause::Damage, 2, Some(P1))
    );

    let (mut runner, patrols) = horde_patrol_game(2);
    attack_player(&mut runner, &patrols, P1);
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(-2), "two hits of 2 from 2 life");
    for patrol in patrols {
        assert_eq!(
            combat_hits_on(state, P1, patrol),
            [("Cyberman Patrol", P0, 2)]
        );
    }
    assert_eq!(final_blow(state, P1), None);
}

/// A Turtle Team-Up Boss game at the second hero's precombat main, with stage 1 deployed.
fn boss_game() -> GameState {
    let mut state = GameState::new(
        FormatConfig::horde(ChallengeDeck::TurtleTeamUpHorde.default_ruleset()),
        3,
        42,
    );
    load_deck_into_state(&mut state, &DeckPayload::default());
    state.turn_number = 4;
    state.active_player = P1;
    state.phase = Phase::PreCombatMain;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state
}

/// P1 casts a fresh Lightning Bolt at the Boss.
fn bolt_the_boss(runner: &mut GameRunner) {
    let bolt = card_in_hand(runner.state_mut(), P1, "Lightning Bolt");
    cast_at(runner, P1, bolt, &[RED], TargetRef::Player(P0));
}

/// Casts Bolts at the Boss until `stage` clears; returns the life it had before the last Bolt.
fn clear_boss_stage(runner: &mut GameRunner, stage: u8) -> i32 {
    let mut before = 0;
    for _ in 0..20 {
        if runner.state().boss_stage != stage {
            break;
        }
        before = runner.life(P0);
        bolt_the_boss(runner);
    }
    assert_ne!(runner.state().boss_stage, stage, "stage {stage} clears");
    before
}

/// A Boss taken to 0 life clears an early stage with no departure, and on the last stage the
/// Boss seat departs with the Bolt that did it named.
#[test]
fn a_boss_that_falls_to_a_bolt_is_named_only_on_the_last_stage() {
    let mut runner = GameRunner::from_state(boss_game());
    assert_eq!(runner.state().boss_stage, 1);
    assert!(
        matches!(runner.life(P0), 20 | 25),
        "reach guard: stage 1 starts at 20, or 25 with Leatherhead"
    );
    for stage in 1..=2 {
        let before = clear_boss_stage(&mut runner, stage);
        assert!(
            (1..=3).contains(&before),
            "the last Bolt of stage {stage} took {before} life to 0"
        );
        let state = runner.state();
        assert_eq!(state.boss_stage, stage + 1);
        assert!(!state.players[0].is_eliminated, "no stage clear is a loss");
        assert!(
            derive_views(state, None).game_record.is_none(),
            "stage {stage} clear records no departure"
        );
    }

    let mut before = 0;
    for _ in 0..20 {
        if matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }) {
            break;
        }
        before = runner.life(P0);
        bolt_the_boss(&mut runner);
    }
    assert_over(&runner, false);
    assert!(
        (1..=3).contains(&before),
        "the last Bolt took {before} life to 0"
    );
    let state = runner.state();
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(before - 3));
    assert_eq!(
        final_blow(state, P0),
        blow("Lightning Bolt", P1, BlowCause::Damage, 3, Some(P0))
    );
}

/// A Laboratory Maniac win from Electrolyze's draw follows its damage in one resolution; the hit
/// that also took P1 out names nobody. Without the Maniac the hit is named.
#[test]
fn a_win_in_the_same_resolution_as_the_last_hit_names_nobody() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    on_board(&mut scenario, P0, "Laboratory Maniac");
    let electrolyze = in_hand(&mut scenario, P0, "Electrolyze");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 1);
    ready(&mut runner, P0, &[BLUE, RED, RED]);
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.life, Some(0));
    assert!(
        left.reasons.contains(&LossReason::OpponentWon),
        "the win left P1 with {:?}",
        left.reasons
    );
    assert_eq!(hit_amounts(state, electrolyze, P1), [1]);
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = duel();
    let electrolyze = in_hand(&mut scenario, P0, "Electrolyze");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 1);
    ready(&mut runner, P0, &[BLUE, RED, RED]);
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.life, Some(0));
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(hit_amounts(state, electrolyze, P1), [1]);
    assert_eq!(
        final_blow(state, P1),
        blow("Electrolyze", P0, BlowCause::Damage, 1, Some(P1))
    );
}

/// Passes priority to the optional payment offer, answering any target prompt for `target`.
fn reach_optional_payment(runner: &mut GameRunner, target: PlayerId) {
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => return,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(target)],
                    })
                    .expect("target the player");
            }
            WaitingFor::Priority { .. } => pass(runner),
            other => panic!("unexpected prompt before the payment: {other:?}"),
        }
    }
    panic!("the optional payment never arrived");
}

/// Answers any deferred target prompt and passes priority until the damage settles.
fn settle_optional_hit(runner: &mut GameRunner, target: PlayerId) {
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::GameOver { .. } => return,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(target)],
                    })
                    .expect("target the player");
            }
            WaitingFor::Priority { .. } => pass(runner),
            other => panic!("unexpected prompt after the payment: {other:?}"),
        }
    }
    panic!("the optional damage never settled");
}

/// Chain Lightning deals its damage before offering the copy. Only the extra life
/// paid to Mana Confluence during that offer should rule out naming the spell.
#[test]
fn a_life_payment_inside_the_hit_names_nobody() {
    for starting_life in [3, 4] {
        let mut scenario = duel();
        let chain = in_hand(&mut scenario, P0, "Chain Lightning");
        let confluence = on_board(&mut scenario, P1, "Mana Confluence");
        for _ in 0..2 {
            on_board(&mut scenario, P1, "Mountain");
        }
        let mut runner = scenario.build();
        set_life(&mut runner, &[P1], starting_life);
        ready(&mut runner, P0, &[RED]);
        runner.cast(chain).target_player(P1).commit();
        reach_optional_payment(&mut runner, P1);
        let state = runner.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == chain
        ));
        assert_eq!(hit_amounts(state, chain, P1), [3]);
        assert_eq!(runner.life(P1), starting_life - 3);
        let notes = &state.loss_notes.get().as_ref().expect("loss notes").notes;
        assert!(
            matches!(
                notes.as_slice(),
                [note] if note.total == LossTotal::Life(P1)
                    && note.before == TotalBefore::Safe
                    && matches!(&note.by, NotedSource::Alone {
                        source, controller: P0, card, amount: 3, ..
                    } if source.object_id == chain && card.name == "Chain Lightning")
            ),
            "expected a named hit before the offer: {notes:?}"
        );

        let expected = if starting_life == 4 {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: confluence,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("activate Mana Confluence");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseManaColor { player: P1, .. }
            ));
            runner
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Red),
                    count: 1,
                })
                .expect("choose red");
            assert_eq!(runner.life(P1), 0, "Mana Confluence cost the last life");
            let notes = &runner
                .state()
                .loss_notes
                .get()
                .as_ref()
                .expect("live loss notes")
                .notes;
            assert!(matches!(
                notes.as_slice(),
                [note] if note.total == LossTotal::Life(P1)
                    && note.by == NotedSource::SeveralOrUnknown
            ));
            None
        } else {
            blow("Chain Lightning", P0, BlowCause::Damage, 3, Some(P1))
        };
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline {R}{R}");
        settle_optional_hit(&mut runner, P1);
        assert_over(&runner, false);
        let state = runner.state();
        let left = departed_player(state, P1);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(hit_amounts(state, chain, P1), [3]);
        assert_eq!(final_blow(state, P1), expected);
    }
}

fn assert_embersmith_offer(runner: &GameRunner, player: PlayerId, embersmith: ObjectId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: payer, source_id, .. }
                if payer == player && source_id == embersmith
        ),
        "reach guard: {player:?}'s Embersmith offer, got {:?}",
        runner.state().waiting_for
    );
}

fn open_embersmith_offer(
    runner: &mut GameRunner,
    player: PlayerId,
    artifact: ObjectId,
    embersmith: ObjectId,
) {
    let card_id = runner.state().objects[&artifact].card_id;
    engine::game::engine::apply(
        runner.state_mut(),
        player,
        GameAction::CastSpell {
            object_id: artifact,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("cast Ornithopter");
    reach_optional_payment(runner, P0);
    assert_embersmith_offer(runner, player, embersmith);
}

fn gain_at_embersmith_offer(
    runner: &mut GameRunner,
    player: PlayerId,
    embersmith: ObjectId,
    talisman: ObjectId,
) {
    assert_embersmith_offer(runner, player, embersmith);
    runner
        .act(GameAction::ActivateAbility {
            source_id: talisman,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Pristine Talisman at the offer");
    assert_embersmith_offer(runner, player, embersmith);
    assert!(runner.state().objects[&talisman].tapped);
    assert_eq!(
        runner.state().players[usize::from(player.0)]
            .mana_pool
            .count_color(ManaType::Colorless),
        1
    );
}

fn concede_during_embersmith_offer(
    runner: &mut GameRunner,
    embersmith: ObjectId,
    persecutor: ObjectId,
    life: i32,
) {
    concede(runner, P1);
    assert_embersmith_offer_after_concession(runner, embersmith, persecutor, life);
}

fn assert_embersmith_offer_after_concession(
    runner: &GameRunner,
    embersmith: ObjectId,
    persecutor: ObjectId,
    life: i32,
) {
    assert!(!runner.state().battlefield.contains(&persecutor));
    assert_eq!(
        departed_player(runner.state(), P1).reasons,
        BTreeSet::from([LossReason::Conceded])
    );
    assert_embersmith_offer(runner, P0, embersmith);
    assert_eq!(runner.life(P0), life);
}

fn accept_embersmith_offer(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("pay {1}");
    settle_optional_hit(runner, P0);
}

fn decline_embersmith_offer(runner: &mut GameRunner, artifact: ObjectId, embersmith: ObjectId) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the payment");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&artifact].zone, Zone::Battlefield);
    assert!(!state.players[0].is_eliminated);
    assert_eq!(runner.life(P0), 1);
    assert!(hit_amounts(state, embersmith, P0).is_empty());
}

fn assert_embersmith_life_loss(runner: &GameRunner, embersmith: ObjectId, amount: u32) {
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P2) });
    assert_eq!(hit_amounts(state, embersmith, P0), [amount]);
    let left = departed_player(state, P0);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
}

/// Gaining out of an already unsafe total must not make the hit look like its first crossing.
/// A gain from a safe total must not write the gain veto.
#[test]
fn embersmith_life_gain_loss_window() {
    #[derive(Debug)]
    enum Checkpoint {
        BeforeGain,
        AfterGain,
        AfterConcession,
    }

    for (starting_life, shock_damage, before, hit) in [(2, 2, 0, 1), (5, 4, 1, 2)] {
        let mut scenario = card_game(FormatConfig::free_for_all(), 3);
        let embersmith = on_board(&mut scenario, P0, "Embersmith");
        let talisman = on_board(&mut scenario, P0, "Pristine Talisman");
        on_board(&mut scenario, P0, "Mountain");
        let persecutor = on_board(&mut scenario, P1, "Abyssal Persecutor");
        if shock_damage == 4 {
            on_board(&mut scenario, P0, "Furnace of Rath");
        }
        let shock = in_hand(&mut scenario, P0, "Shock");
        let artifact = in_hand(&mut scenario, P0, "Ornithopter");
        let mut runner = scenario.build();
        set_life(&mut runner, &[P0], starting_life);
        cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P0));
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert!(runner.state().battlefield.contains(&persecutor));
        assert!(!runner.state().players[0].is_eliminated);
        assert_eq!(runner.life(P0), before);
        assert_eq!(hit_amounts(runner.state(), shock, P0), [shock_damage]);

        open_embersmith_offer(&mut runner, P0, artifact, embersmith);
        let before_gain = (before == 0).then(|| save(runner.state()));
        gain_at_embersmith_offer(&mut runner, P0, embersmith, talisman);
        assert_eq!(runner.life(P0), before + 1);
        let notes = &runner
            .state()
            .loss_notes
            .get()
            .as_ref()
            .expect("live loss notes")
            .notes;
        assert_eq!(
            notes.iter().any(
                |note| note.total == LossTotal::Life(P0) && note.before == TotalBefore::AtLimit
            ),
            before == 0
        );
        let after_gain = (before == 0).then(|| save(runner.state()));
        if before == 0 {
            let mut declined = GameRunner::from_state(runner.state().clone());
            decline_embersmith_offer(&mut declined, artifact, embersmith);
            assert!(derive_views(declined.state(), None).game_record.is_none());
        }
        concede_during_embersmith_offer(&mut runner, embersmith, persecutor, before + 1);
        let after_concession = (before == 0).then(|| save(runner.state()));
        accept_embersmith_offer(&mut runner);
        assert_embersmith_life_loss(&runner, embersmith, hit);
        assert_eq!(final_blow(runner.state(), P0), None);

        for (checkpoint, saved) in [
            (Checkpoint::BeforeGain, before_gain),
            (Checkpoint::AfterGain, after_gain),
            (Checkpoint::AfterConcession, after_concession),
        ] {
            let Some(saved) = saved else { continue };
            let mut restored = GameRunner::from_state(restore(saved));
            assert_embersmith_offer(&restored, P0, embersmith);
            if matches!(checkpoint, Checkpoint::BeforeGain) {
                assert_eq!(restored.life(P0), 0);
                gain_at_embersmith_offer(&mut restored, P0, embersmith, talisman);
            }
            assert_eq!(restored.life(P0), 1);
            if matches!(checkpoint, Checkpoint::AfterConcession) {
                assert_embersmith_offer_after_concession(&restored, embersmith, persecutor, 1);
            } else {
                concede_during_embersmith_offer(&mut restored, embersmith, persecutor, 1);
            }
            accept_embersmith_offer(&mut restored);
            assert_embersmith_life_loss(&restored, embersmith, 1);
            assert_eq!(final_blow(restored.state(), P0), None, "{checkpoint:?}");
        }
    }
}

/// With no earlier hit, the first offer writes only the gain veto. Declining
/// settles the window and clears the veto.
#[test]
fn embersmith_life_gain_veto_expires_at_completed_check() {
    let mut scenario = card_game(FormatConfig::free_for_all(), 3);
    let embersmith = on_board(&mut scenario, P0, "Embersmith");
    let talisman = on_board(&mut scenario, P0, "Pristine Talisman");
    on_board(&mut scenario, P0, "Mountain");
    let second_mountain = on_board(&mut scenario, P0, "Mountain");
    let persecutor = on_board(&mut scenario, P1, "Abyssal Persecutor");
    let first = in_hand(&mut scenario, P0, "Ornithopter");
    let second = in_hand(&mut scenario, P0, "Ornithopter");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0], 0);

    open_embersmith_offer(&mut runner, P0, first, embersmith);
    assert_eq!(runner.life(P0), 0);
    assert!(runner.state().battlefield.contains(&persecutor));
    assert!(runner.state().damage_dealt_this_turn.is_empty());
    gain_at_embersmith_offer(&mut runner, P0, embersmith, talisman);
    assert_eq!(runner.life(P0), 1);
    let notes = &runner
        .state()
        .loss_notes
        .get()
        .as_ref()
        .expect("loss notes at the offer")
        .notes;
    assert!(
        matches!(
            notes.as_slice(),
            [note] if note.total == LossTotal::Life(P0)
                && note.before == TotalBefore::AtLimit
                && note.by == NotedSource::SeveralOrUnknown
        ),
        "reach guard: the open offer has the gain veto, got {notes:?}"
    );
    decline_embersmith_offer(&mut runner, first, embersmith);
    assert!(runner
        .state()
        .loss_notes
        .get()
        .as_ref()
        .expect("live loss notes")
        .notes
        .is_empty());

    play_out_combat(&mut runner);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(runner.state().players[0].mana_pool.is_empty());
    open_embersmith_offer(&mut runner, P0, second, embersmith);
    concede_during_embersmith_offer(&mut runner, embersmith, persecutor, 1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: second_mountain,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the second Mountain at the later offer");
    assert_embersmith_offer(&runner, P0, embersmith);
    assert!(runner.state().objects[&second_mountain].tapped);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Red),
        1
    );
    accept_embersmith_offer(&mut runner);
    assert_embersmith_life_loss(&runner, embersmith, 1);
    assert_eq!(final_blow(runner.state(), P0), None);
}

/// The gain happens to P1 but the team total is keyed by P0, who takes both hits.
#[test]
fn shared_life_gain_loss_window() {
    let mut scenario = card_game(FormatConfig::two_headed_giant(), 4);
    let embersmith = on_board(&mut scenario, P1, "Embersmith");
    let talisman = on_board(&mut scenario, P1, "Pristine Talisman");
    let ironworks = on_board(&mut scenario, P1, "Krark-Clan Ironworks");
    let angel = on_board(&mut scenario, P1, "Platinum Angel");
    let shock = in_hand(&mut scenario, P0, "Shock");
    let artifact = in_hand(&mut scenario, P1, "Ornithopter");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P0, P1], 1);
    assert_eq!(players::team_life_total(runner.state(), P0), 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P0));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(hit_amounts(runner.state(), shock, P0), [2]);
    assert_eq!(players::team_life_total(runner.state(), P0), 0);
    assert_eq!(
        runner.life(P1),
        1,
        "reach guard: the gaining share is positive"
    );
    assert!(runner.state().battlefield.contains(&angel));
    assert!(!runner.state().players[0].is_eliminated);
    assert!(!runner.state().players[1].is_eliminated);

    open_embersmith_offer(&mut runner, P1, artifact, embersmith);
    gain_at_embersmith_offer(&mut runner, P1, embersmith, talisman);
    assert_eq!(players::team_life_total(runner.state(), P0), 1);
    let notes = &runner
        .state()
        .loss_notes
        .get()
        .as_ref()
        .expect("loss notes at the offer")
        .notes;
    assert!(
        matches!(
            notes.as_slice(),
            [note] if note.total == LossTotal::Life(P0)
                && note.before == TotalBefore::AtLimit
                && note.by == NotedSource::SeveralOrUnknown
        ),
        "P1's gain must veto attribution for the shared total only, got {notes:?}"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: ironworks,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Krark-Clan Ironworks at the offer");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { player: P1, kind: PayCostKind::Sacrifice, choices, .. }
                if choices.contains(&angel)
        ),
        "reach guard: P1 can sacrifice Platinum Angel, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![angel] })
        .expect("sacrifice Platinum Angel");
    assert_eq!(runner.state().objects[&angel].zone, Zone::Graveyard);
    assert_embersmith_offer(&runner, P1, embersmith);
    assert_eq!(players::team_life_total(runner.state(), P1), 1);
    accept_embersmith_offer(&mut runner);
    assert_embersmith_life_loss(&runner, embersmith, 1);
    let state = runner.state();
    assert!(hit_amounts(state, embersmith, P1).is_empty());
    for player in [P0, P1] {
        let left = departed_player(state, player);
        assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
        assert_eq!(left.life, Some(0));
        assert_eq!(final_blow(state, player), None, "{player:?}");
    }
}

/// Biorhythm sets P1's life total to the zero creatures they control, so nobody is named;
/// Shock taking the same 2 life names itself.
#[test]
fn a_life_total_set_to_zero_names_nobody() {
    let mut scenario = duel();
    on_board(&mut scenario, P0, "Grizzly Bears");
    let biorhythm = in_hand(&mut scenario, P0, "Biorhythm");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    ready(&mut runner, P0, &[GREEN; 8]);
    runner.cast(biorhythm).resolve();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(
        final_blow(state, P1),
        blow("Shock", P0, BlowCause::Damage, 2, Some(P1))
    );
}

/// Mirelurk Queen gives P1 two rad counters; P1's precombat main mills two nonland cards and
/// loses 2 life, so nobody is named. Shock taking the same 2 life names itself.
#[test]
fn rad_counter_life_loss_names_nobody() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    }
    for _ in 0..4 {
        scenario.add_real_card(P1, "Mountain", Zone::Library, db());
    }
    let queen = in_hand(&mut scenario, P0, "Mirelurk Queen");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, queen, &[BLUE; 5], TargetRef::Player(P1));
    assert_eq!(
        runner.state().players[1].player_counter(&PlayerCounterKind::Rad),
        2,
        "reach guard: Mirelurk Queen gave two rad counters"
    );
    next_turn_of(&mut runner, P1);
    assert_eq!(
        runner.state().players[1].player_counter(&PlayerCounterKind::Rad),
        2,
        "reach guard: the rad trigger waits in P1's precombat main"
    );
    runner.advance_until_stack_empty();
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(final_blow(state, P1), None);

    let mut scenario = duel();
    let shock = in_hand(&mut scenario, P0, "Shock");
    let mut runner = scenario.build();
    set_life(&mut runner, &[P1], 2);
    cast_at(&mut runner, P0, shock, &[RED], TargetRef::Player(P1));
    assert_over(&runner, false);
    let state = runner.state();
    let left = departed_player(state, P1);
    assert_eq!(left.reasons, BTreeSet::from([LossReason::LifeTotal]));
    assert_eq!(left.life, Some(0));
    assert_eq!(
        final_blow(state, P1),
        blow("Shock", P0, BlowCause::Damage, 2, Some(P1))
    );
}

/// Phage's combat-damage trigger says the damaged player loses the game and resolves after the
/// hit, so the loss names nobody; a lethal 4 damage from Phage names Phage.
#[test]
fn a_phage_hit_that_also_loses_the_game_names_nobody() {
    for (life, named) in [
        (5, None),
        (
            4,
            blow("Phage the Untouchable", P0, BlowCause::Damage, 4, Some(P1)),
        ),
    ] {
        let mut scenario = duel();
        let phage = on_board(&mut scenario, P0, "Phage the Untouchable");
        let mut runner = scenario.build();
        set_life(&mut runner, &[P1], life);
        attack(&mut runner, &[phage]);
        assert_over(&runner, false);
        let state = runner.state();
        let left = departed_player(state, P1);
        assert_eq!(left.life, Some(life - 4));
        assert_eq!(
            left.reasons.contains(&LossReason::EffectStatedLoss),
            life == 5,
            "reach guard: the trigger resolves only when P1 survives the hit"
        );
        assert_eq!(final_blow(state, P1), named);
    }
}

/// Two positions from real play that differ only in the display-only notes compare equal.
#[test]
fn the_notes_do_not_take_part_in_state_equality() {
    let (runner, ..) = helix_at_gain_choice();
    let noted = runner.state().clone();
    assert!(
        noted
            .loss_notes
            .get()
            .as_ref()
            .is_some_and(|notes| !notes.notes.is_empty()),
        "reach guard: the hit is noted at the replacement choice"
    );
    let mut bare = noted.clone();
    bare.loss_notes = DisplayOnly::new(Some(Arc::default()));
    assert_ne!(noted.loss_notes.get(), bare.loss_notes.get());
    assert_eq!(noted.loss_notes, bare.loss_notes);
    assert_eq!(noted, bare);
    assert!(repetition_states_equal(&noted, &bare));

    let mut changed_life = noted.clone();
    changed_life.players[1].life += 1;
    assert!(!repetition_states_equal(&noted, &changed_life));
}
