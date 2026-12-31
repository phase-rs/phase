//! "<permanents> target player/opponent controls don't untap during their next untap step."
//!
//! Exhaustion: "Creatures and lands target opponent controls don't untap during their next untap
//! step." Rulings: "The creatures and lands are only prevented from untapping during the targeted
//! player's next untap step." (2004-10-04) and "This includes those which entered the battlefield
//! after Exhaustion resolved." (2009-10-01)
//!
//! CR 502.3: effects can keep permanents from untapping. CR 611.2c: this one modifies the rules of
//! the game, so it reaches permanents it did not affect when it began. CR 608.2h: the player it
//! names is fixed as it resolves. CR 611.2a + CR 502.3 + CR 614.10a: it applies during that
//! player's first untap step that isn't skipped and is retired after the untap action.
//!
//! Blinding Beam targets only the player whose untap step it is: "The second mode affects all
//! creatures during the player's next untap step, including creatures controlled by other players
//! (who may have untapped because of Seedborn Muse, for example) and creatures that weren't on the
//! battlefield when Blinding Beam resolved." (2013-06-07)

use engine::ai_support::legal_actions_full;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::player_has_shroud;
use engine::types::ability::{Duration, PlayerScope};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{ResolvedContinuousEffectEdit, ResolvedRulesCommand};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const EXHAUSTION: &str =
    "Creatures and lands target opponent controls don't untap during their next untap step.";
const MANA_VAPORS: &str = "Lands target player controls don't untap during their next untap step.";
const MISSTEP: &str =
    "Creatures target player controls don't untap during that player's next untap step.";
const ICEBREAKER_KRAKEN: &str = "Affinity for snow lands (This spell costs {1} less to cast for each snow land you control.)\n\
     When this creature enters, artifacts and creatures target opponent controls don't untap during that player's next untap step.\n\
     Return three snow lands you control to their owner's hand: Return this creature to its owner's hand.";
const BONTUS_LAST_RECKONING: &str =
    "Destroy all creatures. Lands you control don't untap during your next untap step.";
const BLINDING_BEAM: &str = "Choose one \u{2014}\n\
     \u{2022} Tap two target creatures.\n\
     \u{2022} Creatures don't untap during target player's next untap step.\n\
     Entwine {1} (Choose both if you pay the entwine cost.)";
const SEEDBORN_MUSE: &str =
    "Untap all permanents you control during each other player's untap step.";

struct Board {
    creature: ObjectId,
    land: ObjectId,
    artifact: ObjectId,
}

fn board(scenario: &mut GameScenario, players: u8) -> Vec<Board> {
    scenario.at_phase(Phase::PreCombatMain);
    (0..players)
        .map(PlayerId)
        .map(|player| {
            for _ in 0..8 {
                scenario.add_card_to_library_top(player, "Forest");
            }
            Board {
                creature: scenario.add_creature(player, "Grizzly Bears", 2, 2).id(),
                land: scenario.add_basic_land(player, ManaColor::Green),
                artifact: scenario
                    .add_artifact_from_oracle(player, "Sol Ring", "{T}: Add {C}{C}.")
                    .id(),
            }
        })
        .collect()
}

fn to_hand(scenario: &mut GameScenario, name: &str, cost: &str, oracle: &str) -> ObjectId {
    let blue = ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]);
    let black = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
    let mut pool = vec![blue; 16];
    pool.extend(vec![black; 4]);
    scenario.with_mana_pool(P0, pool);
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn tap_everything(runner: &mut GameRunner) {
    for id in runner.state().battlefield.clone() {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
}

/// Plays on, with no attacks, to the next upkeep of `player`: no one has priority in the untap
/// step before it (CR 502.4).
fn to_next_upkeep_of(runner: &mut GameRunner, player: PlayerId) {
    let start = runner.state().turn_number;
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > start
            && state.active_player == player
            && state.phase == Phase::Upkeep
        {
            return;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            // CR 805.6a: teammates perform their draws in the order their team chooses.
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                let player = candidates[0];
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player })
                    .unwrap();
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never reached {player:?}'s upkeep");
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

/// (creature, land, artifact)
fn tapped_board(runner: &GameRunner, board: &Board) -> (bool, bool, bool) {
    (
        tapped(runner, board.creature),
        tapped(runner, board.land),
        tapped(runner, board.artifact),
    )
}

#[test]
fn exhaustion_holds_creatures_and_lands_for_exactly_one_untap_step() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();

    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, false));
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[0]), (false, false, false));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
}

#[test]
fn mana_vapors_holds_only_lands() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Mana Vapors", "{1}{U}", MANA_VAPORS);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, true, false));
}

#[test]
fn misstep_on_yourself_holds_your_creatures() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Misstep", "{1}{U}", MISSTEP);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P0).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[0]), (true, false, false));
}

#[test]
fn icebreaker_kraken_holds_artifacts_and_creatures() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let kraken = scenario
        .add_creature_to_hand_from_oracle(P0, "Icebreaker Kraken", 8, 8, ICEBREAKER_KRAKEN)
        .with_mana_cost(parse_mtgjson_mana_cost("{10}{U}{U}"))
        .id();
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(kraken).target_player(P1).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, false, true));
}

/// The committed card fixture carries the same deadline as a fresh parse: P0's extra turn does not
/// end the effect, and P1's artifact untaps one turn later.
#[test]
fn icebreaker_kraken_from_the_fixture_outlasts_the_casters_extra_turn() {
    let db = shared_card_db().expect("committed card fixtures");
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let walk = to_hand(
        &mut scenario,
        "Time Walk",
        "{1}{U}",
        "Take an extra turn after this one.",
    );
    let kraken = scenario.add_real_card(P0, "Icebreaker Kraken", Zone::Hand, db);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(kraken).target_player(P1).resolve();
    runner.cast(walk).resolve();
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, true));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, false, true));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
}

#[test]
fn bontus_last_reckoning_holds_your_lands() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(
        &mut scenario,
        "Bontu's Last Reckoning",
        "{1}{B}{B}",
        BONTUS_LAST_RECKONING,
    );
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, boards[1].land));
    to_next_upkeep_of(&mut runner, P0);
    assert!(tapped(&runner, boards[0].land));
    assert!(!tapped(&runner, boards[0].artifact));
    to_next_upkeep_of(&mut runner, P0);
    assert!(!tapped(&runner, boards[0].land));
}

/// CR 500.7: the caster's extra turn comes first, and its untap step isn't the target's.
#[test]
fn exhaustion_outlasts_the_casters_extra_turn() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let walk = to_hand(
        &mut scenario,
        "Time Walk",
        "{1}{U}",
        "Take an extra turn after this one.",
    );
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();
    runner.cast(walk).resolve();
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[0]), (false, false, false));
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, true));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, false));
}

/// CR 614.10a: the "next" untap step is the first one that isn't skipped.
#[test]
fn exhaustion_waits_for_an_untap_step_that_is_not_skipped() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let avizoa = scenario
        .add_creature_from_oracle(
            P1,
            "Avizoa",
            2,
            2,
            "Flying\n{0}: This creature gets +2/+2 until end of turn. You skip your next untap step. Activate only once each turn.",
        )
        .id();
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();
    runner.act(GameAction::PassPriority).unwrap();
    runner.activate(avizoa, 0).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, true));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, true, false));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
}

#[test]
fn exhaustion_holds_a_land_that_entered_later() {
    let mut scenario = GameScenario::new();
    board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let wilds = scenario
        .add_land_from_oracle(
            P1,
            "Evolving Wilds",
            "{T}, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.",
        )
        .id();
    scenario
        .add_land_to_library_top(P1, "Island")
        .with_subtypes(vec!["Island"])
        .as_basic();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).resolve();
    let before = runner.state().battlefield.clone();
    runner.act(GameAction::PassPriority).unwrap();
    runner.activate(wilds, 0).search_first_legal().resolve();
    let fetched = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| !before.contains(id))
        .expect("Evolving Wilds puts a land onto the battlefield");
    assert!(tapped(&runner, fetched));
    to_next_upkeep_of(&mut runner, P1);
    assert!(tapped(&runner, fetched));
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, fetched));
}

/// CR 611.2c: the set follows control. A creature taken from the target untaps in its new
/// controller's untap step, here in an extra turn (CR 500.7) while the effect still lasts.
#[test]
fn exhaustion_lets_go_of_a_creature_the_target_no_longer_controls() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let magic = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Control Magic", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .id();
    let walk = to_hand(
        &mut scenario,
        "Time Walk",
        "{1}{U}",
        "Take an extra turn after this one.",
    );
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();
    runner
        .cast(magic)
        .target_object(boards[1].creature)
        .resolve();
    assert_eq!(runner.state().objects[&boards[1].creature].controller, P0);
    runner.cast(walk).resolve();
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, true, true));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, true, false));
}

#[test]
fn exhaustion_holds_a_creature_the_target_gained_later() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let donate = to_hand(
        &mut scenario,
        "Donate",
        "{2}{U}",
        "Target player gains control of target permanent you control.",
    );
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P1).resolve();
    runner
        .cast(donate)
        .target_player(P1)
        .target_object(boards[0].creature)
        .resolve();
    assert_eq!(runner.state().objects[&boards[0].creature].controller, P1);
    to_next_upkeep_of(&mut runner, P1);
    assert!(tapped(&runner, boards[0].creature));
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, boards[0].creature));
}

#[test]
fn exhaustion_in_a_three_player_game_holds_only_the_target() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let boards = board(&mut scenario, 3);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P2).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (true, true, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (false, false, false));
}

/// CR 800.4a ends only control effects when a player leaves; this duration names the target.
#[test]
fn exhaustion_outlives_its_caster() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let boards = board(&mut scenario, 3);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P2).resolve();
    runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
    assert_eq!(tapped_board(&runner, &boards[2]), (true, true, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (false, false, false));
}

/// CR 805.4: teammates share the untap step, but only the targeted one is held.
#[test]
fn exhaustion_holds_one_teammate_in_a_shared_untap_step() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let boards = board(&mut scenario, 4);
    let spell = to_hand(&mut scenario, "Exhaustion", "{2}{U}", EXHAUSTION);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(spell).target_player(P3).resolve();
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (false, false, false));
    assert_eq!(tapped_board(&runner, &boards[3]), (true, true, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[3]), (false, false, false));
}

fn blinding_beam(scenario: &mut GameScenario) -> ObjectId {
    let blue = ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]);
    let white = ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![blue.clone(), blue.clone(), blue, white]);
    scenario
        .add_spell_to_hand_from_oracle(P0, "Blinding Beam", true, BLINDING_BEAM)
        .from_oracle_text_with_keywords(&["Entwine"], BLINDING_BEAM)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id()
}

/// CR 502.3 + CR 611.2a: P1's untap step comes first and isn't the targeted player's.
#[test]
fn blinding_beam_holds_creatures_only_in_the_targets_untap_step() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let boards = board(&mut scenario, 3);
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(beam).modes(&[1]).target_player(P2).resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (true, false, false));
    to_next_upkeep_of(&mut runner, P0);
    assert_eq!(tapped_board(&runner, &boards[0]), (false, false, false));
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (false, false, false));
}

/// CR 800.4m: a hold lasting until the departed target's untap step ends when that turn would have
/// begun, not at once and not never.
#[test]
fn blinding_beams_hold_ends_where_its_departed_targets_turn_would_begin() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    board(&mut scenario, 3);
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(beam).modes(&[1]).target_player(P1).resolve();
    let holds = |runner: &GameRunner| {
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .filter(|effect| effect.source_id == beam)
            .cloned()
            .collect::<Vec<_>>()
    };
    let hold = holds(&runner);
    assert_eq!(hold.len(), 1);
    assert_eq!(
        hold[0].duration,
        Duration::UntilNextStepOf {
            step: Phase::Untap,
            player: PlayerScope::SpecificPlayer { id: P1 },
        }
    );

    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(holds(&runner), hold);

    // The journal starts afresh at each turn boundary, so it holds only what ended there or since.
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(holds(&runner), []);
    let retired = runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ContinuousEffect(edit)) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Retire(retire) => Some(retire.effects.clone()),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .filter(|effect| effect.source_id == beam)
        .collect::<Vec<_>>();
    assert_eq!(retired, hold);
}

/// CR 611.2c: the ruling's two cases, on creatures P0 controls in P1's untap step.
#[test]
fn blinding_beam_holds_creatures_seedborn_muse_would_untap() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let muse = scenario
        .add_creature_from_oracle(P0, "Seedborn Muse", 2, 4, SEEDBORN_MUSE)
        .id();
    let late = scenario
        .add_creature_to_hand_from_oracle(P0, "Memnite", 1, 1, "")
        .id();
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(beam).modes(&[1]).target_player(P1).resolve();
    runner.cast(late).resolve();
    tap_everything(&mut runner);
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[0]), (true, false, false));
    assert!(tapped(&runner, muse));
    assert!(tapped(&runner, late));
    to_next_upkeep_of(&mut runner, P0);
    assert!(!tapped(&runner, late));
}

/// `player` has priority and taps `land` for mana.
fn tap_for_mana(runner: &mut GameRunner, player: PlayerId, land: ObjectId) {
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
    let (_, _, grouped) = legal_actions_full(runner.state());
    let selection = grouped[&land]
        .iter()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
            _ => None,
        })
        .expect("the land taps for mana");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(tapped(runner, land));
}

/// CR 502.3: "during your next untap step" says nothing about another player's untap step. Seedborn
/// Muse untaps the land in P1's, and the same hold still keeps it tapped in P0's own.
#[test]
fn bontus_last_reckoning_lets_seedborn_muse_untap_your_lands() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let spell = to_hand(
        &mut scenario,
        "Bontu's Last Reckoning",
        "{1}{B}{B}",
        BONTUS_LAST_RECKONING,
    );
    let muse = scenario
        .add_creature_to_hand_from_oracle(P0, "Seedborn Muse", 2, 4, SEEDBORN_MUSE)
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    runner.cast(muse).resolve();
    tap_everything(&mut runner);
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, boards[0].land));
    runner.act(GameAction::PassPriority).unwrap();
    tap_for_mana(&mut runner, P0, boards[0].land);
    to_next_upkeep_of(&mut runner, P0);
    assert!(tapped(&runner, boards[0].land));
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, boards[0].land));
}

/// CR 608.2b: with the creatures still legal the spell resolves, but an illegal player names no
/// untap step, so nothing is held.
#[test]
fn entwined_blinding_beam_holds_nothing_once_its_player_is_an_illegal_target() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let other = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let db = shared_card_db().expect("committed card fixtures");
    let gilded_light = scenario.add_real_card(P1, "Gilded Light", Zone::Hand, db);
    let white = ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![white; 2]);
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(beam)
        .modes(&[0, 1])
        .target_object(boards[1].creature)
        .target_object(other)
        .target_player(P1)
        .commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(gilded_light).commit();
    assert_eq!(runner.state().players[1].mana_pool.total(), 0);
    assert_eq!(runner.state().stack.len(), 2);
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, beam);
    assert!(player_has_shroud(runner.state(), P1));
    assert!(!tapped(&runner, boards[1].creature) && !tapped(&runner, other));
    runner.pass_both_players();
    assert!(runner.state().stack.is_empty());
    assert!(tapped(&runner, boards[1].creature) && tapped(&runner, other));
    to_next_upkeep_of(&mut runner, P1);
    assert!(!tapped(&runner, boards[1].creature) && !tapped(&runner, other));
}

/// CR 502.3: P1 chooses under Smoke as usual, between creatures the hold doesn't reach yet. In P2's
/// untap step both of P2's creatures are held, so Smoke has nothing to ask.
#[test]
fn blinding_beam_leaves_smoke_a_choice_only_before_the_targets_untap_step() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let boards = board(&mut scenario, 3);
    let [other_1, other_2] =
        [P1, P2].map(|player| scenario.add_creature(player, "Grizzly Bears", 2, 2).id());
    scenario.add_enchantment_from_oracle(
        P0,
        "Smoke",
        "Players can't untap more than one creature during their untap steps.",
    );
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    tap_everything(&mut runner);
    runner.cast(beam).modes(&[1]).target_player(P2).resolve();
    while runner.state().active_player == P0 {
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            _ => {
                runner.pass_holding_team().unwrap();
            }
        }
    }
    let WaitingFor::ChooseUntapSubset { player, group, .. } = &runner.state().waiting_for else {
        panic!(
            "expected Smoke's choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(*group, [boards[1].creature, other_1]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![other_1],
        })
        .unwrap();
    assert!(tapped(&runner, boards[1].creature) && !tapped(&runner, other_1));

    // `to_next_upkeep_of` panics at any prompt in the untap step.
    to_next_upkeep_of(&mut runner, P2);
    assert_eq!(tapped_board(&runner, &boards[2]), (true, false, false));
    assert!(tapped(&runner, other_2));
}

/// CR 702.42a: both modes, each with its own targets.
#[test]
fn entwined_blinding_beam_taps_two_creatures_and_holds_them() {
    let mut scenario = GameScenario::new();
    let boards = board(&mut scenario, 2);
    let other = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let beam = blinding_beam(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(beam)
        .modes(&[0, 1])
        .target_object(boards[1].creature)
        .target_object(other)
        .target_player(P1)
        .resolve();
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (true, false, false));
    assert!(tapped(&runner, other));
    to_next_upkeep_of(&mut runner, P1);
    assert_eq!(tapped_board(&runner, &boards[1]), (false, false, false));
}
