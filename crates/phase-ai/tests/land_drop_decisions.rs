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

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Label {
    Fix,
    Control,
    Guard,
}
use Label::*;
struct Row {
    name: &'static str,
    board: &'static [&'static str],
    lands: &'static [&'static str],
    spells: &'static [&'static str],
    label: Label,
    best: &'static [&'static str],
}
impl Row {
    fn seats(&self) -> u8 {
        if matches!(
            self.name,
            "bell" | "living" | "ape" | "armor" | "bolt" | "ginger"
        ) {
            2
        } else {
            4
        }
    }
    /// A hand land whose entry the change doesn't forecast. It keeps the
    /// ordinary draw, so these rows judge only the other lands.
    fn unranked(&self) -> &'static [&'static str] {
        if self.name == "partial_cast" {
            &["Blood Crypt"]
        } else {
            &[]
        }
    }
}

// This table is also compiled on the base checkout. Keep it independent of
// the forecast API and of private sweep state.
macro_rules! rows {
    ($( $test:ident: $board:expr, $lands:expr, $spells:expr, $label:ident, $best:expr; )*) => {
        const ROWS: &[Row] = &[$(Row {
            name: stringify!($test),
            board: $board,
            lands: $lands,
            spells: $spells,
            label: $label, best: $best,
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
            println!("| Position | Hand | Seed | Issued | Scores descending | Choice | First applied land and outcome | Label | Land / non-land / inferior | Judged better land |\n|---|---|---|---|---|---|---|---|---|---|");
            for row in ROWS {
                run(row, true);
            }
        }
    }
}

rows! {
    cobra: &["Forest", "Forest", "Lotus Cobra"], &["Forest", "Simic Guildgate"], &["Cultivate"], Fix, &["Simic Guildgate"];
    r1: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate"], Fix, &["Rain-Slicked Copse"];
    r1b: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate", "Night's Whisper"], Fix, &["Spire Garden"];
    r2: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent"], Fix, &["Temple of Enlightenment"];
    r2b: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent", "Ponder"], Fix, &["Island"];
    r3: &["Mountain"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Fix, &["Restless Ridgeline"];
    r3b: &["Mountain", "Forest"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Fix, &["Forest"];
    r4: &[], &["Island", "Island", "Radiant Summit"], &["Arcane Signet"], Fix, &["Radiant Summit"];
    r5: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth"], Fix, &["Oran-Rief, the Vastwood"];
    r5b: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth", "Ponder"], Fix, &["Island"];
    r6: &[], &["Forest", "Mosswort Bridge"], &["Cultivate"], Fix, &["Mosswort Bridge"];
    r6b: &[], &["Forest", "Mosswort Bridge"], &["Cultivate", "Llanowar Elves"], Control, &["Forest"];
    r7: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate"], Fix, &["Clifftop Retreat"];
    r7b: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate", "Arcane Signet"], Control, &["Command Beacon"];
    r8: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek"], Fix, &["Temple of Plenty"];
    r8b: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek", "Sol Ring"], Control, &["Animal Sanctuary"];
    r9: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector"], Fix, &["Tranquil Cove"];
    r9b: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector", "Rampant Growth"], Control, &["Exotic Orchard"];
    r10: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage"], Fix, &["Barren Moor"];
    r10b: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage", "Adanto Vanguard"], Control, &["Plains"];
    r11: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal"], Fix, &["Thriving Bluff"];
    r11b: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal", "Adanto Vanguard"], Control, &["Mountain"];
    r12: &["Forest", "Forest", "Forest", "Karplusan Forest"], &["Terramorphic Expanse", "Forest"], &["Unnatural Growth"], Fix, &["Forest"];
    r13: &["Swamp", "Forest", "Island"], &["Thriving Grove", "Undergrowth Stadium"], &["Corpsejack Menace"], Control, &["Undergrowth Stadium"];
    r14: &["Swamp", "Swamp", "Forest", "Forest", "Forest"], &["Evolving Wilds", "Swamp"], &["Massacre Wurm"], Control, &["Swamp"];
    r15: &["Plains"], &["Plains", "Prairie Stream"], &["Aethergeode Miner"], Control, &["Plains"];
    r16: &["Island"], &["Academy Ruins", "Forest"], &["Growth Spiral"], Fix, &["Forest"];
    r18: &["Island", "Mountain"], &["Swamp", "Forest"], &["Animar, Soul of Elements"], Control, &["Forest"];
    r20: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &["Iron Monger, Sadistic Tycoon"], Control, &["Island"];
    r20b: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &[], Fix, &["Island"];
    r21: &["Forest", "Plains"], &["Evolving Wilds", "Forest"], &["M'Baku, Jabari Chieftain"], Control, &["Forest"];
    r22: &["Forest", "Forest", "Island"], &["Zanarkand, Ancient Metropolis", "Temple of Enlightenment"], &["Adanto Vanguard"], Fix, &["Temple of Enlightenment"];
    r23: &["Plains", "Plains", "Island"], &["Seachrome Coast", "Cascade Bluffs"], &["Skyclave Apparition"], Control, &["Cascade Bluffs"];
    r24: &["Mountain", "Mountain"], &["Treasure Vault", "Foreboding Ruins", "Swamp"], &["Read the Bones"], Fix, &["Foreboding Ruins"];
    r25: &["Mountain", "Mountain", "Mountain"], &["Swamp", "Foreboding Ruins"], &["Goldspan Dragon"], Fix, &["Foreboding Ruins"];
    r26: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], Control, &["Foreboding Ruins"];
    r26b: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], Fix, &["Foreboding Ruins"];
    r27: &["Plains", "Plains"], &["Castle Vantress", "Sea of Clouds"], &["Mindwhisker"], Control, &["Sea of Clouds"];
    r28: &["Plains", "Forest"], &["Plains", "Razorverge Thicket"], &["Massacre Wurm"], Fix, &["Razorverge Thicket"];
    s17: &["Blood Crypt"], &["Strip Mine", "Llanowar Wastes"], &["Rampant Growth"], Control, &["Llanowar Wastes"];
    r4b: &["Island";2], &["Island","Island","Radiant Summit"], &["Arcane Signet"], Control, &[];
    r15b: &["Plains";2], &["Plains","Prairie Stream"], &["Aethergeode Miner"], Control, &[];
    r18b: &["Island","Mountain"], &["Swamp","Forest"], &[], Control, &[];
    r24b: &["Mountain";2], &["Treasure Vault","Foreboding Ruins","Swamp","Mountain"], &["Read the Bones"], Fix, &["Foreboding Ruins", "Swamp"];
    r28b: &["Plains"], &["Plains","Razorverge Thicket"], &["Massacre Wurm"], Control, &[];
    divination: &["Island"], &["Island","Dimir Guildgate"], &["Divination"], Fix, &["Dimir Guildgate"];
    exploration_last: &["Forest", "Exploration"], &["Forest", "Simic Guildgate"], &[], Fix, &["Simic Guildgate"];
    arch_control: &["Island"; 8], &["Arch of Orazca", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    bell: &["Kormus Bell", "Mass Hysteria"], &["Swamp", "Dimir Guildgate"], &[], Control, &["Swamp"];
    living: &["Island", "Island", "Living Lands"], &["Forest", "Dimir Guildgate"], &[], Control, &["Forest"];
    ape: &["Mountain", "Kird Ape"], &["Forest", "Dimir Guildgate"], &[], Control, &["Forest"];
    rift_win: &["Forest"; 2], &["Blackcleave Cliffs", "Island"], &["Rift Bolt"], Fix, &["Blackcleave Cliffs"];
    ginger: &["Forest", "Forest"], &["Ancient Tomb", "Seachrome Coast", "Forest"], &["Gingerbrute", "Gingerbrute"], Control, &["Ancient Tomb"];
    hussar: &["Island", "Island"], &["Plains", "Darkslick Shores"], &["Court Hussar"], Fix, &["Plains"];
    exploration_control: &["Forest"], &["Forest", "Forest", "Simic Guildgate"], &["Cultivate"], Fix, &["Simic Guildgate"];
    own_ability: &[], &["Island", "Evolving Wilds"], &["Ponder"], Fix, &["Island"];
    two_castable: &["Forest", "Forest"], &["Forest", "Island"], &["Rampant Growth", "Divination"], Fix, &["Island"];
    plot: &["Mountain"], &["Mountain","Dimir Guildgate"], &["Slickshot Show-Off"], Control, &["Mountain"];
    bolt: &["Island"], &["Mountain","Forest"], &["Lightning Bolt","Rampant Growth"], Control, &["Mountain"];
    prairie: &["Plains"], &["Prairie Stream","Island"], &[], Fix, &["Island"];
    bridge: &[], &["Mistvault Bridge","Island"], &[], Fix, &["Mistvault Bridge"];
    tome: &["Island", "Island", "Island", "Jayemdae Tome"], &["Island", "Dimir Guildgate"], &[], Fix, &["Island"];
    armor: &[], &["Forest", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    tapped_guard: &["Island"], &["Island", "Dimir Guildgate"], &["Ponder"], Guard, &[];
    tapped_free: &["Island"], &["Island", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    partial_cast: &[], &["Island", "Dimir Guildgate", "Blood Crypt"], &["Ponder"], Fix, &["Island"];
    five_real: &[], &["Island","Island","Island","Island","Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
}

fn position(row: &Row, reverse: bool) -> (GameState, Vec<ObjectId>, Vec<ObjectId>) {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    let db = DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap());
    let seats = row.seats();
    let mut s = GameScenario::new_n_player(seats, 42);
    s.at_phase(Phase::PreCombatMain);
    for n in 0..seats {
        let p = PlayerId(n);
        s.with_life(
            p,
            match (n, row.name) {
                (1, "bell") => 1,
                (1, "ginger" | "ape") => 2,
                (1, "bolt") => 3,
                (0, "r12") => 1,
                (_, "bell" | "living" | "armor" | "ginger" | "ape") => 20,
                _ => 40,
            },
        );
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
    let armor = (row.name == "armor").then(|| {
        use engine::types::mana::{ManaType, ManaUnit};
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 3],
        );
        s.add_real_card(P0, "Blanchwood Armor", Zone::Hand, db)
    });
    let mut r = s.build();
    if let Some(armor) = armor {
        let creature = r.state().library_of(P1)[0];
        engine::game::morph::manifest(r.state_mut(), P1, &mut vec![]).unwrap();
        r.cast(armor).target_object(creature).resolve();
        let state = r.state();
        assert!(state.stack.is_empty());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(state.objects[&armor].zone, Zone::Battlefield);
        assert!(state.objects[&creature].attachments.contains(&armor));
    }
    if row.name == "s17" {
        // Set up a pre-existing shock land without a new as-enters payment.
        engine::game::zones::move_to_zone(r.state_mut(), board[0], Zone::Battlefield, &mut vec![]);
    }
    if row.name == "exploration_last" {
        r.state_mut().players[0].lands_played_this_turn = 1;
        r.state_mut().lands_played_this_turn = 1;
    }
    for id in board {
        let o = r.state_mut().objects.get_mut(&id).unwrap();
        assert_eq!(o.zone, Zone::Battlefield);
        o.tapped = matches!(row.name, "arch_control" | "rift_win" | "ginger")
            || row.name == "r23" && o.name == "Island";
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
    let seats = row.seats();
    let config =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, seats).into_measurement(42);
    let mut results = Vec::new();
    for reverse in [false, true] {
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
        if matches!(row.name, "tapped_guard" | "tapped_free") {
            assert_eq!(issued.iter().any(cast), row.label == Guard);
        }
        let mut scores = score_candidates(&s, P0, &config);
        let ordinary = (row.label == Guard || !row.unranked().is_empty()).then(|| {
            let mut stable = scores.clone();
            stable.sort_by(|a, b| a.0.cmp_stable(&b.0));
            stable
        });
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut counts = [0usize; 3];
        let mut below_max = 0;
        let mut ranked_picks = 0;
        let ranked = |a: &GameAction| {
            land(a).filter(|id| !row.unranked().contains(&s.objects[id].name.as_str()))
        };
        let best_score = scores
            .iter()
            .find(|(a, _)| ranked(a).is_some())
            .map(|(_, v)| *v);
        if row.label == Control && row.best.is_empty() {
            let mut tied = scores.iter().filter(|(a, _)| ranked(a).is_some());
            assert!(
                tied.all(|(_, v)| Some(*v) == best_score),
                "{} {scores:?}",
                row.name
            );
        }
        let max_is_inferior = scores.iter().any(|(a, v)| {
            Some(*v) == best_score
                && ranked(a).is_some_and(|id| {
                    !row.best.is_empty() && !row.best.contains(&s.objects[&id].name.as_str())
                })
        });
        if !report {
            if row.name == "r24b" {
                assert!(issued.len() > 4);
                assert_eq!(scores.len(), 4, "{scores:?}");
            } else if issued.len() <= 4 {
                assert!(
                    issued.iter().all(|a| scores.iter().any(|(b, _)| a == b)),
                    "{} {issued:?} {scores:?}",
                    row.name
                );
            }
        }
        for seed in 0..64 {
            let mut rng = SmallRng::seed_from_u64(seed);
            let choice = choose_action(&s, P0, &config, &mut rng).unwrap();
            if let Some(stable) = &ordinary {
                let expected = phase_ai::search::select_safe_action_from_scores(
                    &s,
                    stable,
                    config.temperature,
                    &mut SmallRng::seed_from_u64(seed),
                );
                let drawn = expected.expect("ordinary draw");
                if row.label == Guard || ranked(&drawn).is_none() {
                    // Anything but a ranked land keeps the ordinary draw.
                    assert_eq!(choice, drawn, "{} {reverse} {seed}", row.name);
                } else {
                    assert!(ranked(&choice).is_some(), "{} {reverse} {seed}", row.name);
                }
            }
            let selected = land(&choice);
            let inferior = ranked(&choice).is_some_and(|id| {
                !row.best.is_empty() && !row.best.contains(&s.objects[&id].name.as_str())
            });
            counts[usize::from(selected.is_none())] += 1;
            counts[2] += usize::from(inferior);
            ranked_picks += usize::from(ranked(&choice).is_some());
            if ranked(&choice).is_some()
                && !scores
                    .iter()
                    .any(|(a, v)| a == &choice && Some(*v) == best_score)
            {
                below_max += 1;
            }
            if report {
                let mut plays = vec![];
                let mut casts = vec![];
                let mut runner = GameRunner::from_state(s.clone());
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
                let spent = runner.state().players[0].lands_played_this_turn;
                assert_eq!(spent, runner.state().lands_played_this_turn);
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
                let better = match row.label {
                    Guard => "ordinary selection".to_owned(),
                    Control if row.best.is_empty() => "tie".to_owned(),
                    Fix | Control => row.best.join(" or "),
                };
                println!("| {} {:?} {board:?} life {} | {hand:?} | {seed} | {issued:?} | beam {scores:?} absent {absent:?} | {choice:?} | {outcome:?} spent {spent} placed by effect {placed:?} casts {cast_names:?} | {:?} | {} / {} / {} | {better} |", row.name,s.phase,s.players[0].life,row.label,usize::from(selected.is_some()),usize::from(selected.is_none()),usize::from(inferior));
            }
        }
        eprintln!("ROW {} reverse={reverse} {:?} counts={counts:?} below_max={below_max} scores={scores:?}",row.name,row.label);
        results.push((counts, ranked_picks, below_max, max_is_inferior, scores));
    }
    if !report && row.label != Guard {
        for ([_, _, inferior], lands, below_max, max_is_inferior, scores) in results {
            assert!(!max_is_inferior, "{} inferior maximum {scores:?}", row.name);
            assert_eq!(inferior, 0, "{} {scores:?}", row.name);
            assert_eq!(below_max, 0, "{} {scores:?}", row.name);
            assert!(lands > 0, "{}", row.name);
            if row.label == Fix {
                assert!(lands >= 16, "{} {lands}", row.name);
            }
        }
    }
}
