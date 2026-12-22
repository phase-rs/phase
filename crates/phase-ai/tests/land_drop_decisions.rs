use engine::ai_support::candidate_actions;
use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::search::{choose_action, score_candidates};
use rand::{rngs::SmallRng, SeedableRng};

use engine::types::{
    game_state::{GameState, WaitingFor},
    identifiers::ObjectId,
};
use std::sync::OnceLock;

#[derive(Debug, Copy, Clone)]
enum Criterion {
    Strict(&'static str),
    Hold,
    Either,
    Pass,
    RetainCast,
    Unranked,
}
use Criterion::*;
struct Row {
    name: &'static str,
    board: &'static [&'static str],
    lands: &'static [&'static str],
    spells: &'static [&'static str],
    criterion: Criterion,
}
// This table is also compiled on the base checkout. Keep it independent of
// the forecast API and of private gate decisions.
macro_rules! rows {
    ($( $test:ident: $board:expr, $lands:expr, $spells:expr, $criterion:expr; )*) => {
        const ROWS: &[Row] = &[$(Row {
            name: stringify!($test),
            board: $board,
            lands: $lands,
            spells: $spells,
            criterion: $criterion,
        }),*];

        $(
            #[test]
            fn $test() {
                run(ROWS.iter().find(|r| r.name == stringify!($test)).unwrap(), false);
            }
        )*

        #[test]
        #[ignore = "Markdown for the paired decision report"]
        fn report_land_decisions() {
            println!("| Position | Hand | Seed | Issued | Scores descending | Choice | First applied land and outcome | Criterion | Result | Better move |\n|---|---|---|---|---|---|---|---|---|---|");
            for row in ROWS {
                run(row, true);
            }
        }
    }
}

rows! {
    r1: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate"], Strict("Rain-Slicked Copse");
    r1b: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate", "Night's Whisper"], Strict("Spire Garden");
    r2: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent"], Unranked;
    r2b: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent", "Ponder"], Unranked;
    r3: &["Mountain"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Strict("Restless Ridgeline");
    r3b: &["Mountain", "Forest"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Strict("Forest");
    r4: &[], &["Island", "Island", "Radiant Summit"], &["Arcane Signet"], Strict("Radiant Summit");
    r5: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth"], Strict("Oran-Rief, the Vastwood");
    r5b: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth", "Ponder"], Strict("Island");
    r6: &[], &["Forest", "Mosswort Bridge"], &["Cultivate"], Unranked;
    r6b: &[], &["Forest", "Mosswort Bridge"], &["Cultivate", "Llanowar Elves"], Unranked;
    r7: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate"], Strict("Clifftop Retreat");
    r7b: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate", "Arcane Signet"], Strict("Command Beacon");
    r8: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek"], Unranked;
    r8b: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek", "Sol Ring"], Unranked;
    r9: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector"], Unranked;
    r9b: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector", "Rampant Growth"], Unranked;
    r10: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage"], Strict("Barren Moor");
    r10b: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage", "Adanto Vanguard"], Strict("Plains");
    r11: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal"], Strict("Thriving Bluff");
    r11b: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal", "Adanto Vanguard"], Strict("Mountain");
    r12: &["Forest", "Forest", "Forest", "Karplusan Forest"], &["Terramorphic Expanse", "Forest"], &["Unnatural Growth"], Strict("Forest");
    r13: &["Swamp", "Forest", "Island"], &["Thriving Grove", "Undergrowth Stadium"], &["Corpsejack Menace"], Strict("Undergrowth Stadium");
    r14: &["Swamp", "Swamp", "Forest", "Forest", "Forest"], &["Evolving Wilds", "Swamp"], &["Massacre Wurm"], Strict("Swamp");
    r15: &["Plains"], &["Plains", "Prairie Stream"], &["Aethergeode Miner"], Strict("Plains");
    r16: &["Island"], &["Academy Ruins", "Forest"], &["Growth Spiral"], Strict("Forest");
    r18: &["Island", "Mountain"], &["Swamp", "Forest"], &["Animar, Soul of Elements"], Strict("Forest");
    r20: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &["Iron Monger, Sadistic Tycoon"], Strict("Island");
    r20b: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &[], Strict("Island");
    r21: &["Forest", "Plains"], &["Evolving Wilds", "Forest"], &["M'Baku, Jabari Chieftain"], Strict("Forest");
    r22: &["Forest", "Forest", "Island"], &["Zanarkand, Ancient Metropolis", "Temple of Enlightenment"], &["Adanto Vanguard"], Unranked;
    r23: &["Plains", "Plains", "Island"], &["Seachrome Coast", "Cascade Bluffs"], &["Skyclave Apparition"], Strict("Cascade Bluffs");
    r23b: &["Plains", "Plains", "Island"], &["Seachrome Coast", "Cascade Bluffs"], &["Skyclave Apparition"], Strict("Cascade Bluffs");
    r24: &["Mountain", "Mountain"], &["Treasure Vault", "Foreboding Ruins", "Swamp"], &["Read the Bones"], Strict("Foreboding Ruins");
    r25: &["Mountain", "Mountain", "Mountain"], &["Swamp", "Foreboding Ruins"], &["Goldspan Dragon"], Strict("Foreboding Ruins");
    r26: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], Strict("Foreboding Ruins");
    r26b: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], Strict("Foreboding Ruins");
    r27: &["Plains", "Plains"], &["Castle Vantress", "Sea of Clouds"], &["Mindwhisker"], Strict("Sea of Clouds");
    r28: &["Plains", "Forest"], &["Plains", "Razorverge Thicket"], &["Massacre Wurm"], Strict("Razorverge Thicket");
    s17: &["Blood Crypt"], &["Strip Mine", "Llanowar Wastes"], &["Rampant Growth"], Strict("Llanowar Wastes");
    g1: &[], &["Gateway Plaza", "Temple of Enlightenment"], &[], Unranked;
    adventure: &["Forest"; 5], &["Zanarkand, Ancient Metropolis", "Forest"], &[], Strict("Forest");
    // The lone-land shortcut still plays a lone land unless the gate demonstrates a loss.
    g2: &[], &["Gateway Plaza"], &[], Hold;
    g3: &[], &["Simic Growth Chamber"], &[], Hold;
    g4: &[], &["Simic Growth Chamber", "Forest"], &[], Strict("Forest");
    // Controls without admission: both P1 rows pass on every measured seed.
    p1: &["Mountain", "Plains", "Swamp"], &["Island", "Forest"], &[], Either;
    p1_empty: &["Mountain", "Plains", "Swamp"], &[], &[], Pass;
    c1: &["Forest", "Forest"], &["Forest", "Temple of Enlightenment"], &["Lotus Cobra"], Unranked;
    // Controls: single-land shortcut and tied lands retaining the competing cast.
    c1_control: &["Forest", "Forest"], &["Forest"], &["Lotus Cobra"], Strict("Forest");
    c1b: &["Forest", "Forest"], &["Forest", "Forest"], &["Lotus Cobra"], RetainCast;
}

fn position(row: &Row, reverse: bool) -> (GameState, Vec<ObjectId>, Vec<ObjectId>) {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    let db = DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap());
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(if matches!(row.criterion, Either | Pass) {
        Phase::PostCombatMain
    } else {
        Phase::PreCombatMain
    });
    for n in 0..4 {
        let p = PlayerId(n);
        s.with_life(p, if n == 0 && row.name == "r12" { 1 } else { 40 });
        for _ in 0..6 {
            s.add_real_card(p, "Wastes", Zone::Library, db);
        }
    }
    let mut board = vec![];
    for name in row.board {
        board.push(s.add_real_card(
            P0,
            name,
            if row.name == "s17" {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            },
            db,
        ));
    }
    match row.name {
        "r9" | "r9b" => {
            s.add_real_card(P1, "Mountain", Zone::Battlefield, db);
        }
        "r26" => {
            s.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
        }
        _ => {}
    }
    let mut hand = row
        .lands
        .iter()
        .chain(row.spells)
        .copied()
        .collect::<Vec<_>>();
    if reverse {
        hand.reverse();
    }
    let mut ids = hand
        .iter()
        .map(|n| s.add_real_card(P0, n, Zone::Hand, db))
        .collect::<Vec<_>>();
    if reverse {
        ids.reverse();
    }
    let spells = ids.split_off(row.lands.len());
    let mut r = s.build();
    if row.name == "s17" {
        // Set up a pre-existing shock land without a new as-enters payment.
        engine::game::zones::move_to_zone(r.state_mut(), board[0], Zone::Battlefield, &mut vec![]);
    }
    for id in board {
        let o = r.state_mut().objects.get_mut(&id).unwrap();
        assert_eq!(o.zone, Zone::Battlefield);
        o.tapped = row.name == "r23" && o.name == "Island";
    }
    (r.state().clone(), ids, spells)
}

fn land(a: &GameAction) -> Option<ObjectId> {
    match a {
        GameAction::PlayLand { object_id, .. } => Some(*object_id),
        _ => None,
    }
}
fn run(row: &Row, report: bool) {
    let config =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, 4).into_measurement(42);
    let mut failed = [0; 2];
    let mut misses = [0; 2];
    let mut any = [false; 64];
    for (index, reverse) in [false, true].into_iter().enumerate() {
        let (s, ids, spells) = position(row, reverse);
        let issued = candidate_actions(&s)
            .into_iter()
            .map(|c| c.action)
            .collect::<Vec<_>>();
        let mut actual = issued.iter().filter_map(land).collect::<Vec<_>>();
        let mut expected = ids.clone();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "{}", row.name);
        assert!(issued.contains(&GameAction::PassPriority));
        let cast = |a: &GameAction| matches!(a,GameAction::CastSpell{object_id,..} if spells.contains(object_id));
        if matches!(row.name, "c1" | "c1_control" | "c1b") {
            assert!(issued.iter().any(cast));
        }
        // Public scoring is deterministic under this fixed measurement config.
        let mut scores = score_candidates(&s, P0, &config);
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (seed, bad) in any.iter_mut().enumerate() {
            let mut rng = SmallRng::seed_from_u64(seed as u64);
            let choice = choose_action(&s, P0, &config, &mut rng).unwrap();
            // Only applied special actions count. A spell putting a land onto
            // the battlefield cannot satisfy this criterion (CR 305.4).
            let mut plays = vec![];
            let mut casts = vec![];
            let mut runner = GameRunner::from_state(s.clone());
            if report || matches!(row.criterion, Hold | Either) {
                let mut next = choice.clone();
                for _ in 0..256 {
                    let id = land(&next);
                    if let GameAction::CastSpell { object_id, .. } = &next {
                        casts.push(*object_id);
                    }
                    runner.act(next).unwrap();
                    if let Some(id) = id {
                        plays.push(id);
                    }
                    let state = runner.state();
                    if state.turn_number != s.turn_number
                        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
                        || (state.phase == Phase::End
                            && state.stack.is_empty()
                            && matches!(state.waiting_for, WaitingFor::Priority { .. }))
                    {
                        break;
                    }
                    next = if matches!(state.waiting_for,WaitingFor::Priority{player} if player!=P0)
                    {
                        GameAction::PassPriority
                    } else {
                        let owner = state.waiting_for.acting_player().unwrap_or(P0);
                        choose_action(state, owner, &config, &mut rng).expect("turn continuation")
                    };
                }
                assert!(
                    runner.state().phase == Phase::End
                        || runner.state().turn_number != s.turn_number
                        || matches!(runner.state().waiting_for, WaitingFor::GameOver { .. })
                );
            }
            let spent = runner.state().players[0].lands_played_this_turn;
            assert_eq!(spent, runner.state().lands_played_this_turn);
            let ok = match row.criterion {
                Strict(name) => {
                    let id = ids[row.lands.iter().position(|&n| n == name).unwrap()];
                    misses[index] += usize::from(land(&choice) != Some(id));
                    land(&choice) == Some(id) && scores.len() == 1 && scores[0].0 == choice
                }
                Hold => land(&choice).is_none() && plays.is_empty() && spent == 0,
                Either => {
                    land(&choice).is_some_and(|id| ids.contains(&id) && plays == [id]) && spent == 1
                }
                Pass => choice == GameAction::PassPriority,
                RetainCast => scores.iter().any(|(a, _)| cast(a)),
                Unranked => ids
                    .iter()
                    .all(|id| scores.iter().any(|(a, _)| land(a) == Some(*id))),
            };
            if !ok {
                failed[index] += 1;
                *bad = true;
            }
            if report {
                let absent = issued
                    .iter()
                    .filter(|a| !scores.iter().any(|(b, _)| b == *a))
                    .collect::<Vec<_>>();
                let outcome = plays.first().map(|id| {
                    (
                        *id,
                        runner
                            .state()
                            .objects
                            .get(id)
                            .map(|o| (&o.name, o.zone, o.tapped)),
                    )
                });
                // CR 305.4: a hand land that reached the battlefield without an
                // applied land play was put there by an effect, so it is
                // reported apart from `plays`, beside the spells cast this turn.
                let placed = ids
                    .iter()
                    .filter(|id| !plays.contains(id))
                    .filter_map(|id| runner.state().objects.get(id).map(|o| (*id, o)))
                    .filter(|(_, o)| o.zone == Zone::Battlefield)
                    .map(|(id, o)| (id, &o.name, o.tapped))
                    .collect::<Vec<_>>();
                let cast_names = casts
                    .iter()
                    .map(|id| (*id, &s.objects[id].name))
                    .collect::<Vec<_>>();
                let board = s
                    .battlefield
                    .iter()
                    .map(|id| {
                        let o = &s.objects[id];
                        (*id, &o.name, o.controller, o.tapped)
                    })
                    .collect::<Vec<_>>();
                let hand = s.players[0]
                    .hand
                    .iter()
                    .map(|id| (*id, &s.objects[id].name))
                    .collect::<Vec<_>>();
                let better = match row.criterion {
                    Strict(n) => n,
                    Hold => "Hold",
                    Either => "Play either land",
                    Pass => "Pass",
                    RetainCast => "Keep cast available",
                    Unranked => "Not ranked in this PR. Both lands stay selectable.",
                };
                println!(
                    "| {} {:?} {board:?} life {} | {hand:?} | {seed} | {issued:?} | {scores:?} absent {absent:?} | {choice:?} | {outcome:?} spent {spent} placed by effect {placed:?} casts {cast_names:?} | {:?} | {ok} | {better} |",
                    row.name, s.phase, s.players[0].life, row.criterion
                );
            }
        }
    }
    let failures = any.into_iter().filter(|b| *b).count();
    eprintln!(
        "ROW {} failures={failures}/64 orders={failed:?} strict_choice_misses={misses:?}",
        row.name
    );
    if !report {
        assert_eq!(failures, 0, "{} {failed:?}", row.name);
    }
}
