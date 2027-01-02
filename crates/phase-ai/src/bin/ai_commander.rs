//! Sanity-check runner: a commander game (four seats by default) driven
//! entirely by the AI.
//!
//! Loads the first N commander decks from the `--feed` file (default
//! `feeds/mtggoldfish-commander.json`) whose commander resolves in the card
//! database, sets up an N-player commander GameState, and drives every player
//! with the native AI until the game ends (or an action budget is hit).
//! Reports per-turn life totals and the final outcome. `--players N` picks N
//! (default 4) within `FormatConfig::commander()`'s seat range;
//! `--difficulty-pK` overrides seat K's difficulty for any K below N.
//!
//! Usage (pod-lab loop-3 Q5): `--profile server-release`, not plain
//! `--release` -- `[profile.release]` (workspace `Cargo.toml`) sets `panic =
//! 'abort'` (it exists to keep the WASM build small), which silently defeats
//! `run_batch_isolated`'s `catch_unwind`-based per-game panic isolation
//! below: under `abort`, one game's panic takes the whole batch process down
//! instead of being caught and reported. `server-release` inherits `release`
//! but overrides `panic = 'unwind'` for exactly this reason.
//!   cargo run --profile server-release --bin ai-commander -- client/public
//!   cargo run --profile server-release --bin ai-commander -- client/public --seed 7 --difficulty Easy
//!   cargo run --profile server-release --bin ai-commander -- client/public --difficulty Easy \
//!       --difficulty-p2 VeryHard --action-cap 50000
//!   cargo run --profile server-release --bin ai-commander -- client/public --players 5 --difficulty-p4 VeryHard
//!
//! Batch mode (pod-lab simulation-acceleration plan, Tier 1 item 1): play many
//! games in one process instead of one process per game, amortizing the card
//! database load (~1.8s/game measured) across the whole batch. `--games-file`
//! points at a file of `seed,difficulty[,table]` lines (one game per line); when it is
//! given, `--seed`/`--difficulty` are ignored and every line is played in turn
//! against the SAME loaded database and feed. Each game's play-through is
//! panic-isolated (`run_batch_isolated`) and its result is flushed to stdout
//! immediately, so a batch survives an individual game panicking or the whole
//! process being killed mid-batch (pod-lab enforces an external wall-clock
//! timeout on the process) -- but only under a `panic = 'unwind'` profile;
//! see the note above.
//!   cargo run --profile server-release --bin ai-commander -- client/public --games-file games.txt
//! A line's `table` (default 0) seats the feed's decks from `table * players` on, so one batch can
//! play a whole feed; `--deck-pK` still overrides seat K at every table.
//!
//! Optional engagement telemetry: repeat `--watch-card "Exact Name, With Comma"`
//! for exact, case-sensitive names. Legacy `--watch-cards "Name One,Name Two"`
//! still splits on commas. Both options trim surrounding whitespace. The last
//! legacy list plus all exact names are watched.
//! `PODLAB-TELEM` retains the sorted global draw/cast union `cards_seen` and adds
//! `card_counts`: rows sorted by numeric `seat`, then `name`, with numeric `draws`
//! and `casts`. Only observed, name-resolved draw/cast events produce rows; these
//! are event counts, not evidence of resolution or a win-condition activation.
//!
//! Optional shortcut telemetry: `--shortcut-telemetry` turns loop detection on (CR 733.2a) and
//! prints one `PODLAB-SHORTCUT` line per game: each `data/combo-seeds.json` package a seat's deck
//! holds (whether undetected loops are watched for it, the turn it was assembled, its first counted
//! repetition), each shortcut offer with its answers, and the findings. `--shortcut-check` implies
//! it, prints a `SHORTCUT-CHECK FAIL` line per failure, and exits 4 when a run that otherwise
//! completed has one:
//! - a proposer declined an offer that names it the winner;
//! - a responder shortened at the zero place without a proven answer, or did not play the answer.
//!
//! A `SHORTCUT-CHECK SUSPECT` line fails no run: a seat repeated a package more than twice (the
//! most any loop of the engine's combo corpus needed) in one step, and got no offer. It takes a
//! person to tell a missed loop from plays that run out.
//!
//! `--shortcut-check` ends with a `Shortcut check covered` line: how many of the games finished,
//! assembled a package, assembled one that is not watched, had a counted repetition, and saw an
//! offer, and how many suspects there are. A run that otherwise passed with neither a counted repetition nor an offer prints
//! `SHORTCUT-CHECK EXERCISED NOTHING` and exits 5.
//! A single game cut short by the action cap or a stall exits 2 or 3. A batch never does: its cut
//! games are the ones the covered line leaves out of its finished count.
//!
//! Undetected loops are watched only when two of the package's cards use an activated or triggered
//! ability of their own; a loop such as Midnight Guard with Splinter Twin is not watched. A package
//! is reported as watched when two of its cards have such an ability, even if its loop does not use
//! both: Mikaeus, the Unhallowed with Ashnod's Altar is never counted. Cards are known by their
//! front faces, so a loop that needs a back face, as Kefka, Ruler of Ruin's with Niv-Mizzet, Parun
//! does, is not counted either.
//! Loops whose period puts non-package, non-token permanents onto the battlefield are not watched.
//! A repetition returns the package's cards and the names of the seat's other nontoken permanents,
//! with at least as many tokens and borrowed permanents, untapped permanents, counters on
//! permanents, nontoken permanents without counters, cards in each zone but the library, mana of
//! each type, energy counters, and spells and abilities on the stack, so a loop that also taps lands
//! is counted only once those are tapped. A run that uses up only something else, such as life, the
//! library or the package's untapped cards, or that puts -1/-1 counters on tokens or on creatures
//! that already have a counter, is counted even though it cannot go on for ever. So are other plays
//! that run out, as when Luminous Broodmoth returns, once each, three creatures that Grumgully, the
//! Generous has given a counter.
//!   cargo run --profile server-release --bin ai-commander -- client/public \
//!       --feed "$PWD/crates/phase-ai/data/combo-commander-feed.json" --games-file games.txt --shortcut-check

// pod-lab loop-3 Q5: native-binary throughput lever, gated in Cargo.toml so
// wasm32 builds of this crate's lib (pulled in by engine-wasm/draft-wasm)
// never see it.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use engine::ai_support::zero_place_shorten;
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::WinKind;
use engine::database::CardDatabase;
#[cfg(test)]
use engine::database::ComboTable;
use engine::game::bracket_estimate::{CommanderBracketTier, ACCEPTED_BRACKET_LABELS};
use engine::game::deck_loading::{
    load_and_hydrate_decks, resolve_deck_list, DeckList, DeckPayload, PlayerDeckList,
};
use engine::game::object_reads::Reader;
use engine::game::{evaluate_deck_compatibility, DeckCompatibilityRequest};
use engine::types::ability::{AbilityKind, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, LoopDetectionMode, StackEntryKind, WaitingFor};
use engine::types::mana::ManaType;
use engine::types::match_config::MatchConfig;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::auto_play::{run_driver_loop, AiActionResult, DriverExit};
use phase_ai::config::{
    create_config_for_players, AiConfig, AiDifficulty, Platform, ACCEPTED_DIFFICULTY_LABELS,
};
use phase_ai::harness_combo_table;
use phase_ai::pod::feed::{load_commander_decks, FeedDeck};
use phase_ai::pod::report::{self, PodComboTable, PodGameRow, PodReport, PodSeatConfig};
use phase_ai::pod::{
    censored_observation, finish_measurement, pre_screen_measurement, PodEvidence, PodMeasurement,
    PodObservation, SeatCoverage,
};
use phase_ai::search::zero_place_answer;
use phase_ai::session::AiSession;
use rand::rngs::StdRng;
use rand::SeedableRng;

const DEFAULT_ACTION_CAP: usize = 200_000;

/// Seat count when `--players` is absent: the four-seat table this binary
/// always played before `--players` existed, so every unflagged invocation —
/// and its stdout — is unchanged.
const DEFAULT_PLAYERS: u8 = 4;

/// The only table a `--pod-report` can describe: `PodReport` and `PodEvidence`
/// record exactly four seats, in the `seat0_*` .. `seat3_*` report fields.
const POD_REPORT_PLAYERS: u8 = 4;

/// Stack size for the thread that actually drives games. Deep AI search
/// recursion (even at Easy difficulty — directly reproduced this session:
/// every seed tried overflowed the plain main thread's default stack
/// immediately after game start, under this crate's normal release profile)
/// exceeds the platform default. Mirrors the identical fix already
/// established in `duel_suite::run` for the same reason. Batching (this
/// file's `--games-file` mode) makes this *more* important, not less: more
/// cumulative execution per process is more chances to hit a deep-recursion
/// case, even though no single game's peak depth changes.
const GAME_THREAD_STACK_SIZE: usize = 32 << 20;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Harness escape hatch (pod-lab): forces the run into measurement mode
    // even on the single-game route. Read exactly once, here, and threaded
    // through as a plain `bool` — this repo's "no `set_var`" rule.
    // `parse_cli` decides what to do with it.
    // Contract: presence-based, matching PHASE_DUMP_*'s convention -- var
    // set to any value (including "") counts as true, not `== "1"`. Presence
    // only, so `var_os` (no Unicode validation needed for a bool check).
    let measurement_env = std::env::var_os("PHASE_AI_MEASUREMENT").is_some();

    let cli = match parse_cli(&args, measurement_env) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    // Argument parsing and validation above needs no special stack; the actual
    // game-driving work (both the single-game path and `--games-file` batch
    // mode) does — see `GAME_THREAD_STACK_SIZE`. Spawning unconditionally
    // (rather than only under `--games-file`) fixes the pre-existing
    // single-game overflow too, not just the batch case.
    let handle = std::thread::Builder::new()
        .name("ai-commander-driver".to_string())
        .stack_size(GAME_THREAD_STACK_SIZE)
        .spawn(move || run(cli))
        .expect("failed to spawn game-driving thread");

    // A non-batch (`games_file.is_none()`) game that panics is NOT caught (see
    // `run`'s doc) — it unwinds only the spawned thread, which by itself would
    // leave the process silently exiting 0. Detect that here and exit 101, the
    // same code an uncaught panic on the plain main thread would have produced
    // before this thread split existed, so a caller keying off exit status sees
    // an unmistakable failure either way.
    let exit_code = handle.join().unwrap_or(101);
    std::process::exit(exit_code);
}

/// Bundles the parsed CLI arguments `run` needs. A plain struct (not more
/// positional params on `run`) so the seam between "parse args" (plain main
/// thread) and "drive games" (large-stack spawned thread) stays one value to
/// move across the `thread::spawn` boundary, not eight.
struct CliArgs {
    cards_path: String,
    combo_table: Option<PathBuf>,
    feed: String,
    seed: u64,
    difficulty: AiDifficulty,
    /// `--bracket`: the declaration stamped on every deck that declares none.
    /// `None` leaves those decks undeclared, so each plays at its estimate.
    bracket: Option<CommanderBracketTier>,
    players: u8,
    /// One slot per seat (`len == players`).
    seats: Vec<SeatOverride>,
    action_cap: usize,
    games_file: Option<String>,
    batch_games: Option<Vec<BatchGame>>,
    watch_cards: HashSet<String>,
    run_context: RunContext,
    coverage_floor: Option<u8>,
    pod_report: Option<PathBuf>,
    refresh_pod_baseline: Option<PathBuf>,
    shortcut_mode: ShortcutMode,
}

/// How far the shortcut flags go; the furthest one given wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ShortcutMode {
    Off,
    Telemetry,
    Check,
}

/// One `--games-file` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BatchGame {
    seed: u64,
    difficulty: AiDifficulty,
    /// `None` when the line names no table, which plays table 0.
    table: Option<u32>,
}

impl BatchGame {
    fn table(&self) -> u32 {
        self.table.unwrap_or(0)
    }
}

/// Independent overrides for one seat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SeatOverride {
    difficulty: Option<AiDifficulty>,
    tier: Option<CommanderBracketTier>,
    deck: Option<PathBuf>,
}

/// The `--<axis>-pK` flags, one per `SeatOverride` field.
#[derive(Debug, Clone, Copy)]
enum SeatAxis {
    Difficulty,
    Bracket,
    Deck,
}

impl SeatAxis {
    /// The flag text up to the seat index.
    fn flag(self) -> &'static str {
        match self {
            Self::Difficulty => "--difficulty-p",
            Self::Bracket => "--bracket-p",
            Self::Deck => "--deck-p",
        }
    }

    /// Splits a seat flag into its axis and the seat-index text after it.
    fn strip_flag(arg: &str) -> Option<(Self, &str)> {
        [Self::Difficulty, Self::Bracket, Self::Deck]
            .into_iter()
            .find_map(|axis| Some((axis, arg.strip_prefix(axis.flag())?)))
    }
}

/// Which execution mode every seat's `AiConfig` should run under for a given
/// process (see `build_seat_config`). `Measurement` disables the wall-clock
/// search deadline so every decision is a pure function of the game's inputs
/// (see `build_seat_config`'s doc for why that matters); `Interactive` leaves
/// the deadline in place.
///
/// Route table (`parse_cli`): `--games-file` (batch) always resolves to
/// `Measurement` (the cross-game wall-clock-deadline leak fix, see
/// `build_seat_config`'s doc, applies regardless of the env override). A
/// solo invocation resolves to `Interactive` by default, unless the
/// `PHASE_AI_MEASUREMENT` harness escape hatch forces it to `Measurement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunContext {
    Interactive,
    Measurement,
}

/// Error for a missing, blank, or flag-shaped `--watch-cards` value.
const WATCH_CARDS_REQUIRES: &str = "error: --watch-cards requires a comma-separated card name list";

/// Pure argument parser: consumes the raw process args plus the one
/// env-derived flag `main` reads once (`measurement_env`, from
/// `PHASE_AI_MEASUREMENT` -- presence-based, matching `PHASE_DUMP_*`
/// convention, not `== "1"`) and returns either a fully resolved `CliArgs`
/// or an error message ready for the caller to print verbatim before exiting
/// with status 1. Contains the entire pre-`run` pre-pass (positional
/// `cards_path` resolution, the flag loop, seat-override resolution against
/// `--players`, and `--games-file` validation) that used to live directly in
/// `main`, so `main` itself does nothing but read the env var, call this, and
/// report success/failure. Error paths return an `Err` instead, exactly
/// mirroring the direct-exit message each replaces. Every value-taking flag
/// rejects a missing or unparseable value with an error naming that flag; none
/// falls back to its default.
fn parse_cli(args: &[String], measurement_env: bool) -> Result<CliArgs, String> {
    let mut cards_path: Option<String> = None;
    let mut combo_table: Option<PathBuf> = None;

    let mut seed: u64 = 42;
    let mut difficulty = AiDifficulty::Easy;
    let mut bracket = None;
    let mut players: u8 = DEFAULT_PLAYERS;
    // Per-seat `--<axis>-pK` overrides (pod-lab gauntlet mixed-skill tables) as
    // raw `(axis, index suffix, value)` triples in command-line order. Resolved
    // after the loop, once `--players` is known, so an override is validated
    // against the table's seat count whichever flag comes first.
    let mut seat_overrides: Vec<(SeatAxis, &str, Option<&str>)> = Vec::new();
    let mut action_cap: usize = DEFAULT_ACTION_CAP;
    let mut feed: String = "feeds/mtggoldfish-commander.json".to_string();
    let mut games_file: Option<String> = None;
    let mut coverage_floor: Option<u8> = None;
    let mut pod_report: Option<PathBuf> = None;
    let mut refresh_pod_baseline: Option<PathBuf> = None;
    // pod-lab swap-liveness telemetry (loop-3 Q3(b)): empty means the
    // per-event scan in `play_one_game` is skipped entirely, not merely a
    // no-op HashSet lookup — a run that doesn't pass this flag pays nothing.
    let mut watch_cards: HashSet<String> = HashSet::new();
    let mut exact_watch_cards = HashSet::new();
    let mut shortcut_mode = ShortcutMode::Off;
    let mut args_iter = args.iter().skip(1).peekable();
    while let Some(arg) = args_iter.next() {
        match arg.as_str() {
            "--seed" => match args_iter.next() {
                Some(v) => seed = parse_seed(v)?,
                None => return Err("error: --seed requires an integer".to_string()),
            },
            "--difficulty" => match args_iter.next() {
                Some(v) => difficulty = parse_difficulty_checked("--difficulty", v)?,
                None => return Err("error: --difficulty requires a difficulty label".to_string()),
            },
            "--bracket" => match args_iter.next() {
                Some(value) => bracket = Some(parse_bracket(value)?),
                None => return Err("error: --bracket requires a bracket label".to_string()),
            },
            "--action-cap" => match args_iter.next() {
                Some(v) => action_cap = parse_action_cap_checked(v)?,
                None => return Err("error: --action-cap requires a positive integer".to_string()),
            },
            "--players" => match args_iter.next() {
                Some(v) => players = parse_player_count(v)?,
                None => return Err("error: --players requires a seat count".to_string()),
            },
            "--feed" => match args_iter.next() {
                Some(v) => feed = v.clone(),
                None => return Err("error: --feed requires a path".to_string()),
            },
            "--combo-table" => match args_iter.next() {
                Some(value) if !value.trim().is_empty() && !value.starts_with("--") => {
                    combo_table = Some(PathBuf::from(value));
                }
                Some(_) | None => return Err("error: --combo-table requires a path".to_string()),
            },
            "--games-file" => match args_iter.next() {
                Some(v) => games_file = Some(v.clone()),
                None => return Err("error: --games-file requires a path".to_string()),
            },
            "--coverage-floor" => match args_iter.next() {
                Some(value) => coverage_floor = Some(parse_coverage_floor(value)?),
                None => return Err("error: --coverage-floor requires a percent".to_string()),
            },
            "--pod-report" => match args_iter.next() {
                Some(value) if !value.trim().is_empty() && !value.starts_with("--") => {
                    pod_report = Some(PathBuf::from(value));
                }
                Some(_) | None => return Err("error: --pod-report requires a path".to_string()),
            },
            "--refresh-pod-baseline" => match args_iter.next() {
                Some(value) if !value.trim().is_empty() && !value.starts_with("--") => {
                    refresh_pod_baseline = Some(PathBuf::from(value));
                }
                Some(_) | None => {
                    return Err("error: --refresh-pod-baseline requires a path".to_string());
                }
            },
            "--shortcut-telemetry" => shortcut_mode = shortcut_mode.max(ShortcutMode::Telemetry),
            "--shortcut-check" => shortcut_mode = ShortcutMode::Check,
            "--watch-cards" => match args_iter.next() {
                Some(v) => {
                    let names: HashSet<String> = v
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    // Parity with `--watch-card`: an all-blank list or a
                    // following flag taken as the value is a mistake, not an
                    // empty set (which would silently switch telemetry off).
                    if names.is_empty() || v.trim_start().starts_with("--") {
                        return Err(WATCH_CARDS_REQUIRES.to_string());
                    }
                    watch_cards = names;
                }
                None => return Err(WATCH_CARDS_REQUIRES.to_string()),
            },
            "--watch-card" => match args_iter.next() {
                Some(v) => {
                    let name = v.trim();
                    if name.is_empty() || name.starts_with("--") {
                        return Err("error: --watch-card requires an exact card name".to_string());
                    }
                    exact_watch_cards.insert(name.to_string());
                }
                None => return Err("error: --watch-card requires an exact card name".to_string()),
            },
            other => {
                // `--<axis>-p0` .. `--<axis>-p{N-1}`: single-seat override,
                // parameterized on seat index rather than one bespoke flag per
                // seat. The value arg is consumed unconditionally so a bad index
                // can't leak its label into the catch-all; the triple is checked
                // after the loop by `parse_seat_override`, which hard-fails (like
                // the sibling parsers) instead of silently dropping a mistyped
                // flag and running a mislabeled seat.
                if let Some((axis, suffix)) = SeatAxis::strip_flag(other) {
                    seat_overrides.push((axis, suffix, args_iter.next().map(String::as_str)));
                } else if !other.starts_with("--") {
                    // F4: first non-`--`-prefixed token is the positional
                    // `cards_path`. This arm only sees tokens that were NOT
                    // consumed as a value by one of the flag arms above, so a
                    // preceding `--flag value` pair's value can never land
                    // here mistaken for the positional path. A bare unknown
                    // `--flag` (still starts with `--`) falls through this
                    // `else if` and is silently ignored without consuming the
                    // next token, so it can't eat the real positional either.
                    if cards_path.is_none() {
                        cards_path = Some(other.to_string());
                    }
                }
            }
        }
    }

    // An axis left `None` falls back to the table-wide flag or the deck itself.
    // Applied in command-line order, so a repeated override of one seat keeps the
    // last.
    let mut seats = vec![SeatOverride::default(); usize::from(players)];
    for (axis, suffix, value) in seat_overrides {
        let (idx, value) = parse_seat_override(axis.flag(), suffix, value, players)?;
        let seat = &mut seats[idx];
        match axis {
            SeatAxis::Difficulty => {
                seat.difficulty = Some(parse_difficulty_checked(
                    &format!("{}{suffix}", axis.flag()),
                    value,
                )?)
            }
            SeatAxis::Bracket => seat.tier = Some(parse_bracket(value)?),
            SeatAxis::Deck => seat.deck = Some(PathBuf::from(value)),
        }
    }

    watch_cards.extend(exact_watch_cards);
    let cards_path = cards_path.unwrap_or_else(|| "client/public".to_string());
    if refresh_pod_baseline.is_some() && pod_report.is_none() {
        return Err("error: --refresh-pod-baseline requires --pod-report".to_string());
    }
    if pod_report.is_some() && players != POD_REPORT_PLAYERS {
        return Err(format!(
            "error: --pod-report measures a {POD_REPORT_PLAYERS}-seat table; got --players {players}"
        ));
    }
    if let (Some(output), Some(baseline)) = (&pod_report, &refresh_pod_baseline) {
        if same_output_path(output, baseline) {
            return Err(
                "error: --pod-report and --refresh-pod-baseline must name different files"
                    .to_string(),
            );
        }
    }

    // `--games-file` batch entries are validated up front — same hard-fail-at-
    // startup discipline as `parse_difficulty_checked`/`parse_action_cap_checked`/
    // `parse_seat_override` above: a garbled batch file should fail before the
    // ~1.8s database load, not silently skip or misinterpret one line mid-batch.
    let batch_games: Option<Vec<BatchGame>> = match games_file.as_deref() {
        None => None,
        Some(path) => match parse_games_file(path) {
            Ok(games) if games.is_empty() => {
                return Err(format!("error: --games-file {path:?} contains no games"));
            }
            Ok(games) => Some(games),
            Err(e) => return Err(format!("error: {e}")),
        },
    };
    if pod_report.is_some() {
        if let Some(games) = &batch_games {
            if games.iter().any(|game| game.table() != 0) {
                return Err(
                    "error: --pod-report describes one table; the games file names a table other than 0"
                        .to_string(),
                );
            }
            for seat in &seats {
                if seat.difficulty.is_none() {
                    let difficulties: BTreeSet<AiDifficulty> =
                        games.iter().map(|game| game.difficulty).collect();
                    if difficulties.len() > 1 {
                        return Err(
                            "error: --pod-report requires one effective difficulty per seat; mixed games-file difficulties need per-seat overrides"
                                .to_string(),
                        );
                    }
                }
            }
        }
    }

    // F3 route table: `--games-file` (batch) always runs every seat in
    // Measurement mode (cross-game wall-clock-deadline leak fix, see
    // `build_seat_config`'s doc). A solo invocation defaults to Interactive
    // (real wall-clock deadline preserved) unless the `PHASE_AI_MEASUREMENT`
    // harness escape hatch forces it to Measurement too.
    let run_context = if batch_games.is_some() || measurement_env {
        RunContext::Measurement
    } else {
        RunContext::Interactive
    };

    Ok(CliArgs {
        cards_path,
        combo_table,
        feed,
        seed,
        difficulty,
        bracket,
        players,
        seats,
        action_cap,
        games_file,
        batch_games,
        watch_cards,
        run_context,
        coverage_floor,
        pod_report,
        refresh_pod_baseline,
        shortcut_mode,
    })
}

/// Shared immutable inputs for one or more AI-commander game runs.
#[derive(Clone, Copy)]
struct GameRunContext<'a> {
    db: &'a CardDatabase,
    payload: &'a DeckPayload,
    players: u8,
    seat_overrides: &'a [SeatOverride],
    seat_configs: &'a [PodSeatConfig],
    action_cap: usize,
    dump_log_path: Option<&'a str>,
    dump_actions_path: Option<&'a str>,
    watch_cards: &'a HashSet<String>,
    run_context: RunContext,
    /// The combo packages the seats hold when shortcut telemetry is on; `None` leaves loop
    /// detection off.
    packages: Option<&'a [SeatPackage]>,
}

/// One table's seated decks and what every game at it shares.
struct Table {
    seated: Vec<FeedDeck>,
    payload: DeckPayload,
    seat_configs: Vec<PodSeatConfig>,
    packages: Vec<SeatPackage>,
}

/// The feed decks table `table` seats, `players` to a table.
fn table_feed(feed_decks: &[FeedDeck], table: u32, players: u8) -> &[FeedDeck] {
    feed_decks
        .get(table as usize * usize::from(players)..)
        .unwrap_or_default()
}

/// Everything that isn't argument parsing: loads the card database and feed
/// once, resolves the shared deck payload once, then either plays one game
/// (`batch_games.is_none()`, the pre-existing single-game path — its stdout is
/// byte-identical to before this function existed) or drives `--games-file`
/// batch mode. Runs entirely on the large-stack thread `main` spawns. Returns
/// the process exit code `main` should propagate.
fn run(cli: CliArgs) -> i32 {
    let CliArgs {
        cards_path,
        combo_table,
        feed,
        seed,
        difficulty,
        bracket,
        players,
        seats: seat_overrides,
        action_cap,
        games_file,
        batch_games,
        watch_cards,
        run_context,
        coverage_floor,
        pod_report,
        refresh_pod_baseline,
        shortcut_mode,
    } = cli;

    let export_path = PathBuf::from(&cards_path).join("card-data.json");
    let db = match CardDatabase::from_export(&export_path) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("failed to load {}: {e}", export_path.display());
            std::process::exit(1);
        }
    };
    let combos = match harness_combo_table::load(combo_table.as_deref()) {
        Ok(table) => table,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };

    println!("=== {players}-player Commander AI test ===");
    println!("Feed: {feed}");
    match &batch_games {
        // `--games-file` ignores --seed/--difficulty (per-game values come
        // from the file instead), so echoing the unused top-level seed/
        // difficulty here would be misleading. Single-game mode's line below
        // is unchanged from before batch mode existed.
        Some(games) => println!(
            "Batch mode: {} games from {}",
            games.len(),
            games_file.as_deref().unwrap_or("<unknown>")
        ),
        None => println!("Seed: {seed}   Difficulty: {difficulty:?}"),
    }
    println!();
    // D1 must-pass gate for B3: pod-lab's harness greps for this exact
    // lowercase literal (not `{run_context:?}`) to distinguish a solo
    // Interactive-route game from a Measurement-route one. Appended after
    // the blank line that closes the pre-existing pinned preamble (see
    // `single_game_stdout_is_deterministic_and_preamble_is_pinned`'s
    // `starts_with` assertion), so it never conflicts with that pin.
    match run_context {
        RunContext::Interactive => println!("ExecutionMode: interactive"),
        RunContext::Measurement => println!("ExecutionMode: measurement"),
    }
    harness_combo_table::print_provenance(&combos);
    if shortcut_mode == ShortcutMode::Check {
        println!(
            "Shortcut check: undetected loops are watched only when two of the package's cards use an activated or triggered ability of their own"
        );
    }

    let named_tables: BTreeSet<u32> = batch_games
        .iter()
        .flatten()
        .filter_map(|game| game.table)
        .collect();
    let table_ids: BTreeSet<u32> = batch_games.as_ref().map_or_else(
        || BTreeSet::from([0]),
        |games| games.iter().map(BatchGame::table).collect(),
    );
    let feed_seats = table_ids.last().map_or(0, |&last| last as usize + 1) * usize::from(players);

    let cards_root = PathBuf::from(&cards_path);
    let feed_decks = if seat_overrides.iter().any(|seat| seat.deck.is_none()) {
        let (decks, skipped) = load_commander_decks(&db, &cards_root, &feed, Some(feed_seats))
            .unwrap_or_else(|error| {
                eprintln!("{error}");
                std::process::exit(1);
            });
        for message in skipped {
            println!("  SKIP {message}");
        }
        decks
    } else {
        Vec::new()
    };

    let report_difficulty = batch_games
        .as_ref()
        .and_then(|games| games.first().map(|game| game.difficulty))
        .unwrap_or(difficulty);
    let mut tables: BTreeMap<u32, Table> = BTreeMap::new();
    for table in table_ids {
        if named_tables.contains(&table) {
            println!("Table {table}:");
        }
        let seated = match select_seat_decks(
            &seat_overrides,
            table_feed(&feed_decks, table, players),
            bracket,
        ) {
            Ok(seated) => seated,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        };
        for FeedDeck { label, list } in &seated {
            println!(
                "  {label}  |  commander: {}  |  main: {} cards",
                list.commander.first().map_or("<none>", String::as_str),
                list.main_deck.len()
            );
        }

        let deck_list = table_deck_list(&seated);
        let payload: DeckPayload = resolve_deck_list(&db, &combos, &deck_list);
        let resolved_state = build_game_state(&db, &payload, players, seed, LoopDetectionMode::Off);
        let effective_tiers: Vec<CommanderBracketTier> = (0..players)
            .map(|seat| {
                resolved_state
                    .deck_pools
                    .iter()
                    .find(|pool| pool.player == PlayerId(seat))
                    .expect("resolved Commander payload creates one pool per seat")
                    .effective_bracket_tier()
                    .tier()
            })
            .collect();

        let seat_configs: Vec<PodSeatConfig> = seated
            .iter()
            .zip(&seat_overrides)
            .zip(effective_tiers)
            .map(|((deck, seat), effective_tier)| PodSeatConfig {
                label: deck.label.clone(),
                difficulty: seat.difficulty.unwrap_or(report_difficulty),
                tier: deck.list.bracket_tier,
                effective_tier: Some(effective_tier),
            })
            .collect();

        // Post-resolution deck-count line (plan §3.9): `resolve_deck_list` silently
        // skips any name the card database doesn't recognize, so the pre-resolution
        // "main: N cards" print above can't prove a deck actually loaded full-size.
        // Print the resolved per-seat counts too, so a harness parsing stdout can
        // detect silent-skip drift (a resolved count short of the pre-resolution
        // one) without needing engine internals.
        println!("Resolved deck sizes (post name-resolution, 0-indexed by seat):");
        for (i, seat) in [&payload.player, &payload.opponent]
            .into_iter()
            .chain(payload.ai_decks.iter())
            .enumerate()
        {
            let main_count: u32 = seat.main_deck.iter().map(|e| e.count).sum();
            let commander_count: u32 = seat.commander.iter().map(|e| e.count).sum();
            println!("  P{i}  main={main_count:>3}  commander={commander_count}");
        }
        println!();
        let packages = if shortcut_mode != ShortcutMode::Off {
            seated
                .iter()
                .zip(0..)
                .flat_map(|(deck, seat)| packages_held(PlayerId(seat), &deck.list))
                .collect()
        } else {
            Vec::new()
        };
        tables.insert(
            table,
            Table {
                seated,
                payload,
                seat_configs,
                packages,
            },
        );
    }

    // The pod schema records exactly four seats, and `parse_cli` holds reports to
    // that table. Any other table plays and prints but measures nothing.
    let (seat_coverage, pre_screen_shortfall) = match &pod_report {
        Some(_) => pre_screen_decks(&db, &tables[&0].seated, coverage_floor),
        None => ([SeatCoverage::default(); 4], None),
    };
    let report_combo_table = combos
        .provenance()
        .map_or(PodComboTable::Unmeasured, |provenance| {
            PodComboTable::Measured {
                snapshot_date: provenance.snapshot_date.clone(),
                table_version: provenance.table_version.clone(),
            }
        });

    // Read once — shared for the whole process (including every game in a
    // batch). NOTE: in `--games-file` mode, if these are set, each game's dump
    // overwrites the previous game's file at the same path (last game wins);
    // pod-lab's harness does not set these env vars for batch runs, and fixing
    // per-game dump paths is out of scope for the batching change itself.
    let dump_log_path = read_dump_env("PHASE_DUMP_LOG");
    let dump_actions_path = read_dump_env("PHASE_DUMP_ACTIONS");
    let table_context = |table: u32| {
        let table = &tables[&table];
        GameRunContext {
            db: &db,
            payload: &table.payload,
            players,
            seat_overrides: &seat_overrides,
            seat_configs: &table.seat_configs,
            action_cap,
            dump_log_path: dump_log_path.as_deref(),
            dump_actions_path: dump_actions_path.as_deref(),
            watch_cards: &watch_cards,
            run_context,
            packages: (shortcut_mode != ShortcutMode::Off).then_some(table.packages.as_slice()),
        }
    };

    let report_seeds: Vec<u64> = batch_games.as_ref().map_or_else(
        || vec![seed],
        |games| games.iter().map(|game| game.seed).collect(),
    );
    let mut report_rows = Vec::new();
    let mut shortcuts = ShortcutRun {
        games: report_seeds.len(),
        ..ShortcutRun::default()
    };
    let exit_code = if pod_report.is_some() {
        if let Some(measurement) = &pre_screen_shortfall {
            report_rows.extend(report_seeds.iter().map(|seed| PodGameRow {
                seed: *seed,
                measurement: measurement.clone(),
            }));
            0
        } else {
            run_games(
                &table_context,
                seed,
                difficulty,
                batch_games.as_deref(),
                &seat_coverage,
                &mut report_rows,
                &mut shortcuts,
            )
        }
    } else {
        run_games(
            &table_context,
            seed,
            difficulty,
            batch_games.as_deref(),
            &seat_coverage,
            &mut report_rows,
            &mut shortcuts,
        )
    };

    if let Some(path) = pod_report {
        let report = PodReport::new(
            command_output("git", &["rev-parse", "--short=12", "HEAD"]),
            command_output(
                "git",
                &["hash-object", export_path.to_string_lossy().as_ref()],
            ),
            artifact_feed_label(&feed),
            report_combo_table,
            tables[&0]
                .seat_configs
                .clone()
                .try_into()
                .expect("parse_cli holds --pod-report to a four-seat table"),
            report_seeds,
            report_rows,
        );
        report::write(&path, &report).unwrap_or_else(|error| {
            eprintln!("failed to write pod report: {error}");
            std::process::exit(1);
        });
        if let Some(baseline_path) = refresh_pod_baseline {
            report::write(&baseline_path, &report).unwrap_or_else(|error| {
                eprintln!("failed to refresh pod baseline: {error}");
                std::process::exit(1);
            });
        }
    }
    if shortcut_mode != ShortcutMode::Check {
        return exit_code;
    }
    for ShortcutFinding {
        seed,
        table,
        finding,
    } in &shortcuts.findings
    {
        let verdict = if finding.fails() { "FAIL" } else { "SUSPECT" };
        println!(
            "SHORTCUT-CHECK {verdict} seed={seed} table={table}: {}",
            serde_json::json!(finding)
        );
    }
    println!("{}", shortcuts.covered());
    let exit_code = shortcuts.exit_code(exit_code);
    if exit_code == EXERCISED_NOTHING {
        println!("SHORTCUT-CHECK EXERCISED NOTHING: no game had a counted repetition or an offer");
    }
    exit_code
}

/// A finding of `--shortcut-check` and the game it happened in.
struct ShortcutFinding {
    seed: u64,
    table: u32,
    finding: Finding,
}

/// The exit code of a `--shortcut-check` run that watched no loop, so it is not read as a pass.
const EXERCISED_NOTHING: i32 = 5;

/// What the games of a run showed the shortcut check.
#[derive(Default)]
struct ShortcutRun {
    findings: Vec<ShortcutFinding>,
    /// The games the run set out to play; one that panics reports nothing else here.
    games: usize,
    /// Games that reached their end.
    finished: usize,
    /// Games with an assembled package.
    assembled: usize,
    /// Games with an assembled package that is not watched for undetected loops.
    unwatched: usize,
    /// Games with a counted repetition.
    repeated: usize,
    /// Games with an offer.
    offered: usize,
}

impl ShortcutRun {
    fn record(&mut self, seed: u64, table: u32, outcome: RunOutcome, report: ShortcutReport) {
        let any = |seen: fn(&PackageWatch) -> bool| usize::from(report.packages.iter().any(seen));
        self.finished += usize::from(outcome == RunOutcome::Completed);
        self.assembled += any(|package| package.assembled_turn.is_some());
        self.unwatched += any(|package| package.assembled_turn.is_some() && !package.watched);
        self.repeated += any(|package| package.first_repetition.is_some());
        self.offered += usize::from(!report.offers.is_empty());
        self.findings
            .extend(report.findings.into_iter().map(|finding| ShortcutFinding {
                seed,
                table,
                finding,
            }));
    }

    fn covered(&self) -> String {
        let Self {
            games,
            finished,
            assembled,
            unwatched,
            repeated,
            offered,
            findings,
        } = self;
        let suspects = findings.iter().filter(|found| !found.finding.fails());
        let suspects = suspects.count();
        format!(
            "Shortcut check covered {games} games ({finished} finished): {assembled} with an assembled package, {unwatched} with an assembled package not watched for undetected loops, {repeated} with a counted repetition, {offered} with an offer; {suspects} suspected missed loops"
        )
    }

    /// A single game's abort or stall keeps its own code, because the game was cut short.
    fn exit_code(&self, run: i32) -> i32 {
        if run != 0 {
            run
        } else if self.findings.iter().any(|found| found.finding.fails()) {
            4
        } else if self.repeated == 0 && self.offered == 0 {
            EXERCISED_NOTHING
        } else {
            0
        }
    }
}

fn same_output_path(left: &std::path::Path, right: &std::path::Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        (Ok(_), Err(_)) | (Err(_), Ok(_)) | (Err(_), Err(_)) => false,
    }
}

fn run_games<'a>(
    table_context: &dyn Fn(u32) -> GameRunContext<'a>,
    seed: u64,
    difficulty: AiDifficulty,
    batch_games: Option<&[BatchGame]>,
    seat_coverage: &[SeatCoverage; 4],
    report_rows: &mut Vec<PodGameRow>,
    shortcuts: &mut ShortcutRun,
) -> i32 {
    match batch_games {
        None => {
            let played = play_one_game(&table_context(0), seed, difficulty);
            shortcuts.record(seed, 0, played.outcome, played.shortcuts);
            report_rows.push(PodGameRow {
                seed,
                measurement: finish_measurement(
                    played.observation,
                    PodEvidence {
                        seat_coverage: *seat_coverage,
                        touched_unimplemented: BTreeSet::new(),
                    },
                    played.touched_unimplemented,
                ),
            });
            match played.outcome {
                RunOutcome::Completed => 0,
                RunOutcome::Aborted => 2,
                RunOutcome::Stalled => 3,
            }
        }
        Some(games) => {
            run_batch_isolated(
                games,
                |game| game.seed.to_string(),
                |game| {
                    let &BatchGame {
                        seed,
                        difficulty: seat_diff,
                        ..
                    } = game;
                    let named_table = game
                        .table
                        .map_or_else(String::new, |table| format!(" table={table}"));
                    println!("--- GAME seed={seed} difficulty={seat_diff:?}{named_table} ---");
                    let played = play_one_game(&table_context(game.table()), seed, seat_diff);
                    shortcuts.record(seed, game.table(), played.outcome, played.shortcuts);
                    report_rows.push(PodGameRow {
                        seed,
                        measurement: finish_measurement(
                            played.observation,
                            PodEvidence {
                                seat_coverage: *seat_coverage,
                                touched_unimplemented: BTreeSet::new(),
                            },
                            played.touched_unimplemented,
                        ),
                    });
                    // Immediate per-game flush (Tier 1 item 3): if the process
                    // is killed mid-batch (e.g. pod-lab's external wall-clock
                    // timeout on a hung game), every already-completed game's
                    // result must already be on stdout, not buffered.
                    let _ = std::io::stdout().flush();
                },
            );
            // The whole point of batch mode is that one bad game must not take
            // the process down; individual game outcomes are already on stdout
            // (RESULT/ABORT/STALL/PANICKED lines) for the harness to parse per
            // line, so the process exit code just reports "the batch loop
            // itself ran to completion", not any one game's outcome.
            0
        }
    }
}

/// Seats the table's decks: a seat's `--deck-pK` file when it names one, otherwise
/// the feed deck at the seat's own index, so overriding one seat leaves every other
/// seat's deck alone. A seat's declared bracket is its `--bracket-pK`, else the
/// deck's own, else the table-wide `--bracket`. Too few feed decks for the last seat
/// that draws one is an `Err` carrying the "need at least N precons" message the
/// caller prints before exiting 1.
fn select_seat_decks(
    seats: &[SeatOverride],
    feed_decks: &[FeedDeck],
    table_bracket: Option<CommanderBracketTier>,
) -> Result<Vec<FeedDeck>, String> {
    let required = seats
        .iter()
        .rposition(|seat| seat.deck.is_none())
        .map_or(0, |last| last + 1);
    seats
        .iter()
        .enumerate()
        .map(|(index, seat)| {
            let mut deck = match &seat.deck {
                Some(path) => load_explicit_deck(path)?,
                None => feed_decks.get(index).cloned().ok_or_else(|| {
                    format!(
                        "need at least {required} precons, found {}",
                        feed_decks.len()
                    )
                })?,
            };
            deck.list.bracket_tier = seat.tier.or(deck.list.bracket_tier).or(table_bracket);
            Ok(deck)
        })
        .collect()
}

/// Lays the seated decks out as a `DeckList`: deck 0 is `player` (seat 0), deck 1
/// is `opponent` (seat 1), and the rest are `ai_decks`, which `load_deck_into_state`
/// seats at `PlayerId(2 + i)` — empty at two seats.
fn table_deck_list(seated: &[FeedDeck]) -> DeckList {
    let [player, opponent, ai_decks @ ..] = seated else {
        unreachable!("parse_player_count admits no table below two seats");
    };
    DeckList {
        player: player.list.clone(),
        opponent: opponent.list.clone(),
        ai_decks: ai_decks.iter().map(|deck| deck.list.clone()).collect(),
        ..Default::default()
    }
}

fn load_explicit_deck(path: &std::path::Path) -> Result<FeedDeck, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("failed to read deck {}: {error}", path.display()))?;
    let list: PlayerDeckList = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid deck {}: {error}", path.display()))?;
    let label = if list.commander.is_empty() {
        "unnamed-seat-deck".to_string()
    } else {
        list.commander.join(" + ")
    };
    Ok(FeedDeck { label, list })
}

fn pre_screen_decks(
    db: &CardDatabase,
    decks: &[FeedDeck],
    coverage_floor: Option<u8>,
) -> ([SeatCoverage; 4], Option<PodMeasurement>) {
    let mut evidence = [SeatCoverage::default(); 4];
    let mut first_shortfall = None;
    for (index, FeedDeck { list: deck, .. }) in decks.iter().enumerate() {
        let request = DeckCompatibilityRequest {
            main_deck: deck.main_deck.clone(),
            sideboard: deck.sideboard.clone(),
            commander: deck.commander.clone(),
            companion: deck.companion.clone(),
            planar_deck: deck.planar_deck.clone(),
            scheme_deck: deck.scheme_deck.clone(),
            signature_spell: deck.signature_spell.clone(),
            player_count: 4,
            ..DeckCompatibilityRequest::default()
        };
        let result = evaluate_deck_compatibility(db, &request);
        let coverage = result
            .coverage
            .expect("full compatibility includes coverage");
        let total_copies = request.main_deck.len()
            + request.sideboard.len()
            + request.commander.len()
            + request.companion.len()
            + request.planar_deck.len()
            + request.scheme_deck.len()
            + request.signature_spell.len();
        let unsupported_copies: usize = coverage
            .unsupported_cards
            .iter()
            .map(|card| card.copies)
            .sum();
        let supported_copies = total_copies.saturating_sub(unsupported_copies);
        evidence[index] = SeatCoverage {
            total_unique: coverage.total_unique,
            supported_unique: coverage.supported_unique,
            total_copies,
            supported_copies,
            unknown_names: result.unknown_cards.len(),
        };
        if first_shortfall.is_none() {
            first_shortfall = pre_screen_measurement(
                PlayerId(index as u8),
                result.unknown_cards,
                coverage.unsupported_cards,
                supported_copies,
                total_copies,
                coverage_floor,
            );
        }
    }
    (evidence, first_shortfall)
}

fn command_output(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| output.trim().to_string())
        .filter(|output| !output.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn artifact_feed_label(feed: &str) -> String {
    let path = std::path::Path::new(feed);
    if path.is_absolute() {
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("feed")
            .to_string()
    } else {
        feed.to_string()
    }
}

/// Drives one complete game: builds a fresh `GameState` from `payload` at
/// `seed`, resolves per-seat difficulty, runs the AI driver loop to
/// completion/cap/stall, and prints the exact `=== RESULT ===` epilogue the
/// single-game path always printed (before batch mode existed, this was the
/// tail of `main` — the code here is unchanged from that except for returning
/// `RunOutcome` instead of calling `std::process::exit` directly, so a batch
/// caller can keep looping instead of exiting on this game's outcome). Called
/// once for the single-game path and once per line for `--games-file` batch
/// mode — the SAME function drives both, so batching can never change what one
/// game's play-through does or prints.
fn play_one_game(context: &GameRunContext<'_>, seed: u64, difficulty: AiDifficulty) -> PlayedGame {
    let GameRunContext {
        db,
        payload,
        players,
        seat_overrides,
        seat_configs,
        action_cap,
        dump_log_path,
        dump_actions_path,
        watch_cards,
        run_context,
        packages,
    } = *context;
    let loop_detection = match packages {
        Some(_) => LoopDetectionMode::Interactive,
        None => LoopDetectionMode::Off,
    };
    let mut state = build_game_state(db, payload, players, seed, loop_detection);

    engine::game::engine::start_game(&mut state);
    println!();
    println!("Game started. {} players.", state.players.len());
    println!();

    let ai_players: HashSet<PlayerId> = (0..players).map(PlayerId).collect();
    // Effective per-seat difficulty is echoed (not just the table-wide
    // --difficulty) so the resolved tier each seat actually plays at is an
    // operator-visible artifact of the run — silent drift onto the wrong
    // tier is the phase#6080 failure class.
    println!("Per-seat difficulty (0-indexed by seat):");
    let mut ai_configs: HashMap<PlayerId, AiConfig> = HashMap::new();
    for (i, seat) in seat_configs.iter().enumerate() {
        let seat_diff = seat_overrides[i].difficulty.unwrap_or(difficulty);
        println!(
            "  P{i}  difficulty={seat_diff:?}  bracket={}  deck={}",
            seat.tier
                .map_or_else(|| "undeclared".to_string(), |tier| tier.to_string()),
            seat.label
        );
        ai_configs.insert(
            PlayerId(i as u8),
            build_seat_config(seat_diff, players, seed, run_context),
        );
    }
    println!();

    let start = Instant::now();
    let mut game_log: Vec<engine::types::log::GameLogEntry> = Vec::new();
    let mut actions_log: Vec<String> = Vec::new();
    // pod-lab swap-liveness telemetry (loop-3 Q3(b)): which of `watch_cards`'
    // names were ever drawn to hand or cast this game. Names, not `CardId`s —
    // `CardId` is assigned per physical-card-object at deck load
    // (`deck_loading.rs`), not a stable per-name identity, and every
    // `GameObject` already carries its own resolved `name`, so matching on
    // name needs no extra database lookup.
    let mut watched_cards = WatchedCards::default();
    let mut last_turn_reported: u32 = 0;
    let mut ai_rng = StdRng::seed_from_u64(seed);
    let ai_session = AiSession::arc_from_game(&state);
    let mut shortcuts = packages.map(|packages| ShortcutWatch::new(&state, packages));
    // Tracks each seat's is_eliminated (the engine already flips this per
    // CR 800.4 when a player leaves the game) so we print exactly one line
    // per elimination event instead of re-announcing an already-eliminated
    // seat every batch.
    let mut was_eliminated = vec![false; usize::from(players)];

    // The batch / remaining-budget boundary is owned by `run_driver_loop` (the
    // single authority — see its doc). This observer carries every per-batch
    // side effect 1:1; it must NOT read the outer `state`/total (both are owned
    // by the helper for the duration of the call). It reads the observer's
    // `state` arg (post-batch) and `total_before` (the PRE-batch running total,
    // which the turn line and ELIMINATED lines both printed before).
    let driver_outcome = run_driver_loop(
        &mut state,
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
        action_cap,
        &mut |results, state, total_before| {
            if dump_log_path.is_some() {
                for r in &mut *results {
                    game_log.extend(std::mem::take(&mut r.log_entries));
                }
            }
            if dump_actions_path.is_some() {
                for r in &*results {
                    actions_log.push(format!("{:?}", r.action));
                }
            }

            if !watch_cards.is_empty() {
                record_watched_cards(results, watch_cards, &mut watched_cards);
            }
            if let Some(shortcuts) = &mut shortcuts {
                shortcuts.observe(results, &ai_configs, &ai_session);
            }

            if state.turn_number != last_turn_reported {
                last_turn_reported = state.turn_number;
                let snapshot: Vec<String> = state
                    .players
                    .iter()
                    .enumerate()
                    .map(|(i, p)| format!("P{i}:{}", p.life))
                    .collect();
                println!(
                    "Turn {:>2} (active P{})  actions={:>6}  elapsed={:>6.1}s  {}",
                    state.turn_number,
                    state.active_player.0,
                    total_before,
                    start.elapsed().as_secs_f64(),
                    snapshot.join(" ")
                );
                let _ = std::io::stdout().flush();
            }

            // Print one line the moment a seat's is_eliminated first flips, with
            // turn + wall-clock context so a gauntlet harness can distinguish an
            // expected early elimination from a stall or a perf regression
            // without re-deriving it from the per-turn life snapshots above.
            for (i, was) in was_eliminated.iter_mut().enumerate() {
                if !*was && state.players[i].is_eliminated {
                    *was = true;
                    println!(
                        "ELIMINATED: P{i}  turn={}  actions={:>6}  elapsed={:.1}s",
                        state.turn_number,
                        total_before,
                        start.elapsed().as_secs_f64()
                    );
                    let _ = std::io::stdout().flush();
                }
            }
        },
    );

    let total_actions = driver_outcome.total_actions;
    let aborted = matches!(&driver_outcome.exit, DriverExit::CapReached);
    // phase#6080: the reason the driver broke early (one of the batch break
    // doors), so a stall can be diagnosed from the game output alone instead of
    // a `tracing::error` no harness captures. A cap abort carries no break door.
    let last_break_reason = match &driver_outcome.exit {
        DriverExit::BatchBreak(reason) => Some(reason.clone()),
        DriverExit::CapReached => None,
    };
    // STDOUT PARITY: the abort path prints a blank line + the ABORT line here,
    // immediately after the driver returns and BEFORE the unconditional blank +
    // "=== RESULT ===" epilogue below — so an abort prints two blank lines
    // (this one and the epilogue's), exactly as the pre-refactor in-loop abort did.
    if aborted {
        println!();
        println!("ABORT: hit action cap={action_cap}");
    }

    let elapsed = start.elapsed();
    println!();
    println!("=== RESULT ===");
    println!("Elapsed: {:.1}s", elapsed.as_secs_f64());
    println!("Total actions: {total_actions}");
    println!("Turns played: {}", state.turn_number);
    // pod-lab swap-liveness telemetry (loop-3 Q3(b)): one line, only when
    // either watch option was given, so a harness that doesn't ask for this pays
    // nothing and every existing consumer's line-by-line parse is untouched.
    // `PODLAB-TELEM ` is a prefix no other line in this binary's stdout uses,
    // and this line does not begin with "Turn ", match `^--- GAME`, or
    // contain "Winner: " / "Difficulty: " / "ABORT: hit " / "did NOT reach
    // GameOver" (pod-lab's `runner.py`/`mechanisms.py` scan for exactly those
    // literals). Cards are sorted for a deterministic, diff-friendly line.
    if !watch_cards.is_empty() {
        println!("PODLAB-TELEM {}", watched_cards.to_json());
    }
    let shortcuts = shortcuts.map_or_else(ShortcutReport::default, |shortcuts| {
        let report = shortcuts.into_report();
        println!("PODLAB-SHORTCUT {}", serde_json::json!(report));
        report
    });
    println!();

    let run_outcome = classify_run_outcome(aborted, &state.waiting_for);
    match run_outcome {
        RunOutcome::Completed => {
            // `classify_run_outcome` only returns `Completed` for `GameOver`;
            // the fallthrough arm is unreachable and never prints.
            let winner = match &state.waiting_for {
                WaitingFor::GameOver { winner } => *winner,
                _ => None,
            };
            println!(
                "Game ended cleanly. Winner: {}",
                winner.map_or("draw".to_string(), |p| format!("P{}", p.0))
            );
        }
        // An action-cap abort already printed its own ABORT line above and is a
        // distinct, already-diagnosed outcome — it deliberately skips the
        // softlock STALL block (which asserts `last_break_reason` is unknown,
        // never set on the abort door) so an abort is never misreported as an
        // unexplained stall. Only the shared "did NOT reach GameOver" line prints.
        RunOutcome::Aborted => {
            println!(
                "Game did NOT reach GameOver. waiting_for = {:?}",
                state.waiting_for
            );
        }
        RunOutcome::Stalled => {
            // phase#6080: an empty AI-action batch while parked on anything but
            // GameOver is a driver stall, not a normal game end (the family of
            // p0-softlock issues #5250/#4345/#5958/#6172/#3886/#3919/#3233).
            // Print a machine-readable line with enough context to reproduce
            // (waiting_for variant, turn, active/priority player, pending-cast
            // summary) plus which break door fired, then exit with a distinct
            // code — the caller must not silently treat this as a completed game.
            println!(
                "STALL: waiting_for={} turn={} active=P{} priority=P{} pending_cast={}",
                state.waiting_for.variant_name(),
                state.turn_number,
                state.active_player.0,
                state.priority_player.0,
                state
                    .pending_cast
                    .as_ref()
                    .map(|pc| format!(
                        "object={:?} card={:?} variant={:?}",
                        pc.object_id, pc.card_id, pc.casting_variant
                    ))
                    .unwrap_or_else(|| "none".to_string()),
            );
            match &last_break_reason {
                Some(reason) => println!("STALL: break_reason={reason:?}"),
                None => println!(
                    "STALL: break_reason=unknown (run_ai_actions batch was non-empty; \
                     stall detected on a later empty batch this process did not observe)"
                ),
            }
            // Preserved verbatim: pod-lab's runner.py classifies outcomes by
            // matching this exact substring in stdout — do not reword it.
            // Printed in both the abort and stall cases (kept identical
            // deliberately, see comment above).
            println!(
                "Game did NOT reach GameOver. waiting_for = {:?}",
                state.waiting_for
            );
        }
    }

    println!();
    for (i, p) in state.players.iter().enumerate() {
        let bf_count = state
            .battlefield
            .iter()
            .filter(|oid| {
                state
                    .objects
                    .get(oid)
                    .map(|o| o.owner == PlayerId(i as u8))
                    .unwrap_or(false)
            })
            .count();
        println!(
            "  P{i}  life={:>4}  hand={:>2}  library={:>3}  graveyard={:>3}  battlefield={:>3}",
            p.life,
            p.hand.len(),
            p.library.len(),
            p.graveyard.len(),
            bf_count
        );
    }

    if let Some(path) = dump_actions_path {
        std::fs::write(path, actions_log.join("\n")).expect("write actions dump");
        println!("Dumped {} actions to {path}", actions_log.len());
    }
    if let Some(path) = dump_log_path {
        let json = serde_json::to_string(&game_log).expect("serialize game log");
        std::fs::write(path, json).expect("write game log dump");
        println!("Dumped {} game-log entries to {path}", game_log.len());
    }

    let observation = match run_outcome {
        RunOutcome::Completed => PodObservation::Decided {
            turn: state.turn_number,
            winner: match &state.waiting_for {
                WaitingFor::GameOver { winner } => *winner,
                _ => None,
            },
        },
        RunOutcome::Aborted | RunOutcome::Stalled => {
            censored_observation(state.turn_number, &driver_outcome.exit)
        }
    };
    PlayedGame {
        outcome: run_outcome,
        observation,
        touched_unimplemented: state.unimplemented_oracle_ids.clone(),
        shortcuts,
    }
}

struct PlayedGame {
    outcome: RunOutcome,
    observation: PodObservation,
    touched_unimplemented: BTreeSet<String>,
    shortcuts: ShortcutReport,
}

#[derive(Default)]
struct WatchedCards {
    counts: BTreeMap<(PlayerId, String), WatchedCardCounts>,
}

#[derive(Default)]
struct WatchedCardCounts {
    draws: u64,
    casts: u64,
}

#[derive(serde::Serialize)]
struct WatchedCardCountRow<'a> {
    seat: PlayerId,
    name: &'a str,
    draws: u64,
    casts: u64,
}

impl WatchedCards {
    fn to_json(&self) -> serde_json::Value {
        let seen: BTreeSet<&str> = self.counts.keys().map(|(_, name)| name.as_str()).collect();
        let card_counts: Vec<_> = self
            .counts
            .iter()
            .map(|((seat, name), counts)| WatchedCardCountRow {
                seat: *seat,
                name,
                draws: counts.draws,
                casts: counts.casts,
            })
            .collect();
        serde_json::json!({ "cards_seen": seen, "card_counts": card_counts })
    }
}

/// pod-lab swap-liveness telemetry (loop-3 Q3(b)): scans one driver-loop
/// batch's `AiActionResult`s for `SpellCast`/`CardDrawn` events naming an
/// object whose CURRENT name (resolved via that action's own `r.state`, not
/// a stale/outer snapshot) is in `watch`, counting each event by its own
/// player field and deriving the legacy union from those counts, never
/// the object's owner/current controller or the AI actor. Matches on name,
/// not `CardId`: `CardId` is assigned per
/// physical-card-object at deck load (`deck_loading.rs`), not a stable
/// per-name identity, while every `GameObject` already carries its own
/// resolved `name` — no extra database lookup needed. Pure and unit-tested
/// separately from `play_one_game`'s full game-driving loop; the caller
/// skips calling this entirely when `watch` is empty, so a run that doesn't
/// pass either watch option pays nothing beyond the `is_empty()` check.
/// Unresolvable object names are skipped, as in the legacy union.
fn record_watched_cards(
    results: &[AiActionResult],
    watch: &HashSet<String>,
    watched: &mut WatchedCards,
) {
    for r in results {
        for event in &r.events {
            let (object_id, seat, draws, casts) = match event {
                GameEvent::SpellCast {
                    object_id,
                    controller,
                    ..
                } => (*object_id, *controller, 0, 1),
                GameEvent::CardDrawn {
                    object_id,
                    player_id,
                    ..
                } => (*object_id, *player_id, 1, 0),
                _ => continue,
            };
            if let Some(obj) = r.state.objects.get(&object_id) {
                if watch.contains(&obj.name) {
                    let counts = watched.counts.entry((seat, obj.name.clone())).or_default();
                    counts.draws += draws;
                    counts.casts += casts;
                }
            }
        }
    }
}

/// The most repetitions any loop of the engine's combo corpus had closed when its offer came. A seat
/// past this in one step without an offer is reported as a loop the engine missed.
const OFFER_NEEDS: u32 = 2;

/// The packages of `data/combo-seeds.json`, each by its cards' front-face names.
static COMBO_PACKAGES: LazyLock<Vec<BTreeSet<String>>> = LazyLock::new(|| {
    #[derive(serde::Deserialize)]
    struct Seeds {
        combos: Vec<Combo>,
    }
    #[derive(serde::Deserialize)]
    struct Combo {
        cards: Vec<String>,
    }
    let seeds: Seeds = serde_json::from_str(include_str!("../../../../data/combo-seeds.json"))
        .expect("data/combo-seeds.json holds combos of card names");
    seeds
        .combos
        .iter()
        .map(|combo| {
            combo
                .cards
                .iter()
                .map(|card| front_face(card).to_string())
                .collect()
        })
        .collect()
});

fn front_face(name: &str) -> &str {
    name.split_once(" // ").map_or(name, |(front, _)| front)
}

/// A combo package whose every card is in one seat's deck.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SeatPackage {
    seat: PlayerId,
    cards: BTreeSet<String>,
}

fn packages_held(seat: PlayerId, deck: &PlayerDeckList) -> Vec<SeatPackage> {
    let held: HashSet<&str> = deck
        .main_deck
        .iter()
        .chain(&deck.commander)
        .map(|name| front_face(name))
        .collect();
    COMBO_PACKAGES
        .iter()
        .filter(|cards| cards.iter().all(|card| held.contains(card.as_str())))
        .map(|cards| SeatPackage {
            seat,
            cards: cards.clone(),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
struct Step {
    turn: u32,
    phase: Phase,
}

impl Step {
    fn of(state: &GameState) -> Self {
        Self {
            turn: state.turn_number,
            phase: state.phase,
        }
    }
}

/// A kind of thing a seat can run out of.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Supply {
    /// A token, or a permanent the seat controls but does not own.
    Temporary(String),
    Untapped(String),
    Counter(CounterType),
    /// A nontoken permanent without counters: a counter can bar the next return, as Luminous
    /// Broodmoth's flying counter does.
    Bare(String),
    /// By name, because a drawn card refills a hand to the same size.
    Hand(String),
    /// Cards of the graveyard, exile or the command zone. Not by name, because a loop that mills
    /// its own fuel swaps them.
    Cards(Zone),
    Mana(ManaType),
    Energy,
    /// The source and text of a spell or ability on the stack: paid for, and still to come.
    Stack(Option<String>, Option<String>),
}

/// What a performed repetition returns to: where each of a seat's package cards is and who controls
/// it, the names of the seat's other permanents, and at least as much of each supply, so using up
/// what it already had is no repetition. Life and library are no supply, because the engine offers
/// loops that renew the rest and run them down.
#[derive(Debug)]
struct Snapshot {
    package: Vec<(String, Zone, PlayerId)>,
    others: Vec<String>,
    supplies: BTreeMap<Supply, usize>,
}

impl Snapshot {
    fn of(state: &GameState, seat: PlayerId, cards: &BTreeSet<String>) -> Self {
        let (mut package, mut others) = (Vec::new(), Vec::new());
        let player = &state.players[usize::from(seat.0)];
        let mut supplies = BTreeMap::from([(Supply::Energy, player.energy as usize)]);
        let floating = ManaType::ALL.map(|kind| (kind, player.mana_pool.count_color(kind)));
        supplies.extend(floating.map(|(kind, count)| (Supply::Mana(kind), count)));
        let mut supply = |kind, count| *supplies.entry(kind).or_default() += count;
        for entry in &state.stack {
            let source = state.objects.get(&entry.source_id);
            let text = entry
                .ability()
                .and_then(|ability| ability.description.clone());
            supply(
                Supply::Stack(source.map(|source| source.name.clone()), text),
                1,
            );
        }
        for object in state.objects.values() {
            let name = || object.name.clone();
            if object.zone == Zone::Battlefield && object.controller == seat {
                if object.is_token || object.owner != seat {
                    supply(Supply::Temporary(name()), 1);
                }
                // A loop may bring a package card back tapped, as Reassembling Skeleton's does.
                if !object.tapped && !cards.contains(&object.name) {
                    supply(Supply::Untapped(name()), 1);
                }
                let counters = object.counters(Reader::Outside);
                if counters.is_empty() && !object.is_token {
                    supply(Supply::Bare(name()), 1);
                }
                for (kind, count) in counters {
                    // A -1/-1 counter is spent by putting it on, not by taking it off.
                    if *kind != CounterType::Minus1Minus1 {
                        supply(Supply::Counter(kind.clone()), *count as usize);
                    }
                }
            }
            if object.owner != seat || object.is_token {
                continue;
            }
            match object.zone {
                Zone::Hand => supply(Supply::Hand(name()), 1),
                Zone::Graveyard | Zone::Exile | Zone::Command => {
                    supply(Supply::Cards(object.zone), 1);
                }
                Zone::Library | Zone::Battlefield | Zone::Stack => {}
            }
            if cards.contains(&object.name) {
                package.push((name(), object.zone, object.controller));
            } else if object.zone == Zone::Battlefield {
                others.push(name());
            }
        }
        package.sort();
        others.sort();
        Self {
            package,
            others,
            supplies,
        }
    }

    fn returns_to(&self, old: &Self) -> bool {
        self.package == old.package
            && self.others == old.others
            && old
                .supplies
                .iter()
                .all(|(kind, count)| self.supplies.get(kind).unwrap_or(&0) >= count)
    }
}

/// A package's performed repetitions in the current step: priorities at which the seat's board is
/// back at an earlier priority's snapshot after at least two package cards acted.
#[derive(Debug, Default)]
struct Repetitions {
    /// The step's snapshots since the last repetition, each with the package cards acted since it.
    checkpoints: Vec<(Snapshot, BTreeSet<String>)>,
    count: u32,
}

impl Repetitions {
    fn act(&mut self, card: &str) {
        for (_, acted) in &mut self.checkpoints {
            acted.insert(card.to_string());
        }
    }

    /// Takes the checkpoint of a priority, or counts the repetition it completes.
    fn reach(&mut self, snapshot: Snapshot) {
        match self
            .checkpoints
            .iter()
            .find(|(old, _)| snapshot.returns_to(old))
        {
            // The earliest checkpoint returned to has the most cards acted, so it alone is kept.
            Some((_, acted)) if acted.len() < 2 => {}
            Some(_) => {
                self.count += 1;
                self.checkpoints = vec![(snapshot, BTreeSet::new())];
            }
            None => self.checkpoints.push((snapshot, BTreeSet::new())),
        }
    }
}

/// One seat's package, as the `PODLAB-SHORTCUT` line reports it.
#[derive(Debug, serde::Serialize)]
struct PackageWatch {
    seat: PlayerId,
    cards: BTreeSet<String>,
    /// Whether two of the package's cards have an ability to act with. Without that no loop of it is
    /// counted; with it, a loop that uses only one of them still is not.
    watched: bool,
    /// The turn the seat had cast or played every card of the package.
    assembled_turn: Option<u32>,
    first_repetition: Option<Step>,
    #[serde(skip)]
    played: BTreeSet<String>,
    #[serde(skip)]
    repetitions: Repetitions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
enum OfferFamily {
    Loop,
    Precast,
}

#[derive(Debug, serde::Serialize)]
struct Offer {
    family: OfferFamily,
    #[serde(flatten)]
    step: Step,
    proposer: PlayerId,
    count: IterationCount,
    win_kind: Option<WinKind>,
    predicted_winner: Option<PlayerId>,
    answer: Option<GameAction>,
    responses: Vec<OfferResponse>,
}

#[derive(Debug, serde::Serialize)]
struct OfferResponse {
    seat: PlayerId,
    answer: GameAction,
    zero_place: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
enum Finding {
    /// The seat repeated the package past [`OFFER_NEEDS`] in a step that offered it no shortcut.
    /// Only suspected, because the count cannot tell a loop from plays that run out.
    Undetected {
        seat: PlayerId,
        package: BTreeSet<String>,
        #[serde(flatten)]
        step: Step,
        count: u32,
    },
    /// The proposer declined an offer that names it the winner.
    DeclinedOwnWin {
        seat: PlayerId,
        #[serde(flatten)]
        step: Step,
    },
    /// The responder shortened at its zero place, where no answer is proven to stop the sequence.
    ZeroPlaceUnproven {
        seat: PlayerId,
        #[serde(flatten)]
        step: Step,
    },
    /// The responder shortened at its zero place, then left the proven answer.
    ZeroPlaceNotFollowed {
        seat: PlayerId,
        #[serde(flatten)]
        step: Step,
        expected: Box<GameAction>,
        played: Box<GameAction>,
    },
}

impl Finding {
    fn fails(&self) -> bool {
        match self {
            Self::Undetected { .. } => false,
            Self::DeclinedOwnWin { .. }
            | Self::ZeroPlaceUnproven { .. }
            | Self::ZeroPlaceNotFollowed { .. } => true,
        }
    }
}

#[derive(Debug, Default, serde::Serialize)]
struct ShortcutReport {
    packages: Vec<PackageWatch>,
    offers: Vec<Offer>,
    findings: Vec<Finding>,
}

/// Shortcut telemetry over the driver's batches: which packages are assembled and repeated, which
/// shortcuts are offered, how each is answered, and what `--shortcut-check` finds.
struct ShortcutWatch {
    /// The state the next result acted on.
    pre: GameState,
    step: Step,
    /// The proposers of the offers seen in `step`.
    offered: HashSet<PlayerId>,
    /// The rest of the proven answer each zero-place shorten owes.
    owed: HashMap<PlayerId, VecDeque<GameAction>>,
    report: ShortcutReport,
}

/// Whether at least two of the package's cards have an activated or triggered ability of their own,
/// or create a delayed triggered one (CR 603.7).
fn two_cards_can_act(state: &GameState, package: &SeatPackage) -> bool {
    let able: HashSet<&str> = state
        .objects
        .values()
        .filter(|object| object.owner == package.seat && package.cards.contains(&object.name))
        .filter(|object| {
            let mut abilities = object.base_abilities.iter();
            !object.base_trigger_definitions.is_empty()
                || abilities.any(|ability| {
                    ability.kind == AbilityKind::Activated
                        || matches!(*ability.effect, Effect::CreateDelayedTrigger { .. })
                })
        })
        .map(|object| object.name.as_str())
        .collect();
    able.len() >= 2
}

impl ShortcutWatch {
    fn new(state: &GameState, packages: &[SeatPackage]) -> Self {
        let mut watch = Self {
            pre: state.clone(),
            step: Step::of(state),
            offered: HashSet::new(),
            owed: HashMap::new(),
            report: ShortcutReport {
                packages: packages
                    .iter()
                    .map(|package| PackageWatch {
                        seat: package.seat,
                        cards: package.cards.clone(),
                        watched: two_cards_can_act(state, package),
                        assembled_turn: None,
                        first_repetition: None,
                        played: BTreeSet::new(),
                        repetitions: Repetitions::default(),
                    })
                    .collect(),
                ..ShortcutReport::default()
            },
        };
        watch.take_checkpoints(state);
        watch
    }

    fn observe(
        &mut self,
        results: &[AiActionResult],
        configs: &HashMap<PlayerId, AiConfig>,
        session: &Arc<AiSession>,
    ) {
        let Some(last) = results.last() else {
            return;
        };
        let before = std::mem::replace(&mut self.pre, last.state.clone());
        let mut pre = &before;
        for result in results {
            let step = Step::of(&result.state);
            if step != self.step {
                self.end_step();
                self.step = step;
            }
            self.record_answer(pre, &result.action, configs, session);
            self.record_plays(pre, result);
            self.take_checkpoints(&result.state);
            self.record_offer(pre, &result.state);
            pre = &result.state;
        }
    }

    fn into_report(mut self) -> ShortcutReport {
        self.end_step();
        self.report
    }

    fn end_step(&mut self) {
        for package in &mut self.report.packages {
            let count = std::mem::take(&mut package.repetitions).count;
            if count > OFFER_NEEDS && !self.offered.contains(&package.seat) {
                self.report.findings.push(Finding::Undetected {
                    seat: package.seat,
                    package: package.cards.clone(),
                    step: self.step,
                    count,
                });
            }
        }
        self.offered.clear();
    }

    /// Records the package cards `result` cast, played, or used an ability of.
    fn record_plays(&mut self, pre: &GameState, result: &AiActionResult) {
        let post = &result.state;
        // A source sacrificed as its ability's cost may be named only by the earlier state.
        let name_of = |id| {
            let object = post.objects.get(&id).or_else(|| pre.objects.get(&id))?;
            Some(object.name.as_str())
        };
        // A trigger emits no activation event, so an ability is read from the stack entry it made.
        for entry in &post.stack {
            if matches!(entry.kind, StackEntryKind::Spell { .. })
                || pre.stack.iter().any(|old| old.id == entry.id)
            {
                continue;
            }
            if let Some(name) = name_of(entry.source_id) {
                self.act(entry.controller, name);
            }
        }
        for event in &result.events {
            match event {
                // CR 605.3b: a mana ability makes no stack entry.
                GameEvent::AbilityActivated {
                    source_id,
                    player_id,
                    stack_entry: None,
                    ..
                } => {
                    if let Some(name) = name_of(*source_id) {
                        self.act(*player_id, name);
                    }
                }
                GameEvent::SpellCast {
                    object_id,
                    controller: seat,
                    ..
                }
                | GameEvent::LandPlayed {
                    object_id,
                    player_id: seat,
                    ..
                } => {
                    if let Some(name) = name_of(*object_id) {
                        self.play(*seat, name);
                    }
                }
                _ => {}
            }
        }
    }

    fn packages_with<'a>(
        &'a mut self,
        seat: PlayerId,
        name: &'a str,
    ) -> impl Iterator<Item = &'a mut PackageWatch> {
        self.report
            .packages
            .iter_mut()
            .filter(move |package| package.seat == seat && package.cards.contains(name))
    }

    fn act(&mut self, seat: PlayerId, name: &str) {
        for package in self.packages_with(seat, name) {
            package.repetitions.act(name);
        }
    }

    fn play(&mut self, seat: PlayerId, name: &str) {
        let turn = self.step.turn;
        for package in self.packages_with(seat, name) {
            package.played.insert(name.to_string());
            if package.played.len() == package.cards.len() {
                package.assembled_turn.get_or_insert(turn);
            }
        }
    }

    /// Only a priority is a checkpoint: a prompt inside a repetition would count it again.
    fn take_checkpoints(&mut self, state: &GameState) {
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        let packages = self.report.packages.iter_mut();
        for package in packages.filter(|package| package.watched) {
            package
                .repetitions
                .reach(Snapshot::of(state, package.seat, &package.cards));
            if package.repetitions.count > 0 {
                package.first_repetition.get_or_insert(self.step);
            }
        }
    }

    fn record_offer(&mut self, pre: &GameState, post: &GameState) {
        let (family, proposer, count, win_kind, predicted_winner) = match &post.waiting_for {
            WaitingFor::LoopShortcut {
                proposer,
                predicted_winner,
                certificate,
                schema,
                ..
            } => (
                OfferFamily::Loop,
                *proposer,
                schema.iteration_count.clone(),
                certificate.win_kind,
                *predicted_winner,
            ),
            WaitingFor::PrecastCopyShortcutOffer {
                proposer,
                route_count,
                ..
            } => (
                OfferFamily::Precast,
                *proposer,
                IterationCount::Fixed(u32::from(*route_count)),
                None,
                None,
            ),
            _ => return,
        };
        self.offered.insert(proposer);
        if pre.waiting_for != post.waiting_for {
            self.report.offers.push(Offer {
                family,
                step: self.step,
                proposer,
                count,
                win_kind,
                predicted_winner,
                answer: None,
                responses: Vec::new(),
            });
        }
    }

    /// Records the acting seat's `action` at a shortcut window, or against the answer it owes.
    fn record_answer(
        &mut self,
        pre: &GameState,
        action: &GameAction,
        configs: &HashMap<PlayerId, AiConfig>,
        session: &Arc<AiSession>,
    ) {
        let Some(seat) = pre.waiting_for.acting_player() else {
            return;
        };
        let step = Step::of(pre);
        if let Some(mut owed) = self.owed.remove(&seat) {
            match owed.pop_front() {
                Some(expected) if expected != *action => {
                    self.report.findings.push(Finding::ZeroPlaceNotFollowed {
                        seat,
                        step,
                        expected: expected.into(),
                        played: action.clone().into(),
                    });
                }
                Some(_) => {
                    self.owed.insert(seat, owed);
                }
                None => {}
            }
        }
        match &pre.waiting_for {
            WaitingFor::LoopShortcut {
                predicted_winner, ..
            } => {
                if *predicted_winner == Some(seat) && *action == GameAction::DeclineShortcut {
                    self.report
                        .findings
                        .push(Finding::DeclinedOwnWin { seat, step });
                }
                self.record_proposer_answer(action);
            }
            WaitingFor::PrecastCopyShortcutOffer { .. } => self.record_proposer_answer(action),
            WaitingFor::RespondToShortcut { .. }
            | WaitingFor::RespondToPrecastCopyShortcut { .. } => {
                let zero_place =
                    zero_place_shorten(pre, seat).is_some_and(|(shorten, _)| shorten == *action);
                if zero_place {
                    match zero_place_answer(pre, seat, &configs[&seat], session) {
                        Some((_, answer)) => {
                            self.owed.insert(seat, answer.into());
                        }
                        None => self
                            .report
                            .findings
                            .push(Finding::ZeroPlaceUnproven { seat, step }),
                    }
                }
                if let Some(offer) = self.report.offers.last_mut() {
                    offer.responses.push(OfferResponse {
                        seat,
                        answer: action.clone(),
                        zero_place,
                    });
                }
            }
            _ => {}
        }
    }

    fn record_proposer_answer(&mut self, action: &GameAction) {
        if let Some(offer) = self.report.offers.last_mut() {
            offer.answer = Some(action.clone());
        }
    }
}

/// Runs `play` once per entry in `games`, isolating panics per game (Tier 1
/// item 2) so one bad game (this binary has real `unwrap()`/`expect()` calls,
/// including deep in the AI search path) can't take down the rest of the
/// batch. `play` is responsible for printing and flushing that game's own
/// output; this function supplies panic isolation and, on panic, prints (and
/// flushes) the `GAME <label> PANICKED: <message>` line pod-lab's harness can
/// key off. `label` extracts a short, printable identifier from `T` for that
/// line without requiring `T: Display`. A quiet panic hook is installed for
/// the duration of the batch so an in-batch panic doesn't dump a (potentially
/// large, Debug-formatted game state) default panic report to stderr — it's
/// restored afterward, so single-game mode (which never calls this) and
/// anything the process does after the batch are unaffected.
fn run_batch_isolated<T>(games: &[T], label: impl Fn(&T) -> String, mut play: impl FnMut(&T)) {
    let _panic_hook_guard = PanicHookGuard::install(Box::new(|info| {
        eprintln!("panic (isolated to one batch game): {info}");
    }));

    for game in games {
        // The whole per-game step — including reporting the panic itself — is
        // inside this outer boundary. `println!`/`flush` panic on a genuine
        // I/O failure (e.g. a broken stdout pipe, plausible under an external
        // process harness), and without this wrapper that would break out of
        // the loop before the next game or the hook restore below ran,
        // silently defeating the isolation this function exists to provide.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(game)));
            if let Err(payload) = result {
                println!(
                    "GAME {} PANICKED: {}",
                    label(game),
                    panic_message(&*payload)
                );
                let _ = std::io::stdout().flush();
            }
        }));
    }
}

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

/// Restores the process-wide panic hook even if batch-loop plumbing unwinds.
struct PanicHookGuard(Option<PanicHook>);

impl PanicHookGuard {
    fn install(temporary_hook: PanicHook) -> Self {
        let previous_hook = std::panic::take_hook();
        std::panic::set_hook(temporary_hook);
        Self(Some(previous_hook))
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        if let Some(previous_hook) = self.0.take() {
            std::panic::set_hook(previous_hook);
        }
    }
}

/// Best-effort extraction of a human-readable message from a `catch_unwind`
/// payload. `panic!`/`unwrap`/`expect` payloads are `&str` or `String` in
/// every case this codebase produces; anything else (a custom `panic_any`
/// payload) falls back to a fixed placeholder rather than failing to report.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Reads an opt-in dump-destination env var once at startup. Absence is a
/// valid "not capturing" state; any other error (e.g. invalid Unicode) is a
/// misconfiguration and must not silently disable capture.
fn read_dump_env(key: &str) -> Option<String> {
    std::env::var(key)
        .map(Some)
        .or_else(|e| match e {
            std::env::VarError::NotPresent => Ok(None),
            e => Err(e),
        })
        .expect("invalid Unicode in dump-destination env var")
}

/// Parses a `--difficulty` / `--difficulty-pK` value (`flag` names which, for
/// the error message). Delegates the actual label→enum mapping to
/// `AiDifficulty::from_label` (the crate's single authority — see its doc
/// comment) so this binary's understanding of each label can never drift from
/// every other transport that parses one. Unlike `from_label` itself, which
/// silently downgrades an unrecognized label to `Medium`, an unrecognized
/// label here is a hard startup error: silently running a garbled
/// `--difficulty` value would poison an entire batch of games with a
/// mislabeled skill tier with no indication anything went wrong (phase#6080
/// diagnosis; pod-lab gauntlet plan §3.8/§4.5, whose local tier-echo guard
/// exists precisely because this class of silent downgrade was possible).
fn parse_difficulty_checked(flag: &str, s: &str) -> Result<AiDifficulty, String> {
    if !ACCEPTED_DIFFICULTY_LABELS
        .iter()
        .any(|label| label.eq_ignore_ascii_case(s.trim()))
    {
        return Err(format!(
            "error: unrecognized {flag} {s:?}; accepted values: {}",
            ACCEPTED_DIFFICULTY_LABELS.join(", ")
        ));
    }
    Ok(AiDifficulty::from_label(s))
}

/// Parses a `--seed` value. A non-numeric seed is an `Err`, never a silent
/// fallback to the default seed (which would run a different game than asked).
fn parse_seed(s: &str) -> Result<u64, String> {
    s.trim()
        .parse::<u64>()
        .map_err(|_| format!("error: --seed {s:?} must be a non-negative integer"))
}

/// Validates an `--action-cap` value: a positive integer (whitespace trimmed).
/// A garbled cap (non-numeric, or zero) would either silently keep the built-in
/// default or abort every game on the first batch — both the same silent-poison
/// failure class `parse_difficulty_checked` guards against — so it is returned as an
/// `Err` that `parse_cli` propagates as a hard startup error rather than falling back.
fn parse_action_cap_checked(s: &str) -> Result<usize, String> {
    match s.trim().parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "error: --action-cap {s:?} must be a positive integer"
        )),
    }
}

/// Parses a `--players` value: a seat count the Commander preset admits.
/// CR 903.2: a Commander game may be a two-player game or a multiplayer game
/// (default multiplayer setup: Free-for-All). The admitted range is the engine
/// registry's (`FormatConfig::commander()`), and the bound itself is
/// `FormatConfig::validate_for_player_count`'s — this only turns the text into
/// a number. Same hard-fail discipline as `parse_action_cap_checked`: a
/// malformed or out-of-range value is an `Err`, never a fallback to the default.
fn parse_player_count(s: &str) -> Result<u8, String> {
    let commander = FormatConfig::commander();
    let players = s.trim().parse::<u8>().map_err(|_| {
        format!(
            "error: --players {s:?} must be a seat count in {}..={}",
            commander.min_players, commander.max_players
        )
    })?;
    commander
        .validate_for_player_count(players)
        .map_err(|e| format!("error: --players {s:?}: {e}"))?;
    Ok(players)
}

/// Resolves a parameterized `--<axis>-pK <value>` seat override. `suffix` is the
/// text after the flag stem, so errors echo the flag exactly as typed; `value` is
/// the following CLI argument, if present. Mirrors the hard-fail discipline of
/// `parse_difficulty_checked` / `parse_action_cap_checked`: a non-numeric or
/// out-of-range (`>= players`) seat index,
/// or a missing label, is a startup error rather than a silently dropped flag —
/// which previously also swallowed the label arg, cascading it into the
/// catch-all. Label validity is delegated to `parse_difficulty_checked` by the caller.
/// `players` is a validated seat count (`parse_player_count` /
/// `DEFAULT_PLAYERS`, so ≥ 2). `parse_cli` calls this after the argument loop
/// so the check doesn't depend on argument order.
fn parse_seat_override<'a>(
    flag: &str,
    suffix: &str,
    value: Option<&'a str>,
    players: u8,
) -> Result<(usize, &'a str), String> {
    let idx = suffix
        .parse::<usize>()
        .ok()
        .filter(|&i| i < usize::from(players))
        .ok_or_else(|| {
            format!(
                "error: {flag}{suffix}: seat index must be 0..={}",
                players - 1
            )
        })?;
    let label = value
        .filter(|value| !value.trim().is_empty() && !value.starts_with("--"))
        .ok_or_else(|| format!("error: {flag}{suffix} requires a value"))?;
    Ok((idx, label))
}

fn parse_bracket(label: &str) -> Result<CommanderBracketTier, String> {
    CommanderBracketTier::from_label(label).ok_or_else(|| {
        format!(
            "error: unrecognized bracket {label:?}; accepted values: {}",
            ACCEPTED_BRACKET_LABELS.join(", ")
        )
    })
}

fn parse_coverage_floor(value: &str) -> Result<u8, String> {
    value
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|percent| *percent <= 100)
        .ok_or_else(|| {
            format!("error: --coverage-floor {value:?} must be an integer from 0 to 100")
        })
}

/// Parses one non-blank `--games-file` line: `<seed>,<difficulty>[,<table>]`. Pure and
/// unit-tested; the caller decides how to report a failure. Difficulty labels
/// are validated against the same `ACCEPTED_DIFFICULTY_LABELS` table
/// `--difficulty` uses (via `AiDifficulty::from_label`), so a games-file typo
/// hard-fails exactly like a CLI typo — never silently downgrades to Medium.
fn parse_games_file_line(line: &str) -> Result<BatchGame, String> {
    let (seed_str, rest) = line.split_once(',').ok_or_else(|| {
        format!("malformed games-file line (expected `seed,difficulty[,table]`): {line:?}")
    })?;
    let (label_str, table_str) = match rest.split_once(',') {
        Some((label, table)) => (label, Some(table)),
        None => (rest, None),
    };
    let seed = seed_str.trim().parse::<u64>().map_err(|_| {
        format!("games-file line {line:?}: seed {seed_str:?} is not a valid non-negative integer")
    })?;
    let label = label_str.trim();
    if !ACCEPTED_DIFFICULTY_LABELS
        .iter()
        .any(|l| l.eq_ignore_ascii_case(label))
    {
        return Err(format!(
            "games-file line {line:?}: unrecognized difficulty {label:?}; accepted values: {}",
            ACCEPTED_DIFFICULTY_LABELS.join(", ")
        ));
    }
    let table = table_str
        .map(|table| {
            table.trim().parse::<u32>().map_err(|_| {
                format!(
                    "games-file line {line:?}: table {table:?} is not a valid non-negative integer"
                )
            })
        })
        .transpose()?;
    Ok(BatchGame {
        seed,
        difficulty: AiDifficulty::from_label(label),
        table,
    })
}

/// Reads and parses a whole `--games-file`: one `seed,difficulty[,table]` game per
/// non-blank line. Any malformed line fails the whole file (see
/// `parse_games_file_line`'s doc) rather than skipping it, so a typo can't
/// silently shrink or corrupt a batch.
fn parse_games_file(path: &str) -> Result<Vec<BatchGame>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read games-file {path:?}: {e}"))?;
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(parse_games_file_line)
        .collect()
}

/// End-of-run disposition, derived purely from whether the action cap was hit
/// and where `waiting_for` parked. Drives both the epilogue text and the exit
/// code. Abort takes precedence: `(aborted, GameOver)` is narrowly reachable —
/// if the game-ending action is exactly the last of the remaining budget, the
/// batch fills `remaining` by count with no break reason and `run_driver_loop`
/// returns `DriverExit::CapReached` on a `GameOver` state — and it is
/// deliberately folded into `Aborted` rather than given a fourth state (exit
/// code 2 either way; reporting the abort is more self-consistent than claiming
/// a clean finish for a run the cap cut short).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunOutcome {
    Completed,
    Aborted,
    Stalled,
}

fn classify_run_outcome(aborted: bool, waiting_for: &WaitingFor) -> RunOutcome {
    match (aborted, waiting_for) {
        (true, _) => RunOutcome::Aborted,
        (false, WaitingFor::GameOver { .. }) => RunOutcome::Completed,
        (false, _) => RunOutcome::Stalled,
    }
}

/// Builds the `players`-seat commander `GameState` this driver plays, from a
/// resolved deck payload. Single authority for this bin's setup sequence —
/// `main()` and the setup regression test below both call this, so the two
/// can never drift apart.
///
/// Loads through the canonical `load_and_hydrate_decks` init path shared with
/// `engine-wasm/src/lib.rs`, `replay.rs` and `server-core/src/session.rs`, so
/// dual-faced cards get their back faces and `state.all_card_names` (a
/// `#[serde(skip)]` field, so it is never restored by deserialization) is
/// populated. Without the pool, `NamedChoice { choice_type: CardName, .. }`
/// candidate generation (`ai_support::candidate_actions` ->
/// `card_name_choice_candidates`) sees an empty `all_card_names` and returns
/// zero legal actions — a permanent AI stall the first time an opponent's
/// card triggers a "name a card" choice.
///
/// `loop_detection` decides whether the game records play and offers shortcuts (CR 733.2a).
fn build_game_state(
    db: &CardDatabase,
    payload: &DeckPayload,
    players: u8,
    seed: u64,
    loop_detection: LoopDetectionMode,
) -> GameState {
    let mut state = GameState::new(FormatConfig::commander(), players, seed);
    state.set_match_config(MatchConfig {
        loop_detection,
        ..MatchConfig::default()
    });
    load_and_hydrate_decks(&mut state, payload, Some(db));
    state
}

/// Builds one seat's `AiConfig` for a single game. Single authority for this
/// bin's per-seat AI configuration — `play_one_game` calls it once per seat and
/// the regression test below asserts its one load-bearing invariant.
///
/// EVERY seat runs in MEASUREMENT mode (`AiConfig::into_measurement`), which
/// disables the wall-clock search deadline (`AI_SEARCH_TIME_BUDGET_MS`, default
/// 1500ms) so search is bounded SOLELY by `max_nodes`/`max_depth`. This is
/// required for reproducibility, not a benchmarking nicety: an interactive
/// (wall-clock-bounded) search truncates to a degraded best-so-far result the
/// moment `Deadline::expired()` fires, and whether it fires on a given decision
/// depends on how fast the process happens to be running at that instant — NOT
/// on `(seed, difficulty, feed)`. A `--games-file` batch process is measurably
/// slower on its Nth game (warmer allocator, more resident state) than a fresh
/// single-game process, so the SAME game played 3rd in a batch could expire the
/// deadline on a mid-game decision that the solo run completed in full, pick a
/// different move, and diverge — the exact cross-game non-determinism the
/// pod-lab equivalence gate caught (a game that wins solo stalling at turn 60 in
/// batch). Measurement mode makes every decision a pure function of the game's
/// inputs, so batch game N is bit-identical to the same game run solo. This
/// mirrors the established `duel_suite::run` batch harness, which builds its
/// config with `.into_measurement(seed)` for the same "eliminate wall-clock
/// flake" reason. `seed` is the per-game seed, itself fully determined by the
/// game's inputs; the value inside `ExecutionMode::Measurement { seed }` only
/// tags the mode — the search's determinization entropy is derived from game
/// state (`search.rs`), not from this seed.
///
/// `run_context` (see its doc) is a required parameter, not an implicit
/// always-on: `RunContext::Measurement` calls `.into_measurement(seed)` as
/// before; `RunContext::Interactive` leaves the wall-clock deadline in
/// place. `parse_cli` constructs `RunContext::Interactive` for a solo
/// invocation with no measurement override, and `RunContext::Measurement`
/// for `--games-file` batches or the `PHASE_AI_MEASUREMENT` override.
///
/// `players` is the table's seat count, which `create_config_for_players`
/// scales search by.
fn build_seat_config(
    difficulty: AiDifficulty,
    players: u8,
    seed: u64,
    run_context: RunContext,
) -> AiConfig {
    let config = create_config_for_players(difficulty, Platform::Native, players);
    match run_context {
        RunContext::Measurement => config.into_measurement(seed),
        RunContext::Interactive => config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::ai_support::candidate_actions;
    use engine::game::game_object::GameObject;
    use engine::types::ability::ChoiceType;
    use engine::types::identifiers::{CardId, ObjectId};
    use phase_ai::pod::feed::select_commander_decks;
    use std::sync::{Arc, Mutex};

    struct TempFileGuard(PathBuf);

    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn temp_games_file_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ai_commander_{name}_{}_{:?}.txt",
            std::process::id(),
            std::thread::current().id()
        ))
    }

    /// Minimal two-card fixture (one legendary creature, one basic land) so the
    /// setup-path regression test below doesn't depend on the full card-data.json
    /// corpus. Mirrors the schema used by `deck_loading`'s own `snow_basics_db`
    /// test fixture.
    fn fixture_db() -> CardDatabase {
        let json = serde_json::json!({
            "test commander": {
                "name": "Test Commander",
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": ["Legendary"],
                    "core_types": ["Creature"],
                    "subtypes": ["Human"]
                },
                "power": { "type": "Fixed", "value": 2 },
                "toughness": { "type": "Fixed", "value": 2 },
                "loyalty": null, "defense": null,
                "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [],
                "color_override": null, "scryfall_oracle_id": null
            },
            "test land": {
                "name": "Test Land",
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": ["Basic"],
                    "core_types": ["Land"],
                    "subtypes": ["Plains"]
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [],
                "color_override": null, "scryfall_oracle_id": null
            }
        })
        .to_string();
        CardDatabase::from_json_str(&json).expect("ai_commander test fixture parses")
    }

    /// Regression test for the gap fixed alongside this test: `build_game_state`
    /// (called by `main()`) builds the commander `GameState` (four seats here)
    /// from a resolved deck payload and must set `state.all_card_names`, the
    /// `#[serde(skip)]` field `NamedChoice { choice_type: CardName, .. }`
    /// candidate generation reads (see
    /// `ai_support::candidates::card_name_choice_candidates`, which returns an
    /// empty candidate list — a permanent AI stall — whenever `all_card_names`
    /// is empty). This calls the bin's actual setup function (not a duplicated
    /// copy of it) and asserts a `NamedChoice{CardName}` prompt yields a
    /// non-empty candidate set afterward, mirroring `candidates.rs`'s
    /// `named_card_choice_uses_bounded_in_game_names` test and the restore-path
    /// guard in `printed_cards.rs`.
    #[test]
    fn setup_populates_all_card_names_for_named_choice_candidates() {
        let db = fixture_db();
        let seat = PlayerDeckList {
            main_deck: vec!["Test Land".to_string(); 10],
            commander: vec!["Test Commander".to_string()],
            ..Default::default()
        };
        let deck_list = DeckList {
            player: seat.clone(),
            opponent: seat.clone(),
            ai_decks: vec![seat.clone(), seat],
            ..Default::default()
        };
        let payload: DeckPayload = resolve_deck_list(&db, &ComboTable::default(), &deck_list);

        // Calls the same setup function `main()` uses — if `build_game_state`
        // ever drops back to a loader that skips the card-name pool, this test
        // fails instead of silently passing against a duplicated copy.
        let mut state = build_game_state(&db, &payload, 4, 42, LoopDetectionMode::Off);

        assert!(
            !state.all_card_names.is_empty(),
            "setup must populate all_card_names right after deck loading"
        );

        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(1),
            choice_type: ChoiceType::card_name(),
            options: Vec::new(),
            source: None,
            persist_player: None,
        };
        let actions = candidate_actions(&state);
        assert!(
            !actions.is_empty(),
            "NamedChoice{{CardName}} must yield candidates once all_card_names is populated"
        );
    }

    /// Regression for the cross-game state-leakage defect (pod-lab equivalence
    /// gate; PR phase-rs/phase#6252): a game that won solo stalled at turn 60
    /// when played 3rd in a `--games-file` batch. Root cause was NOT a leaked
    /// counter/cache but the interactive wall-clock search deadline
    /// (`AI_SEARCH_TIME_BUDGET_MS`): a slower Nth-in-batch process expired it on
    /// a mid-game decision the fresh solo process completed, diverging the game.
    /// `build_seat_config` fixes this by running every seat in MEASUREMENT mode,
    /// which disables the wall-clock deadline (search bounded solely by
    /// node/depth — see `search.rs` / `planner::PlannerServices::with_deadline`,
    /// both gated on `execution_mode.is_measurement()`), making each decision a
    /// pure function of the game's inputs. This asserts the invariant
    /// deterministically (no card-data / no real game needed): against the
    /// unfixed code (`ExecutionMode::Interactive`) it fails, catching any future
    /// regression that drops measurement mode and reintroduces wall-clock flake.
    #[test]
    fn seat_config_runs_in_measurement_mode_for_batch_reproducibility() {
        for difficulty in [
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
        ] {
            let config = build_seat_config(
                difficulty,
                DEFAULT_PLAYERS,
                95_000_004,
                RunContext::Measurement,
            );
            assert!(
                config.execution_mode.is_measurement(),
                "{difficulty:?} seat must run in measurement mode so a batched \
                 game is bit-identical to the same game run solo; interactive \
                 mode makes search wall-clock-dependent and non-reproducible \
                 under batch load"
            );
        }
    }

    /// Companion to the assertion above: `Interactive` must leave the
    /// wall-clock deadline in place (i.e. NOT call `into_measurement`).
    /// `parse_cli` constructs `RunContext::Interactive` for the default solo
    /// route; pinning both directions here means routing can't silently
    /// collapse `Interactive` into `Measurement` (or vice versa) without a
    /// red test.
    #[test]
    fn seat_config_leaves_interactive_mode_wall_clock_bounded() {
        for difficulty in [
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
        ] {
            let config = build_seat_config(
                difficulty,
                DEFAULT_PLAYERS,
                95_000_004,
                RunContext::Interactive,
            );
            assert!(
                !config.execution_mode.is_measurement(),
                "{difficulty:?} seat under RunContext::Interactive must NOT run in \
                 measurement mode; collapsing it into Measurement would defeat the \
                 whole point of having the two variants"
            );
        }
    }

    /// Building-block test for `record_watched_cards` (loop-3 Q3(b)): proves
    /// the matcher (a) recognizes both `SpellCast` and `CardDrawn` events,
    /// (b) resolves the watched name via the object's *current* `r.state`
    /// rather than any fixed name table, and (c) is selective — an event
    /// naming an object outside `watch`, and an event of an unrelated
    /// variant entirely, must both be no-ops rather than getting recorded.
    #[test]
    fn record_watched_cards_matches_spell_cast_and_card_drawn_by_name() {
        let mut state = GameState::new(FormatConfig::commander(), 4, 1);
        let cast_obj = ObjectId(100);
        let drawn_obj = ObjectId(101);
        let unwatched_obj = ObjectId(102);
        state.objects.insert(
            cast_obj,
            GameObject::new(
                cast_obj,
                CardId(100),
                PlayerId(0),
                "Lightning Bolt".to_string(),
                Zone::Stack,
            ),
        );
        state.objects.insert(
            drawn_obj,
            GameObject::new(
                drawn_obj,
                CardId(101),
                PlayerId(0),
                "Sol Ring".to_string(),
                Zone::Hand,
            ),
        );
        state.objects.insert(
            unwatched_obj,
            GameObject::new(
                unwatched_obj,
                CardId(102),
                PlayerId(0),
                "Forest".to_string(),
                Zone::Battlefield,
            ),
        );

        let watch: HashSet<String> = ["Lightning Bolt".to_string(), "Sol Ring".to_string()]
            .into_iter()
            .collect();
        let mut watched = WatchedCards::default();

        let results = vec![
            AiActionResult {
                action: GameAction::PassPriority,
                state: state.clone(),
                events: vec![GameEvent::SpellCast {
                    card_id: CardId(100),
                    controller: PlayerId(0),
                    object_id: cast_obj,
                    cast_mana_value: None,
                    cast_mana_spent: None,
                    cast_incarnation: None,
                    linked_exile: Vec::new(),
                }],
                log_entries: Vec::new(),
            },
            AiActionResult {
                action: GameAction::PassPriority,
                state: state.clone(),
                events: vec![
                    GameEvent::CardDrawn {
                        player_id: PlayerId(0),
                        object_id: drawn_obj,
                        nth_in_turn: 1,
                        nth_in_step: 1,
                    },
                    // Drawn but not watched, and an unrelated event variant —
                    // both must be ignored, not just the watched ones matched.
                    GameEvent::CardDrawn {
                        player_id: PlayerId(0),
                        object_id: unwatched_obj,
                        nth_in_turn: 2,
                        nth_in_step: 2,
                    },
                    GameEvent::PriorityPassed {
                        player_id: PlayerId(0),
                    },
                    GameEvent::CardDrawn {
                        player_id: PlayerId(0),
                        object_id: ObjectId(999),
                        nth_in_turn: 3,
                        nth_in_step: 3,
                    },
                ],
                log_entries: Vec::new(),
            },
        ];

        record_watched_cards(&results, &watch, &mut watched);

        assert_eq!(
            watched.to_json(),
            serde_json::json!({
                "cards_seen": ["Lightning Bolt", "Sol Ring"],
                "card_counts": [
                    {"seat": 0, "name": "Lightning Bolt", "draws": 0, "casts": 1},
                    {"seat": 0, "name": "Sol Ring", "draws": 1, "casts": 0}
                ]
            })
        );
    }

    #[test]
    fn record_watched_cards_is_a_noop_on_empty_results() {
        let watch: HashSet<String> = ["Lightning Bolt".to_string()].into_iter().collect();
        let mut watched = WatchedCards::default();
        record_watched_cards(&[], &watch, &mut watched);
        assert_eq!(
            watched.to_json(),
            serde_json::json!({"cards_seen": [], "card_counts": []})
        );
    }

    #[test]
    fn watched_counts_use_event_seats_and_accumulate_across_batches() {
        let name = "Xira, the Golden Sting";
        let args: Vec<String> = ["ai-commander", "--watch-card", name]
            .into_iter()
            .map(str::to_string)
            .collect();
        let watch = parse_cli(&args, true).unwrap().watch_cards;
        let mut state = GameState::new(FormatConfig::commander(), 4, 1);
        let object_id = ObjectId(100);
        let mut object = GameObject::new(
            object_id,
            CardId(100),
            PlayerId(0),
            name.to_string(),
            Zone::Stack,
        );
        // Neither the owner nor the current controller determines the event seat.
        object.controller = PlayerId(1);
        state.objects.insert(object_id, object);
        let result = AiActionResult {
            action: GameAction::PassPriority,
            state,
            events: vec![
                GameEvent::SpellCast {
                    card_id: CardId(100),
                    controller: PlayerId(3),
                    object_id,
                    cast_mana_value: None,
                    cast_mana_spent: None,
                    cast_incarnation: None,
                    linked_exile: Vec::new(),
                },
                GameEvent::CardDrawn {
                    player_id: PlayerId(2),
                    object_id,
                    nth_in_turn: 1,
                    nth_in_step: 1,
                },
                GameEvent::SpellCast {
                    card_id: CardId(100),
                    controller: PlayerId(0),
                    object_id,
                    cast_mana_value: None,
                    cast_mana_spent: None,
                    cast_incarnation: None,
                    linked_exile: Vec::new(),
                },
                GameEvent::CardDrawn {
                    player_id: PlayerId(1),
                    object_id,
                    nth_in_turn: 1,
                    nth_in_step: 1,
                },
            ],
            log_entries: Vec::new(),
        };
        let mut watched = WatchedCards::default();
        for _ in 0..2 {
            record_watched_cards(std::slice::from_ref(&result), &watch, &mut watched);
        }
        assert_eq!(
            watched.to_json(),
            serde_json::json!({
                "cards_seen": [name],
                "card_counts": [
                    {"seat": 0, "name": name, "draws": 0, "casts": 2},
                    {"seat": 1, "name": name, "draws": 2, "casts": 0},
                    {"seat": 2, "name": name, "draws": 2, "casts": 0},
                    {"seat": 3, "name": name, "draws": 0, "casts": 2}
                ]
            })
        );

        // A new game's accumulator and an empty watch set cannot inherit counts.
        let mut next_game = WatchedCards::default();
        record_watched_cards(&[result], &HashSet::new(), &mut next_game);
        assert_eq!(
            next_game.to_json(),
            serde_json::json!({"cards_seen": [], "card_counts": []})
        );
    }

    #[test]
    fn parse_action_cap_accepts_positive_integer() {
        assert_eq!(parse_action_cap_checked("50000"), Ok(50000));
        assert_eq!(parse_action_cap_checked("  7 "), Ok(7));
    }

    #[test]
    fn parse_action_cap_rejects_zero_and_non_numeric() {
        assert!(parse_action_cap_checked("0").is_err());
        assert!(parse_action_cap_checked("-5").is_err());
        assert!(parse_action_cap_checked("abc").is_err());
        assert!(parse_action_cap_checked("").is_err());
    }

    #[test]
    fn parse_seat_override_rejects_non_numeric_index() {
        assert!(parse_seat_override("--difficulty-p", "x", Some("Hard"), 4).is_err());
    }

    #[test]
    fn parse_seat_override_rejects_out_of_range_index() {
        assert!(parse_seat_override("--difficulty-p", "4", Some("Hard"), 4).is_err());
        assert!(parse_seat_override("--difficulty-p", "9", Some("Hard"), 4).is_err());
        assert!(parse_seat_override("--difficulty-p", "5", Some("Hard"), 5).is_err());
    }

    #[test]
    fn parse_seat_override_requires_a_label_value() {
        assert!(parse_seat_override("--difficulty-p", "2", None, 4).is_err());
    }

    #[test]
    fn parse_seat_override_accepts_valid_seat_and_label() {
        assert_eq!(
            parse_seat_override("--difficulty-p", "2", Some("Hard"), 4),
            Ok((2, "Hard"))
        );
        assert_eq!(
            parse_seat_override("--difficulty-p", "0", Some("VeryHard"), 4),
            Ok((0, "VeryHard"))
        );
        // The bound is the table's seat count, not a fixed four.
        assert_eq!(
            parse_seat_override("--difficulty-p", "4", Some("Hard"), 5),
            Ok((4, "Hard"))
        );
    }

    #[test]
    fn seat_override_parses_deck_bracket_and_difficulty_independently() {
        let args = [
            "ai-commander",
            "--bracket-p2",
            "Cedh",
            "--difficulty-p2",
            "Easy",
            "--deck-p2",
            "x.json",
        ]
        .map(str::to_string);
        let cli = parse_cli(&args, false).expect("seat axes parse");
        assert_eq!(
            cli.seats[2],
            SeatOverride {
                difficulty: Some(AiDifficulty::Easy),
                tier: Some(CommanderBracketTier::Cedh),
                deck: Some(PathBuf::from("x.json")),
            }
        );
        assert_eq!(cli.seats[0], SeatOverride::default());
        assert_eq!(cli.seats[1], SeatOverride::default());
        assert_eq!(cli.seats[3], SeatOverride::default());
    }

    #[test]
    fn unknown_bracket_label_hard_fails_before_any_work() {
        let args = ["ai-commander", "--bracket-p0", "B5"].map(str::to_string);
        assert!(parse_cli(&args, false).is_err());
    }

    #[test]
    fn from_label_round_trips_every_accepted_label_and_rejects_others() {
        for label in ACCEPTED_BRACKET_LABELS {
            let tier = CommanderBracketTier::from_label(label).expect("accepted label parses");
            assert_eq!(tier.to_string(), *label);
        }
        for label in ["Medium", "", "B3"] {
            assert_eq!(CommanderBracketTier::from_label(label), None);
        }
    }

    #[test]
    fn classify_run_outcome_completed_only_on_clean_gameover() {
        let over = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        assert_eq!(classify_run_outcome(false, &over), RunOutcome::Completed);
    }

    #[test]
    fn classify_run_outcome_aborted_when_cap_hit() {
        // Abort wins over the parked state, and also over the narrowly-reachable
        // `(aborted, GameOver)` corner (game ends on the last action of the
        // remaining budget, then the cap fires) — which is deliberately folded
        // into `Aborted`.
        let parked = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert_eq!(classify_run_outcome(true, &parked), RunOutcome::Aborted);
        let over = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        assert_eq!(classify_run_outcome(true, &over), RunOutcome::Aborted);
    }

    #[test]
    fn classify_run_outcome_stalled_when_parked_off_gameover() {
        let parked = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert_eq!(classify_run_outcome(false, &parked), RunOutcome::Stalled);
    }

    /// A games-file line that names no table.
    fn untabled(seed: u64, difficulty: AiDifficulty) -> BatchGame {
        BatchGame {
            seed,
            difficulty,
            table: None,
        }
    }

    #[test]
    fn games_file_line_parses_seed_and_difficulty() {
        assert_eq!(
            parse_games_file_line("1009,Easy"),
            Ok(untabled(1009, AiDifficulty::Easy))
        );
        // Whitespace around either field is tolerated.
        assert_eq!(
            parse_games_file_line(" 42 , VeryHard "),
            Ok(untabled(42, AiDifficulty::VeryHard))
        );
    }

    #[test]
    fn games_file_line_rejects_missing_comma() {
        assert!(parse_games_file_line("1009 Easy").is_err());
    }

    #[test]
    fn games_file_line_rejects_non_numeric_seed() {
        assert!(parse_games_file_line("abc,Easy").is_err());
    }

    #[test]
    fn games_file_line_rejects_unrecognized_difficulty() {
        assert!(parse_games_file_line("1009,Impossible").is_err());
    }

    #[test]
    fn parse_games_file_reads_multiple_lines_and_skips_blanks() {
        let path = temp_games_file_path("games_file_test");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(&path, "1009,Easy\n\n1010,VeryHard\n  \n1011,Medium\n").unwrap();
        let games = parse_games_file(path.to_str().unwrap()).unwrap();
        assert_eq!(
            games,
            vec![
                untabled(1009, AiDifficulty::Easy),
                untabled(1010, AiDifficulty::VeryHard),
                untabled(1011, AiDifficulty::Medium),
            ]
        );
    }

    #[test]
    fn parse_games_file_rejects_a_batch_with_any_malformed_line() {
        let path = temp_games_file_path("games_file_bad_test");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(&path, "1009,Easy\nnotaseed,Easy\n").unwrap();
        let result = parse_games_file(path.to_str().unwrap());
        assert!(result.is_err());
    }

    /// Building-block test for panic isolation (Tier 1 item 2), decoupled from
    /// `GameState`/the engine entirely — a `#[cfg(test)]`-only fake `play`
    /// closure stands in for a real game so this proves the loop mechanics
    /// (order, panic containment, continuation) without the cost of driving
    /// real games. Records every `(seed, difficulty)` `run_batch_isolated`
    /// handed to `play`, in order, and forces the middle game to panic.
    #[test]
    fn run_batch_isolated_continues_past_a_panicking_game() {
        let games = vec![
            (1u64, AiDifficulty::Easy),
            (2u64, AiDifficulty::Medium),
            (3u64, AiDifficulty::Hard),
        ];
        let seen: Arc<Mutex<Vec<(u64, AiDifficulty)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_in_closure = Arc::clone(&seen);

        run_batch_isolated(
            &games,
            |(seed, _)| seed.to_string(),
            move |&(seed, difficulty)| {
                seen_in_closure.lock().unwrap().push((seed, difficulty));
                if seed == 2 {
                    panic!("forced panic for seed 2 (test isolation seam)");
                }
            },
        );

        // All three games were invoked, in order — the panic on game 2 did not
        // stop game 3 (or anything) from running. This is the direct proof
        // that one bad game can't take down the rest of the batch.
        assert_eq!(*seen.lock().unwrap(), games);
    }

    /// D1 route table: a bare solo invocation with no `--games-file` and no
    /// measurement env override resolves to `RunContext::Interactive`.
    #[test]
    fn parse_cli_solo_invocation_routes_to_interactive() {
        let args = vec!["ai-commander".to_string(), "client/public".to_string()];
        let cli = parse_cli(&args, false).expect("solo invocation must parse");
        assert_eq!(
            cli.run_context,
            RunContext::Interactive,
            "a solo (non-games-file) invocation with no measurement env override must route to RunContext::Interactive"
        );
    }

    /// D1 route table: `--games-file` invocations must resolve to
    /// `RunContext::Measurement`.
    #[test]
    fn parse_cli_games_file_invocation_routes_to_measurement() {
        let path = temp_games_file_path("parse_cli_route_games_file");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(
            &path,
            "1009,Easy
",
        )
        .unwrap();
        let args = vec![
            "ai-commander".to_string(),
            "--games-file".to_string(),
            path.to_str().unwrap().to_string(),
        ];
        let cli = parse_cli(&args, false).expect("games-file invocation must parse");
        assert_eq!(cli.run_context, RunContext::Measurement);
    }

    /// D1 route table: the `PHASE_AI_MEASUREMENT` harness escape hatch forces
    /// a solo (non-games-file) invocation to `RunContext::Measurement`.
    #[test]
    fn parse_cli_measurement_env_forces_measurement_on_solo() {
        let args = vec!["ai-commander".to_string(), "client/public".to_string()];
        let cli = parse_cli(&args, true).expect("solo invocation must parse");
        assert_eq!(cli.run_context, RunContext::Measurement);
    }

    /// F4: the positional `cards_path` scan must not be poisoned by the
    /// *value* of any preceding `--flag value` pair (e.g. `--seed 42
    /// some/path` must resolve `cards_path` to `"some/path"`, not `"42"`).
    /// Table-driven over every flag that takes a value — including
    /// `--games-file` (whose value is a real temp file, since `parse_cli`
    /// validates the batch up front), `--watch-cards`, `--players`, and the
    /// seat-override form `--difficulty-p<K>`.
    #[test]
    fn parse_cli_positional_cards_path_survives_preceding_flag_value() {
        let games_path = temp_games_file_path("positional_survival_games");
        let _guard = TempFileGuard(games_path.clone());
        std::fs::write(&games_path, "1009,Easy\n").unwrap();
        let games_path = games_path.to_str().unwrap();

        let rows: &[&[&str]] = &[
            &["--seed", "42", "some/path"],
            &["--feed", "x.json", "some/path"],
            &["--action-cap", "5", "some/path"],
            &["--difficulty", "Easy", "some/path"],
            &["--games-file", games_path, "some/path"],
            &["--watch-cards", "Sol Ring,Arcane Signet", "some/path"],
            &["--watch-card", "Xira, the Golden Sting", "some/path"],
            &["--difficulty-p0", "Easy", "some/path"],
            &["--players", "5", "some/path"],
        ];
        for row in rows {
            let mut args = vec!["ai-commander".to_string()];
            args.extend(row.iter().map(|s| s.to_string()));
            let cli = parse_cli(&args, false).expect("row must parse");
            assert_eq!(
                cli.cards_path, "some/path",
                "row {row:?}: positional cards_path must survive a preceding --flag value pair (F4)"
            );
        }
    }

    /// F4 value-consumption pin: the `--watch-cards` value must reach the
    /// consuming set — split on commas, trimmed — and must not disturb the
    /// positional `cards_path`. Guards the arm at the consuming loop directly
    /// (a row in the positional table alone can't catch the value being
    /// dropped or mis-split).
    #[test]
    fn parse_cli_watch_cards_value_reaches_the_consuming_set() {
        let args: Vec<String> = [
            "ai-commander",
            "--watch-cards",
            "Sol Ring, Arcane Signet",
            "some/path",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let cli = parse_cli(&args, false).expect("watch-cards invocation must parse");
        let expected: HashSet<String> = ["Sol Ring", "Arcane Signet"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(cli.watch_cards, expected);
        assert_eq!(cli.cards_path, "some/path");
    }

    #[test]
    fn parse_cli_watch_card_trims_whitespace_without_splitting_names() {
        let args: Vec<String> = [
            "ai-commander",
            "--watch-card",
            "Xira, the Golden Sting",
            "--watch-card",
            "Éomer, Marshal of Rohan",
            "--watch-card",
            "Xira, the Golden Sting",
            "--watch-card",
            " Sol Ring ",
            "some/path",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let cli = parse_cli(&args, false).unwrap();
        assert_eq!(
            cli.watch_cards,
            [
                "Xira, the Golden Sting",
                "Éomer, Marshal of Rohan",
                "Sol Ring"
            ]
            .into_iter()
            .map(str::to_string)
            .collect()
        );
        assert_eq!(cli.cards_path, "some/path");
    }

    #[test]
    fn parse_cli_watch_options_combine_with_last_legacy_list() {
        let args: Vec<String> = [
            "ai-commander",
            "--watch-card",
            "Xira, the Golden Sting",
            "--watch-cards",
            "Forest",
            "--watch-cards",
            "Sol Ring, Arcane Signet,,",
            "--watch-card",
            "Sol Ring",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let cli = parse_cli(&args, false).unwrap();
        assert_eq!(
            cli.watch_cards,
            ["Xira, the Golden Sting", "Sol Ring", "Arcane Signet"]
                .into_iter()
                .map(str::to_string)
                .collect()
        );
    }

    #[test]
    fn parse_cli_watch_card_rejects_missing_or_blank_name() {
        for value in [None, Some(""), Some("  "), Some("--seed"), Some(" --seed")] {
            let mut args = vec!["ai-commander".to_string(), "--watch-card".to_string()];
            args.extend(value.map(str::to_string));
            assert!(matches!(
                parse_cli(&args, false),
                Err(message) if message == "error: --watch-card requires an exact card name"
            ));
        }
    }

    /// F4 value-consumption pin: the `--games-file` value must reach
    /// `CliArgs.games_file` and its parsed batch (validated up front), and
    /// must not disturb the positional `cards_path`.
    #[test]
    fn parse_cli_games_file_value_reaches_the_consuming_option() {
        let path = temp_games_file_path("games_file_value_consumption");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(&path, "1009,Easy\n").unwrap();
        let path = path.to_str().unwrap();

        let args: Vec<String> = ["ai-commander", "--games-file", path, "some/path"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let cli = parse_cli(&args, false).expect("games-file invocation must parse");
        assert_eq!(cli.games_file.as_deref(), Some(path));
        assert_eq!(
            cli.batch_games,
            Some(vec![untabled(1009, AiDifficulty::Easy)]),
            "the games-file value must reach the up-front-validated batch"
        );
        assert_eq!(cli.cards_path, "some/path");
    }

    /// F4 companion (green today, and a real pin): an *unknown* bare flag
    /// (no recognized value-consuming arm) must not eat the following
    /// positional arg. Guards against a naive single-loop F4 fix that
    /// assumes every `--flag` consumes the next token.
    #[test]
    fn parse_cli_bare_unknown_flag_does_not_consume_positional_path() {
        let args = vec![
            "ai-commander".to_string(),
            "--foo".to_string(),
            "some/path".to_string(),
        ];
        let cli = parse_cli(&args, false).expect("row must parse");
        assert_eq!(cli.cards_path, "some/path");
    }

    /// F4 companion (green today): with no positional arg at all,
    /// `cards_path` must default to `client/public`.
    #[test]
    fn parse_cli_defaults_cards_path_to_client_public_when_no_positional() {
        let args = vec!["ai-commander".to_string()];
        let cli = parse_cli(&args, false).expect("bare invocation must parse");
        assert_eq!(cli.cards_path, "client/public");
    }

    #[test]
    fn run_batch_isolated_visits_every_game_exactly_once_when_none_panic() {
        let games = vec![(10u64, AiDifficulty::Easy), (20u64, AiDifficulty::VeryHard)];
        let seen: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_in_closure = Arc::clone(&seen);

        run_batch_isolated(
            &games,
            |(seed, _)| seed.to_string(),
            move |&(seed, _)| {
                seen_in_closure.lock().unwrap().push(seed);
            },
        );

        assert_eq!(*seen.lock().unwrap(), vec![10, 20]);
    }

    /// `parse_cli` over `ai-commander <rest…>` with no measurement override.
    fn parse_cli_args(rest: &[&str]) -> Result<CliArgs, String> {
        let args: Vec<String> = std::iter::once("ai-commander")
            .chain(rest.iter().copied())
            .map(str::to_string)
            .collect();
        parse_cli(&args, false)
    }

    /// Precon-style feed decks over `fixture_db()`'s two cards, one per entry of
    /// `sizes`: deck `i` lists `sizes[i]` copies of "Test Land" plus its
    /// commander "Test Commander" (which `select_seat_decks` drops from the main
    /// deck). Distinct sizes make each seat's deck identifiable downstream.
    fn fixture_feed_decks(sizes: &[u64]) -> Vec<serde_json::Value> {
        sizes
            .iter()
            .enumerate()
            .map(|(i, &size)| {
                serde_json::json!({
                    "name": format!("Fixture Deck {i}"),
                    "commander": ["Test Commander"],
                    "main": [
                        { "name": "Test Land", "count": size },
                        { "name": "Test Commander", "count": 1 }
                    ]
                })
            })
            .collect()
    }

    /// A feed deck whose commander is absent from `fixture_db()`, so
    /// feed selection must skip it rather than seat it.
    fn ghost_feed_deck() -> serde_json::Value {
        serde_json::json!({
            "name": "Ghost Deck",
            "commander": ["Ghost Commander"],
            "main": [{ "name": "Test Land", "count": 50 }]
        })
    }

    /// Seats `players` feed decks with no overrides, as `run` does.
    fn seated_feed_table(
        db: &CardDatabase,
        feed: &[serde_json::Value],
        players: u8,
    ) -> Result<DeckList, String> {
        let (feed_decks, _skipped) = select_commander_decks(db, feed, Some(usize::from(players)));
        let seats = vec![SeatOverride::default(); usize::from(players)];
        select_seat_decks(&seats, &feed_decks, None).map(|seated| table_deck_list(&seated))
    }

    fn seat_difficulties(cli: &CliArgs) -> Vec<Option<AiDifficulty>> {
        cli.seats.iter().map(|seat| seat.difficulty).collect()
    }

    #[test]
    fn parse_cli_validates_every_seat_axis_against_players_in_either_order() {
        for (stem, value) in [
            ("--difficulty-p", "Hard"),
            ("--bracket-p", "Optimized"),
            ("--deck-p", "deck.json"),
        ] {
            let flag = format!("{stem}4");
            let accepted: &[&[&str]] = &[
                &["--players", "5", &flag, value],
                &[&flag, value, "--players", "5"],
            ];
            for row in accepted {
                assert_eq!(parse_cli_args(row).expect("row must parse").seats.len(), 5);
            }
            let rejected: &[&[&str]] = &[
                &[&flag, value],
                &["--players", "4", &flag, value],
                &[&flag, value, "--players", "4"],
            ];
            for row in rejected {
                assert_eq!(
                    parse_cli_args(row).err(),
                    Some(format!("error: {flag}: seat index must be 0..=3")),
                    "row {row:?}"
                );
            }
        }
    }

    #[test]
    fn parse_cli_holds_a_pod_report_to_the_four_seat_table() {
        for row in [
            &["--pod-report", "report.json"][..],
            &["--players", "4", "--pod-report", "report.json"][..],
        ] {
            assert!(parse_cli_args(row).is_ok(), "row {row:?}");
        }
        for (players, flag_first) in [("2", true), ("5", false)] {
            let row: &[&str] = if flag_first {
                &["--pod-report", "report.json", "--players", players]
            } else {
                &["--players", players, "--pod-report", "report.json"]
            };
            assert_eq!(
                parse_cli_args(row).err(),
                Some(format!(
                    "error: --pod-report measures a 4-seat table; got --players {players}"
                )),
                "row {row:?}"
            );
        }
    }

    #[test]
    fn select_seat_decks_seats_the_feed_at_each_seats_own_index() {
        let db = fixture_db();
        let (feed_decks, _) =
            select_commander_decks(&db, &fixture_feed_decks(&[11, 12, 13, 14, 15]), None);
        let path = temp_games_file_path("seat_deck");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(
            &path,
            r#"{"main_deck": ["Test Land"], "commander": ["Solo"]}"#,
        )
        .unwrap();
        let mut seats = vec![SeatOverride::default(); 5];
        seats[1].deck = Some(path);
        seats[2].tier = Some(CommanderBracketTier::Cedh);

        let seated = select_seat_decks(&seats, &feed_decks, Some(CommanderBracketTier::Core))
            .expect("every seat has a deck");

        let sizes: Vec<usize> = seated
            .iter()
            .map(|deck| deck.list.main_deck.len())
            .collect();
        assert_eq!(sizes, [11, 1, 13, 14, 15]);
        assert_eq!(seated[1].label, "Solo");
        assert_eq!(
            seated[2].list.bracket_tier,
            Some(CommanderBracketTier::Cedh)
        );
        assert_eq!(
            seated[0].list.bracket_tier,
            Some(CommanderBracketTier::Core)
        );
    }

    #[test]
    fn select_seat_decks_counts_feed_decks_up_to_the_last_seat_that_draws_one() {
        let path = PathBuf::from("unread-because-the-feed-comes-up-short.json");
        let seats = [
            SeatOverride::default(),
            SeatOverride::default(),
            SeatOverride {
                deck: Some(path),
                ..SeatOverride::default()
            },
        ];
        let empty_feed: &[FeedDeck] = &[];
        assert_eq!(
            select_seat_decks(&seats, empty_feed, None).err().as_deref(),
            Some("need at least 2 precons, found 0")
        );
    }

    #[test]
    fn parse_cli_defaults_to_four_players() {
        let cli = parse_cli_args(&[]).expect("bare invocation must parse");
        assert_eq!(cli.players, 4);
        assert_eq!(cli.seats.len(), 4);
    }

    #[test]
    fn default_player_count_is_within_the_commander_preset() {
        assert_eq!(DEFAULT_PLAYERS, 4);
        assert!(FormatConfig::commander()
            .validate_for_player_count(DEFAULT_PLAYERS)
            .is_ok());
    }

    #[test]
    fn parse_player_count_accepts_the_commander_seat_range() {
        let commander = FormatConfig::commander();
        for n in commander.min_players..=commander.max_players {
            assert_eq!(parse_player_count(&n.to_string()), Ok(n));
        }
        assert_eq!(parse_player_count(" 5 "), Ok(5));
    }

    #[test]
    fn parse_player_count_rejects_out_of_range_and_malformed_values() {
        let commander = FormatConfig::commander();
        let below_min = (commander.min_players - 1).to_string();
        let above_max = (commander.max_players + 1).to_string();
        for value in [
            below_min.as_str(),
            above_max.as_str(),
            "0",
            "-1",
            "abc",
            "",
            "4.0",
            "256",
        ] {
            let message = parse_player_count(value)
                .expect_err(&format!("--players {value:?} must be rejected"));
            assert!(
                message.contains("--players"),
                "{value:?}: the error must name the flag: {message}"
            );
        }
    }

    #[test]
    fn parse_cli_players_value_sizes_the_table() {
        for (value, players) in [("2", 2u8), ("5", 5)] {
            let cli = parse_cli_args(&["--players", value]).expect("--players must parse");
            assert_eq!(cli.players, players);
            assert_eq!(cli.seats.len(), usize::from(players));
        }
    }

    #[test]
    fn parse_cli_rejects_missing_or_malformed_players_value() {
        // Reach guard: a well-formed value gets past the arm.
        assert!(parse_cli_args(&["--players", "3"]).is_ok());

        assert_eq!(
            parse_cli_args(&["--players"]).err().as_deref(),
            Some("error: --players requires a seat count")
        );
        let rows: &[&[&str]] = &[
            &["--players", "7"],
            &["--players", "1"],
            &["--players", "abc"],
            // The value is consumed (and rejected), never skipped.
            &["--players", "--seed", "7"],
        ];
        for row in rows {
            assert!(parse_cli_args(row).is_err(), "row {row:?} must be rejected");
        }
    }

    #[test]
    fn parse_cli_rejects_missing_or_malformed_value_naming_the_flag() {
        // Reach guard: well-formed values still parse and reach the option.
        let cli = parse_cli_args(&[
            "--seed",
            "7",
            "--difficulty",
            "Hard",
            "--action-cap",
            "9",
            "--feed",
            "f.json",
            "--difficulty-p1",
            "VeryHard",
        ])
        .expect("well-formed values must parse");
        assert_eq!(cli.seed, 7);
        assert_eq!(cli.difficulty, AiDifficulty::Hard);
        assert_eq!(cli.action_cap, 9);
        assert_eq!(cli.feed, "f.json");
        assert_eq!(cli.seats[1].difficulty, Some(AiDifficulty::VeryHard));
        assert_eq!(parse_cli_args(&["--seed", " 7"]).unwrap().seed, 7);
        let cli = parse_cli_args(&["--watch-cards", "Sol Ring, ,Arcane Signet"]).unwrap();
        assert_eq!(cli.watch_cards.len(), 2);

        // (args, flag the error must name, flags the error must NOT name)
        let rows: &[(&[&str], &str, &[&str])] = &[
            (&["--seed"], "--seed", &[]),
            (&["--seed", "abc"], "--seed", &[]),
            (&["--seed", "-1"], "--seed", &[]),
            (&["--difficulty"], "--difficulty", &[]),
            (&["--difficulty", "Bogus"], "--difficulty", &[]),
            (&["--action-cap"], "--action-cap", &[]),
            (&["--action-cap", "abc"], "--action-cap", &[]),
            (&["--seed", " 7x"], "--seed", &[]),
            (&["--feed"], "--feed", &[]),
            (&["--watch-cards"], "--watch-cards", &[]),
            (&["--watch-cards", ""], "--watch-cards", &[]),
            (&["--watch-cards", "  "], "--watch-cards", &[]),
            (&["--watch-cards", ","], "--watch-cards", &[]),
            // A following flag must not be swallowed as the value.
            (&["--watch-cards", "--seed", "7"], "--watch-cards", &[]),
            (
                &["--difficulty-p01", "Bogus"],
                "--difficulty-p01",
                &["--difficulty-p1", "unrecognized --difficulty "],
            ),
            (
                &["--difficulty-p+1"],
                "--difficulty-p+1",
                &["--difficulty-p1 "],
            ),
            (&["--difficulty-p1"], "--difficulty-p1", &[]),
            (
                &["--difficulty-p1", "Bogus"],
                "--difficulty-p1",
                &["unrecognized --difficulty "],
            ),
            (
                &["--players", "3", "--difficulty-p2", "Bogus"],
                "--difficulty-p2",
                &["unrecognized --difficulty "],
            ),
        ];
        for (row, flag, absent) in rows {
            let message = parse_cli_args(row)
                .err()
                .unwrap_or_else(|| panic!("row {row:?} must be rejected"));
            assert!(
                message.contains(flag),
                "row {row:?}: error {message:?} must name {flag}"
            );
            for bad in *absent {
                assert!(
                    !message.contains(bad),
                    "row {row:?}: error {message:?} must not contain {bad:?}"
                );
            }
        }
    }

    #[test]
    fn parse_cli_seat_override_is_validated_against_players_in_either_order() {
        // K < N is accepted whichever of the two flags comes first.
        let accepted: &[&[&str]] = &[
            &["--players", "5", "--difficulty-p4", "Hard"],
            &["--difficulty-p4", "Hard", "--players", "5"],
        ];
        for row in accepted {
            let cli = parse_cli_args(row).expect("row must parse");
            assert_eq!(cli.seats.len(), 5, "row {row:?}");
            assert_eq!(
                cli.seats[4].difficulty,
                Some(AiDifficulty::Hard),
                "row {row:?}"
            );
        }
        let cli = parse_cli_args(&["--players", "2", "--difficulty-p1", "Hard"])
            .expect("the last seat of a two-seat table must parse");
        assert_eq!(seat_difficulties(&cli), [None, Some(AiDifficulty::Hard)]);
        let cli = parse_cli_args(&["--difficulty-p5", "VeryHard", "--players", "6"])
            .expect("the last seat of a six-seat table must parse");
        assert_eq!(cli.seats.len(), 6);
        assert_eq!(cli.seats[5].difficulty, Some(AiDifficulty::VeryHard));

        // K >= N is rejected whichever of the two flags comes first.
        let rejected: &[&[&str]] = &[
            &["--players", "4", "--difficulty-p4", "Hard"],
            &["--difficulty-p4", "Hard", "--players", "4"],
            &["--difficulty-p4", "Hard"],
            &["--players", "2", "--difficulty-p2", "Hard"],
            &["--difficulty-p2", "Hard", "--players", "2"],
            &["--difficulty-p6", "Hard", "--players", "6"],
        ];
        for row in rejected {
            assert!(parse_cli_args(row).is_err(), "row {row:?} must be rejected");
        }

        // The default table keeps today's exact message.
        assert_eq!(
            parse_cli_args(&["--difficulty-p4", "Hard"])
                .err()
                .as_deref(),
            Some("error: --difficulty-p4: seat index must be 0..=3")
        );
        assert_eq!(
            parse_cli_args(&["--players", "2", "--difficulty-p2", "Hard"])
                .err()
                .as_deref(),
            Some("error: --difficulty-p2: seat index must be 0..=1")
        );

        // A repeated override of one seat keeps the last, across `--players`.
        let cli = parse_cli_args(&[
            "--difficulty-p1",
            "Easy",
            "--players",
            "3",
            "--difficulty-p1",
            "Hard",
        ])
        .expect("repeated override must parse");
        assert_eq!(
            seat_difficulties(&cli),
            [None, Some(AiDifficulty::Hard), None]
        );
    }

    #[test]
    fn select_seat_decks_takes_the_first_n_passing_decks_in_seat_order() {
        let db = fixture_db();
        let mut feed = vec![ghost_feed_deck()];
        feed.extend(fixture_feed_decks(&[11, 12, 13, 14, 15, 16, 17]));
        for players in [2u8, 4, 5, 6] {
            let deck_list =
                seated_feed_table(&db, &feed, players).expect("enough decks must be seated");
            assert_eq!(
                deck_list.ai_decks.len(),
                usize::from(players) - 2,
                "{players} seats"
            );
            let seats: Vec<&PlayerDeckList> = [&deck_list.player, &deck_list.opponent]
                .into_iter()
                .chain(deck_list.ai_decks.iter())
                .collect();
            let sizes: Vec<usize> = seats.iter().map(|seat| seat.main_deck.len()).collect();
            let expected: Vec<usize> = (11..11 + usize::from(players)).collect();
            assert_eq!(
                sizes, expected,
                "{players} seats: the ghost deck is skipped and decks are seated in feed order"
            );
            for seat in &seats {
                assert!(
                    seat.main_deck.iter().all(|name| name == "Test Land"),
                    "{players} seats: the commander is not left in the main deck"
                );
                assert_eq!(seat.commander, vec!["Test Commander".to_string()]);
            }
        }
    }

    #[test]
    fn select_seat_decks_reports_too_few_decks_with_the_requested_count() {
        let db = fixture_db();
        let mut feed = vec![ghost_feed_deck()];
        feed.extend(fixture_feed_decks(&[11, 12, 13, 14]));
        // Reach guard: the same feed seats a four-seat table.
        assert!(seated_feed_table(&db, &feed, 4).is_ok());
        assert_eq!(
            seated_feed_table(&db, &feed, 5).err().as_deref(),
            Some("need at least 5 precons, found 4")
        );
        let feed = fixture_feed_decks(&[11, 12, 13]);
        assert_eq!(
            seated_feed_table(&db, &feed, 4).err().as_deref(),
            Some("need at least 4 precons, found 3")
        );
    }

    #[test]
    fn build_game_state_seats_exactly_n_players_with_their_own_decks() {
        let db = fixture_db();
        let feed = fixture_feed_decks(&[11, 12, 13, 14, 15, 16]);
        for players in [2u8, 5, 6] {
            let deck_list =
                seated_feed_table(&db, &feed, players).expect("enough decks must be seated");
            let payload = resolve_deck_list(&db, &ComboTable::default(), &deck_list);
            let state = build_game_state(&db, &payload, players, 42, LoopDetectionMode::Off);
            assert_eq!(state.players.len(), usize::from(players));
            for (k, player) in state.players.iter().enumerate() {
                assert_eq!(
                    player.library.len(),
                    11 + k,
                    "{players} seats: seat {k} must hold its own deck"
                );
            }
        }
    }

    #[test]
    fn seat_config_scales_to_the_table_player_count() {
        for players in [2u8, 4, 5] {
            let config =
                build_seat_config(AiDifficulty::Medium, players, 1, RunContext::Measurement);
            assert_eq!(config.player_count, players);
        }
    }

    /// A short action-capped game at a non-default seat count: every seat must
    /// be in the AI set and hold an AI config, or the driver stalls on that
    /// seat's opening decision (`NoEligibleAiActor` / `MissingAiConfig`); and
    /// the elimination tracker must not be longer than the table, or its scan
    /// indexes past `state.players` (the two-seat leg). No seat is eliminated
    /// within the cap, so a tracker shorter than the table is not caught here.
    /// Runs on a `GAME_THREAD_STACK_SIZE` thread, as `main` drives games.
    #[test]
    fn play_one_game_drives_every_seat_at_non_default_player_counts() {
        let handle = std::thread::Builder::new()
            .stack_size(GAME_THREAD_STACK_SIZE)
            .spawn(|| {
                let db = fixture_db();
                let watch_cards = HashSet::new();
                [2u8, 5]
                    .into_iter()
                    .map(|players| {
                        let feed = fixture_feed_decks(&vec![20; usize::from(players)]);
                        let deck_list = seated_feed_table(&db, &feed, players)
                            .expect("enough decks must be seated");
                        let payload = resolve_deck_list(&db, &ComboTable::default(), &deck_list);
                        let seat_overrides = vec![SeatOverride::default(); usize::from(players)];
                        let seat_configs: Vec<PodSeatConfig> = (0..players)
                            .map(|seat| PodSeatConfig {
                                label: format!("P{seat}"),
                                difficulty: AiDifficulty::Easy,
                                tier: None,
                                effective_tier: None,
                            })
                            .collect();
                        let context = GameRunContext {
                            db: &db,
                            payload: &payload,
                            players,
                            seat_overrides: &seat_overrides,
                            seat_configs: &seat_configs,
                            action_cap: 200,
                            dump_log_path: None,
                            dump_actions_path: None,
                            watch_cards: &watch_cards,
                            run_context: RunContext::Measurement,
                            packages: None,
                        };
                        (
                            players,
                            play_one_game(&context, 7, AiDifficulty::Easy).outcome,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .expect("spawn game thread");
        let outcomes = handle.join().expect("no game may panic");
        assert_eq!(outcomes.len(), 2);
        for (players, outcome) in outcomes {
            assert!(
                matches!(outcome, RunOutcome::Completed | RunOutcome::Aborted),
                "{players} seats: the driver must act for every seat, got {outcome:?}"
            );
        }
    }

    #[test]
    fn parse_cli_games_file_batch_carries_the_players_count() {
        let path = temp_games_file_path("games_file_players");
        let _guard = TempFileGuard(path.clone());
        std::fs::write(&path, "1009,Easy\n").unwrap();
        let cli = parse_cli_args(&["--players", "2", "--games-file", path.to_str().unwrap()])
            .expect("games-file invocation must parse");
        assert_eq!(cli.players, 2);
        assert_eq!(cli.seats.len(), 2);
        assert_eq!(
            cli.batch_games,
            Some(vec![untabled(1009, AiDifficulty::Easy)])
        );
    }

    #[test]
    fn games_file_line_names_its_table() {
        assert_eq!(
            parse_games_file_line("7,Easy,2"),
            Ok(BatchGame {
                seed: 7,
                difficulty: AiDifficulty::Easy,
                table: Some(2),
            })
        );
        assert_eq!(
            parse_games_file_line("7,Easy").map(|game| game.table()),
            Ok(0)
        );
        let error = parse_games_file_line("7,Easy,x").unwrap_err();
        assert!(error.contains("\"7,Easy,x\""), "{error}");
    }

    #[test]
    fn a_table_seats_the_feed_decks_after_the_earlier_tables() {
        let db = fixture_db();
        let mut feed = vec![ghost_feed_deck()];
        feed.extend(fixture_feed_decks(&[11, 12, 13, 14, 15, 16, 17, 18, 19]));
        let (feed_decks, skipped) = select_commander_decks(&db, &feed, Some(8));
        assert_eq!(skipped.len(), 1, "reach guard: the ghost deck is skipped");
        let seats = vec![SeatOverride::default(); 4];
        let seated = select_seat_decks(&seats, table_feed(&feed_decks, 1, 4), None)
            .expect("the feed fills table 1");
        let sizes: Vec<usize> = seated
            .iter()
            .map(|deck| deck.list.main_deck.len())
            .collect();
        assert_eq!(sizes, [15, 16, 17, 18]);
        assert!(
            select_seat_decks(&seats, table_feed(&feed_decks, 9, 4), None).is_err(),
            "a table past the feed is an error"
        );
    }

    #[test]
    fn a_pod_report_describes_only_table_zero() {
        let path = temp_games_file_path("pod_report_tables");
        let _guard = TempFileGuard(path.clone());
        let row = [
            "--pod-report",
            "report.json",
            "--games-file",
            path.to_str().unwrap(),
        ];
        std::fs::write(&path, "1,Easy,0\n2,Easy\n").unwrap();
        assert!(parse_cli_args(&row).is_ok());
        std::fs::write(&path, "1,Easy,0\n2,Easy,1\n").unwrap();
        assert_eq!(
            parse_cli_args(&row).err().as_deref(),
            Some(
                "error: --pod-report describes one table; the games file names a table other than 0"
            )
        );
    }

    #[test]
    fn the_shortcut_flags_turn_loop_detection_on() {
        let (telemetry, check) = ("--shortcut-telemetry", "--shortcut-check");
        for (row, mode) in [
            (&[][..], ShortcutMode::Off),
            (&[telemetry][..], ShortcutMode::Telemetry),
            (&[check][..], ShortcutMode::Check),
            (&[telemetry, check][..], ShortcutMode::Check),
            (&[check, telemetry][..], ShortcutMode::Check),
        ] {
            let cli = parse_cli_args(row).expect("the row parses");
            assert_eq!(cli.shortcut_mode, mode, "{row:?}");
        }
        let db = fixture_db();
        let deck_list = seated_feed_table(&db, &fixture_feed_decks(&[11, 12, 13, 14]), 4)
            .expect("four decks are seated");
        let payload = resolve_deck_list(&db, &ComboTable::default(), &deck_list);
        for mode in [LoopDetectionMode::Off, LoopDetectionMode::Interactive] {
            assert_eq!(
                build_game_state(&db, &payload, 4, 42, mode).loop_detection,
                mode
            );
        }
    }

    #[test]
    fn a_shortcut_check_exits_four_on_a_failure_and_five_when_no_loop_was_watched() {
        let step = Step {
            turn: 1,
            phase: Phase::PreCombatMain,
        };
        let idle = || ShortcutReport {
            packages: vec![PackageWatch {
                seat: PlayerId(0),
                cards: BTreeSet::new(),
                watched: true,
                assembled_turn: None,
                first_repetition: None,
                played: BTreeSet::new(),
                repetitions: Repetitions::default(),
            }],
            ..ShortcutReport::default()
        };
        let assembled = || {
            let mut report = idle();
            report.packages[0].assembled_turn = Some(1);
            report
        };
        let repeated = || {
            let mut report = idle();
            report.packages[0].first_repetition = Some(step);
            report
        };
        let offered = || ShortcutReport {
            offers: vec![Offer {
                family: OfferFamily::Loop,
                step,
                proposer: PlayerId(0),
                count: IterationCount::Fixed(1),
                win_kind: None,
                predicted_winner: None,
                answer: None,
                responses: Vec::new(),
            }],
            ..idle()
        };
        let failed = || ShortcutReport {
            findings: vec![Finding::DeclinedOwnWin {
                seat: PlayerId(0),
                step,
            }],
            ..offered()
        };
        let suspected = || ShortcutReport {
            findings: vec![Finding::Undetected {
                seat: PlayerId(0),
                package: BTreeSet::new(),
                step,
                count: 3,
            }],
            ..repeated()
        };
        // Each row: the finished games' reports, the (finished, assembled, repeated, offered)
        // counts, the suspects, and the exit code of a completed run.
        for (reports, counts, suspects, code) in [
            (vec![], (0, 0, 0, 0), 0, 5),
            (vec![idle(), assembled()], (2, 1, 0, 0), 0, 5),
            (vec![idle(), repeated()], (2, 0, 1, 0), 0, 0),
            (vec![idle(), offered()], (2, 0, 0, 1), 0, 0),
            (vec![failed(), idle()], (2, 0, 0, 1), 0, 4),
            (vec![suspected(), idle()], (2, 0, 1, 0), 1, 0),
            (vec![suspected(), failed()], (2, 0, 1, 1), 1, 4),
        ] {
            let mut run = ShortcutRun::default();
            for report in reports {
                run.record(1, 0, RunOutcome::Completed, report);
            }
            assert_eq!(
                (run.finished, run.assembled, run.repeated, run.offered),
                counts
            );
            assert_eq!(
                [0, 2, 3].map(|exit| run.exit_code(exit)),
                [code, 2, 3],
                "{counts:?}"
            );
            let covered = run.covered();
            assert!(
                covered.ends_with(&format!("; {suspects} suspected missed loops")),
                "{covered}"
            );
        }
    }

    #[test]
    fn the_covered_line_counts_a_game_cut_short_as_unfinished() {
        for cut_short in [RunOutcome::Aborted, RunOutcome::Stalled] {
            let mut run = ShortcutRun {
                games: 2,
                ..ShortcutRun::default()
            };
            for outcome in [RunOutcome::Completed, cut_short] {
                run.record(1, 0, outcome, ShortcutReport::default());
            }
            let covered = run.covered();
            assert!(
                covered.starts_with("Shortcut check covered 2 games (1 finished): "),
                "{cut_short:?}: {covered}"
            );
        }
    }

    /// CR 903.5a + CR 903.5b: each deck of the generated feed holds 100 cards and no repeated
    /// nonbasic, and the harness finds in it the package it is named after.
    #[test]
    fn every_combo_feed_deck_holds_its_package() {
        let feed: serde_json::Value =
            serde_json::from_str(include_str!("../../data/combo-commander-feed.json")).unwrap();
        let decks = feed["decks"].as_array().expect("the feed lists decks");
        assert!(!decks.is_empty());
        for deck in decks {
            let name = deck["name"].as_str().unwrap();
            let commander = deck["commander"][0].as_str().unwrap();
            let cards = name
                .strip_prefix(commander)
                .and_then(|rest| rest.strip_prefix(" + "))
                .expect("a deck is named after its commander and its package");
            let mut list = PlayerDeckList {
                commander: vec![commander.to_string()],
                ..Default::default()
            };
            for entry in deck["main"].as_array().unwrap() {
                let card = entry["name"].as_str().unwrap();
                let count = entry["count"].as_u64().unwrap() as usize;
                let basic = ["Plains", "Island", "Swamp", "Mountain", "Forest"].contains(&card);
                assert!(
                    basic || (count == 1 && !list.main_deck.iter().any(|held| held == card)),
                    "{name}: {card} is repeated"
                );
                list.main_deck
                    .extend(std::iter::repeat_n(card.to_string(), count));
            }
            assert_eq!(list.main_deck.len() + 1, 100, "{name}");
            let package = SeatPackage {
                seat: PlayerId(0),
                cards: cards.split(" + ").map(str::to_string).collect(),
            };
            assert!(
                packages_held(PlayerId(0), &list).contains(&package),
                "{name}: {package:?}"
            );
        }
    }

    /// The shortcut watch over real boards, played action by action or by the AI driver.
    mod shortcuts {
        use super::*;
        use engine::ai_support::{legal_actions, legal_actions_full};
        use engine::game::combat::AttackTarget;
        use engine::game::engine::apply;
        use engine::game::object_reads::Reader;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::game::turn_control::authorized_submitter_for_player;
        use engine::types::ability::TargetRef;
        use engine::types::counter::CounterType;
        use engine::types::game_state::{CastPaymentMode, LayersDirty, ManaChoice};
        use std::sync::OnceLock;

        const HELIOD_PACKAGE: [&str; 2] = ["Heliod, Sun-Crowned", "Walking Ballista"];
        const OAK_PACKAGE: [&str; 2] = ["Ivy Lane Denizen", "Scurry Oak"];
        const ALTAR_PACKAGE: [&str; 3] = [
            "Phyrexian Altar",
            "Pitiless Plunderer",
            "Reassembling Skeleton",
        ];
        const FAMILIAR_PACKAGE: [&str; 3] =
            ["Carrion Feeder", "Cauldron Familiar", "Samwise Gamgee"];
        const GHAVE_PACKAGE: [&str; 3] =
            ["Ashnod's Altar", "Doubling Season", "Ghave, Guru of Spores"];

        fn cards() -> &'static CardDatabase {
            static DB: OnceLock<CardDatabase> = OnceLock::new();
            DB.get_or_init(|| {
                CardDatabase::from_integration_fixture().expect("the card fixture loads")
            })
        }

        /// P0's first main phase with `listed` in their zones and two +1/+1 counters on each
        /// Walking Ballista. Putrid Goblin, which the card fixture lacks, is on the battlefield.
        fn board(
            players: u8,
            loop_detection: LoopDetectionMode,
            listed: &[(PlayerId, &str, Zone, usize)],
        ) -> GameState {
            let mut scenario = GameScenario::new_n_player(players, 42);
            scenario.at_phase(Phase::PreCombatMain);
            let libraries = (0..players).map(|seat| (PlayerId(seat), "Swamp", Zone::Library, 8));
            for (seat, card, zone, copies) in libraries.chain(listed.iter().copied()) {
                for _ in 0..copies {
                    if card == "Putrid Goblin" {
                        let persist = "Persist (When this creature dies, if it had no -1/-1 counters on it, return it to the battlefield under its owner's control with a -1/-1 counter on it.)";
                        scenario.add_creature_from_oracle(seat, card, 2, 2, persist);
                        continue;
                    }
                    let id = scenario.add_real_card(seat, card, zone, cards());
                    if card == "Walking Ballista" {
                        scenario.with_counter(id, CounterType::Plus1Plus1, 2);
                    }
                }
            }
            let mut state = scenario.build().state().clone();
            state.loop_detection = loop_detection;
            state.layers_dirty = LayersDirty::full();
            engine::game::public_state::finalize_public_state(&mut state);
            state
        }

        /// The first-created `name` of `seat` outside the libraries.
        fn named(state: &GameState, seat: PlayerId, name: &str) -> ObjectId {
            state
                .objects
                .iter()
                .filter(|(_, object)| {
                    object.name == name && object.owner == seat && object.zone != Zone::Library
                })
                .map(|(id, _)| *id)
                .min()
                .unwrap_or_else(|| panic!("{seat:?} has {name}"))
        }

        fn permanents(state: &GameState, name: &str) -> usize {
            state
                .battlefield
                .iter()
                .filter(|id| state.objects[*id].name == name)
                .count()
        }

        fn permanent(state: &GameState, name: &str) -> ObjectId {
            let mut ids = state.battlefield.iter().copied();
            ids.find(|id| state.objects[id].name == name)
                .unwrap_or_else(|| panic!("{name} is on the battlefield"))
        }

        fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
            let counters = state.objects[&id].counters(Reader::Outside);
            counters.get(&CounterType::Plus1Plus1).copied().unwrap_or(0)
        }

        /// `source`'s activated ability whose text contains `text`.
        fn ability(state: &GameState, source: ObjectId, text: &str) -> GameAction {
            let ability_index = state.objects[&source]
                .abilities
                .iter()
                .position(|ability| {
                    ability.kind == AbilityKind::Activated
                        && ability
                            .description
                            .as_deref()
                            .is_some_and(|description| description.contains(text))
                })
                .unwrap_or_else(|| panic!("{source:?} has an ability with {text:?}"));
            GameAction::ActivateAbility {
                source_id: source,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            }
        }

        fn target(target: TargetRef) -> GameAction {
            GameAction::ChooseTarget {
                target: Some(target),
            }
        }

        fn sacrifice(id: ObjectId) -> GameAction {
            GameAction::SelectCards { cards: vec![id] }
        }

        fn at_offer(state: &GameState) -> bool {
            matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
        }

        fn idle(state: &GameState) -> bool {
            state.stack.is_empty() && state.waiting_for == WaitingFor::Priority { player: P0 }
        }

        fn medium() -> AiConfig {
            build_seat_config(AiDifficulty::Medium, 2, 0, RunContext::Measurement)
        }

        /// A game played by hand, each action observed as the driver's observer sees it.
        struct Script {
            state: GameState,
            watch: ShortcutWatch,
            configs: HashMap<PlayerId, AiConfig>,
            session: Arc<AiSession>,
        }

        impl Script {
            /// `package` in P0's deck.
            fn new(state: GameState, package: &[&str]) -> Self {
                let package = SeatPackage {
                    seat: P0,
                    cards: package.iter().map(|card| card.to_string()).collect(),
                };
                Self {
                    watch: ShortcutWatch::new(&state, &[package]),
                    configs: HashMap::from([(P0, medium()), (P1, medium())]),
                    session: AiSession::arc_from_game(&state),
                    state,
                }
            }

            fn act(&mut self, action: GameAction) {
                let seat = self.state.waiting_for.acting_player().expect("a seat acts");
                let actor = authorized_submitter_for_player(&self.state, seat);
                let result = apply(&mut self.state, actor, action.clone())
                    .unwrap_or_else(|error| panic!("{seat:?}'s {action:?} is refused: {error:?}"));
                let results = [AiActionResult {
                    action,
                    state: self.state.clone(),
                    events: result.events,
                    log_entries: result.log_entries,
                }];
                self.watch.observe(&results, &self.configs, &self.session);
            }

            /// Passes each priority and answers each prompt with the first of `answers` legal
            /// there, else the first legal action, until `done` or a shortcut offer.
            fn settle(&mut self, answers: &[GameAction], done: impl Fn(&GameState) -> bool) {
                for _ in 0..200 {
                    if done(&self.state) || at_offer(&self.state) {
                        return;
                    }
                    let action = match self.state.waiting_for {
                        WaitingFor::Priority { .. } => GameAction::PassPriority,
                        _ => {
                            let legal = legal_actions(&self.state);
                            answers
                                .iter()
                                .find(|answer| legal.contains(answer))
                                .or(legal.first())
                                .cloned()
                                .unwrap_or_else(|| {
                                    panic!("no legal action at {:?}", self.state.waiting_for)
                                })
                        }
                    };
                    self.act(action);
                }
                panic!("the play runs on at {:?}", self.state.waiting_for);
            }

            /// Takes `action`, then settles to P0's empty-stack priority.
            fn play(&mut self, action: GameAction, answers: &[GameAction]) {
                self.act(action);
                self.settle(answers, idle);
            }

            /// Declines each offer that interrupts the play, none of them for a loop without end, and
            /// settles to P0's empty-stack priority.
            fn decline_finite_offers(&mut self) {
                while let WaitingFor::LoopShortcut {
                    predicted_winner,
                    certificate,
                    schema,
                    ..
                } = &self.state.waiting_for
                {
                    assert_eq!(certificate.unbounded, [], "the offer is finite");
                    assert_eq!(*predicted_winner, None, "the offer names no winner");
                    assert!(
                        matches!(schema.iteration_count, IterationCount::Fixed(_)),
                        "the offer is finite: {:?}",
                        schema.iteration_count
                    );
                    self.play(GameAction::DeclineShortcut, &[]);
                }
            }

            fn count(&self) -> u32 {
                self.watch.report.packages[0].repetitions.count
            }

            fn findings(self) -> Vec<Finding> {
                self.watch.into_report().findings
            }

            fn life(&self, seat: PlayerId) -> i32 {
                self.state.players[usize::from(seat.0)].life
            }

            /// Heliod gives P0's Walking Ballista lifelink.
            fn give_lifelink(&mut self) {
                let heliod = named(&self.state, P0, "Heliod, Sun-Crowned");
                let ballista = named(&self.state, P0, "Walking Ballista");
                let lifelink = ability(&self.state, heliod, "gains lifelink");
                self.play(lifelink, &[target(TargetRef::Object(ballista))]);
            }

            /// P0's Walking Ballista pings `at`, Heliod's trigger putting the counter back.
            fn ping(&mut self, at: TargetRef) {
                let ballista = named(&self.state, P0, "Walking Ballista");
                let ping = ability(&self.state, ballista, "Remove a +1/+1 counter");
                self.play(ping, &[target(at), target(TargetRef::Object(ballista))]);
            }

            /// P0 casts Scurry Oak and takes each Squirrel, the triggers naming Oak, until `done`.
            fn grow_oak(&mut self, done: impl Fn(&GameState) -> bool) {
                let oak = named(&self.state, P0, "Scurry Oak");
                self.act(GameAction::CastSpell {
                    object_id: oak,
                    card_id: self.state.objects[&oak].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                });
                self.settle(
                    &[
                        GameAction::DecideOptionalEffect { accept: true },
                        target(TargetRef::Object(oak)),
                    ],
                    done,
                );
            }

            /// P0 casts `name` from wherever it may.
            fn cast(&mut self, name: &str, answers: &[GameAction]) {
                let mut casts = legal_actions(&self.state).into_iter();
                let cast = casts
                    .find(|action| match action {
                        GameAction::CastSpell { object_id, .. } => {
                            self.state.objects[object_id].name == name
                        }
                        _ => false,
                    })
                    .unwrap_or_else(|| panic!("{name} can be cast"));
                self.play(cast, answers);
            }

            /// P0 taps each of its lands for mana.
            fn float_lands(&mut self) {
                let untapped = |state: &GameState| {
                    let mut actions = legal_actions_full(state).2.into_values().flatten();
                    actions.find(|action| matches!(action, GameAction::TapLandForMana { .. }))
                };
                while let Some(tap) = untapped(&self.state) {
                    self.act(tap);
                }
            }

            /// Ghave trades a +1/+1 counter of `bearer` for a Saproling.
            fn grow_saproling(&mut self, bearer: ObjectId) {
                let ghave = named(&self.state, P0, "Ghave, Guru of Spores");
                let grow = ability(&self.state, ghave, "Remove a +1/+1 counter");
                self.play(grow, &[sacrifice(bearer)]);
            }

            /// P0 sacrifices a Saproling to Ashnod's Altar for {C}{C}.
            fn ashnod(&mut self) {
                let altar = named(&self.state, P0, "Ashnod's Altar");
                let saproling = named(&self.state, P0, "Saproling");
                self.act(ability(&self.state, altar, "Sacrifice a creature"));
                self.play(sacrifice(saproling), &[]);
            }

            /// P0 sacrifices `fodder` to Phyrexian Altar for {B}.
            fn altar(&mut self, fodder: ObjectId) {
                let altar = named(&self.state, P0, "Phyrexian Altar");
                self.act(ability(&self.state, altar, "Sacrifice a creature"));
                self.act(sacrifice(fodder));
                self.act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Black),
                    count: 1,
                });
                self.settle(&[], idle);
            }
        }

        fn heliod_board(
            players: u8,
            loop_detection: LoopDetectionMode,
            more: &[(PlayerId, &str, Zone, usize)],
        ) -> Script {
            let mut listed = vec![
                (P0, "Heliod, Sun-Crowned", Zone::Battlefield, 1),
                (P0, "Walking Ballista", Zone::Battlefield, 1),
                (P0, "Plains", Zone::Battlefield, 2),
            ];
            listed.extend_from_slice(more);
            Script::new(board(players, loop_detection, &listed), &HELIOD_PACKAGE)
        }

        fn oak_board(
            loop_detection: LoopDetectionMode,
            more: &[(PlayerId, &str, Zone, usize)],
        ) -> Script {
            let mut listed = vec![
                (P0, "Ivy Lane Denizen", Zone::Battlefield, 1),
                (P0, "Forest", Zone::Battlefield, 3),
                (P0, "Scurry Oak", Zone::Hand, 1),
            ];
            listed.extend_from_slice(more);
            Script::new(board(2, loop_detection, &listed), &OAK_PACKAGE)
        }

        fn heliod_offer(more: &[(PlayerId, &str, Zone, usize)]) -> Script {
            let mut script = heliod_board(2, LoopDetectionMode::Interactive, more);
            script.give_lifelink();
            for _ in 0..4 {
                if !at_offer(&script.state) {
                    script.ping(TargetRef::Player(P1));
                }
            }
            assert!(at_offer(&script.state), "reach guard: P0 is offered");
            script
        }

        fn altar_board(loop_detection: LoopDetectionMode, bears: usize) -> Script {
            let mut listed: Vec<_> = ALTAR_PACKAGE
                .iter()
                .map(|card| (P0, *card, Zone::Battlefield, 1))
                .collect();
            listed.push((P0, "Grizzly Bears", Zone::Battlefield, bears));
            Script::new(board(4, loop_detection, &listed), &ALTAR_PACKAGE)
        }

        #[test]
        fn sacrificed_fodder_is_no_repetition() {
            let mut script = altar_board(LoopDetectionMode::Interactive, 3);
            let step = Step::of(&script.state);
            for _ in 0..3 {
                let bear = permanent(&script.state, "Grizzly Bears");
                script.altar(bear);
            }
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(permanents(&script.state, "Grizzly Bears"), 0, "reach guard");
            assert_eq!(Step::of(&script.state), step, "reach guard: one step");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        #[test]
        fn sacrificed_tokens_are_no_repetition() {
            let mut grown = oak_board(
                LoopDetectionMode::Off,
                &[
                    (P0, "Phyrexian Altar", Zone::Battlefield, 1),
                    (P0, "Pitiless Plunderer", Zone::Battlefield, 1),
                    (P0, "Reassembling Skeleton", Zone::Graveyard, 1),
                ],
            );
            grown.grow_oak(|state| permanents(state, "Squirrel") >= 3);
            let oak = named(&grown.state, P0, "Scurry Oak");
            grown.settle(
                &[
                    GameAction::DecideOptionalEffect { accept: false },
                    target(TargetRef::Object(oak)),
                ],
                idle,
            );
            assert_eq!(permanents(&grown.state, "Squirrel"), 3, "reach guard");
            let mut script = Script::new(grown.state, &ALTAR_PACKAGE);
            let step = Step::of(&script.state);
            for _ in 0..3 {
                let squirrel = named(&script.state, P0, "Squirrel");
                script.altar(squirrel);
            }
            assert_eq!(permanents(&script.state, "Squirrel"), 0, "reach guard");
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(Step::of(&script.state), step, "reach guard: one step");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Animar and Hullbreaker Horror act on each of three different creature spells, and Beast
        /// Whisperer's draws keep the hand at its size.
        #[test]
        fn three_different_creature_spells_are_no_repetition() {
            let package = ["Animar, Soul of Elements", "Hullbreaker Horror"];
            let creatures = ["Memnite", "Ornithopter", "Phyrexian Walker"];
            let mut listed = vec![
                (P1, "Grizzly Bears", Zone::Battlefield, 3),
                (P0, "Beast Whisperer", Zone::Battlefield, 1),
            ];
            listed.extend(package.map(|card| (P0, card, Zone::Battlefield, 1)));
            listed.extend(creatures.map(|card| (P0, card, Zone::Hand, 1)));
            let mut script =
                Script::new(board(2, LoopDetectionMode::Interactive, &listed), &package);
            let step = Step::of(&script.state);
            for creature in creatures {
                let bear = permanent(&script.state, "Grizzly Bears");
                let horror = [
                    GameAction::SelectModes { indices: vec![1] },
                    target(TargetRef::Object(bear)),
                ];
                script.cast(creature, &horror);
            }
            assert_eq!(script.state.players[0].hand.len(), 3, "reach guard");
            let animar = named(&script.state, P0, "Animar, Soul of Elements");
            assert_eq!(plus_counters(&script.state, animar), 3, "reach guard");
            assert_eq!(permanents(&script.state, "Grizzly Bears"), 0, "reach guard");
            assert_eq!(Step::of(&script.state), step, "reach guard: one step");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Tapped tokens, as after an attack, are fodder all the same.
        #[test]
        fn sacrificed_tapped_tokens_are_no_repetition() {
            let mut state = altar_board(LoopDetectionMode::Interactive, 3).state;
            for id in state.battlefield.clone() {
                let object = state.objects.get_mut(&id).expect("on the battlefield");
                if object.name == "Grizzly Bears" {
                    (object.is_token, object.tapped) = (true, true);
                }
            }
            let mut script = Script::new(state, &ALTAR_PACKAGE);
            for _ in 0..3 {
                let bear = named(&script.state, P0, "Grizzly Bears");
                script.altar(bear);
            }
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Mob Rule lends P0 three Bears, which attack and are then fodder.
        #[test]
        fn sacrificed_stolen_creatures_are_no_repetition() {
            let mut listed = vec![
                (P0, "Mountain", Zone::Battlefield, 6),
                (P0, "Mob Rule", Zone::Hand, 1),
                (P1, "Grizzly Bears", Zone::Battlefield, 3),
            ];
            listed.extend(ALTAR_PACKAGE.map(|card| (P0, card, Zone::Battlefield, 1)));
            let state = board(2, LoopDetectionMode::Interactive, &listed);
            let mut script = Script::new(state, &ALTAR_PACKAGE);
            let small = GameAction::SelectModes { indices: vec![1] };
            script.cast("Mob Rule", &[small]);
            script.act(GameAction::PassPriority);
            script.settle(&[], |state| {
                matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
            });
            let bears = script.state.battlefield.iter().copied();
            let attacks = bears
                .filter(|id| script.state.objects[id].name == "Grizzly Bears")
                .map(|id| (id, AttackTarget::Player(P1)))
                .collect();
            script.act(GameAction::DeclareAttackers {
                attacks,
                bands: vec![],
            });
            script.settle(&[], |state| {
                state.phase == Phase::PostCombatMain && idle(state)
            });
            for _ in 0..3 {
                let bear = permanent(&script.state, "Grizzly Bears");
                let object = &script.state.objects[&bear];
                assert!(object.tapped && object.owner == P1, "reach guard");
                script.altar(bear);
            }
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Automated Assembly Line replaces each Robot, so only the energy runs down.
        #[test]
        fn spent_energy_is_no_repetition() {
            let mut listed = vec![(P0, "Automated Assembly Line", Zone::Battlefield, 1)];
            listed.extend(ALTAR_PACKAGE.map(|card| (P0, card, Zone::Battlefield, 1)));
            let mut state = board(2, LoopDetectionMode::Off, &listed);
            state.players[0].energy = 9;
            let mut script = Script::new(state, &ALTAR_PACKAGE);
            for _ in 0..3 {
                let line = named(&script.state, P0, "Automated Assembly Line");
                script.play(ability(&script.state, line, "Create a tapped"), &[]);
                let robot = permanent(&script.state, "Robot");
                script.altar(robot);
            }
            assert_eq!(script.state.players[0].energy, 0, "reach guard");
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Young Pyromancer replaces each Elemental and the Treasure pays for the next Bolt, so only
        /// the hand runs down.
        #[test]
        fn three_bolts_are_no_repetition() {
            let mut listed = vec![
                (P0, "Young Pyromancer", Zone::Battlefield, 1),
                (P0, "Mountain", Zone::Battlefield, 1),
                (P0, "Reassembling Skeleton", Zone::Library, 1),
                (P0, "Lightning Bolt", Zone::Hand, 3),
            ];
            listed.extend(
                ALTAR_PACKAGE[..2]
                    .iter()
                    .map(|card| (P0, *card, Zone::Battlefield, 1)),
            );
            let state = board(2, LoopDetectionMode::Interactive, &listed);
            let mut script = Script::new(state, &ALTAR_PACKAGE);
            let step = Step::of(&script.state);
            for _ in 0..3 {
                script.cast("Lightning Bolt", &[target(TargetRef::Player(P1))]);
                let elemental = named(&script.state, P0, "Elemental");
                script.altar(elemental);
            }
            assert_eq!(script.life(P1), 11, "reach guard: three Bolts");
            assert_eq!(permanents(&script.state, "Elemental"), 0, "reach guard");
            assert_eq!(permanents(&script.state, "Treasure"), 1, "reach guard");
            assert_eq!(Step::of(&script.state), step, "reach guard: one step");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Luminous Broodmoth, which makes this a loop, is still in the library, so each return of
        /// the Skeleton is paid from the six Swamps, tapped as needed or all at the start. The engine
        /// offers the plays while the floating mana lasts (CR 118.3 + CR 733.2a), and that offer
        /// makes them no repetition either.
        #[test]
        fn spent_mana_is_no_repetition() {
            let package = [
                "Pitiless Plunderer",
                "Reassembling Skeleton",
                "Viscera Seer",
                "Luminous Broodmoth",
            ];
            for float in [false, true] {
                let mut listed = vec![
                    (P0, package[3], Zone::Library, 1),
                    (P0, "Swamp", Zone::Battlefield, 6),
                ];
                listed.extend(
                    package[..3]
                        .iter()
                        .map(|card| (P0, *card, Zone::Battlefield, 1)),
                );
                let state = board(2, LoopDetectionMode::Interactive, &listed);
                let mut script = Script::new(state, &package);
                let step = Step::of(&script.state);
                if float {
                    script.float_lands();
                }
                let floating = script.state.players[0].mana_pool.total();
                assert_eq!(floating, if float { 6 } else { 0 }, "reach guard");
                let skeleton = named(&script.state, P0, "Reassembling Skeleton");
                let seer = named(&script.state, P0, "Viscera Seer");
                for _ in 0..3 {
                    script.act(ability(&script.state, seer, "Sacrifice a creature"));
                    script.play(sacrifice(skeleton), &[]);
                    script.decline_finite_offers();
                    script.play(ability(&script.state, skeleton, "Return this card"), &[]);
                    script.decline_finite_offers();
                }
                assert_eq!(
                    script.state.objects[&skeleton].zone,
                    Zone::Battlefield,
                    "reach guard"
                );
                assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
                assert_eq!(Step::of(&script.state), step, "reach guard: one step");
                assert_eq!(script.count(), 0, "float: {float}");
                let offers = &script.watch.report.offers;
                assert_eq!(!offers.is_empty(), float, "{offers:?}");
                assert_eq!(script.findings(), [], "float: {float}");
            }
        }

        /// Ashnod's Altar gives back two mana for the Skeleton's {1}{B}, so the total stays and only
        /// the black mana runs down.
        #[test]
        fn spent_black_mana_is_no_repetition() {
            let package = [
                "Ashnod's Altar",
                "Reassembling Skeleton",
                "Pitiless Plunderer",
            ];
            let listed = [
                (P0, package[0], Zone::Battlefield, 1),
                (P0, package[1], Zone::Battlefield, 1),
                (P0, package[2], Zone::Library, 1),
                (P0, "Swamp", Zone::Battlefield, 6),
            ];
            let state = board(2, LoopDetectionMode::Interactive, &listed);
            let mut script = Script::new(state, &package);
            script.float_lands();
            let skeleton = named(&script.state, P0, "Reassembling Skeleton");
            let altar = named(&script.state, P0, "Ashnod's Altar");
            for _ in 0..3 {
                script.act(ability(&script.state, altar, "Sacrifice a creature"));
                script.play(sacrifice(skeleton), &[]);
                script.play(ability(&script.state, skeleton, "Return this card"), &[]);
                assert_eq!(
                    script.state.objects[&skeleton].zone,
                    Zone::Battlefield,
                    "reach guard"
                );
                let floating = script.state.players[0].mana_pool.total();
                assert_eq!(floating, 6, "reach guard");
            }
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Cathodion's own mana pays its escape. Milling P1 leaves nine Islands to exile and no more;
        /// milling P0 replaces them.
        #[test]
        fn only_a_loop_that_refills_the_graveyard_repeats() {
            let package = ["Altar of Dementia", "Cathodion", "Underworld Breach"];
            for (milled, loop_detection, count) in [
                (P1, LoopDetectionMode::Interactive, 0),
                (P0, LoopDetectionMode::Off, 3),
            ] {
                let mut listed = vec![
                    (P0, "Island", Zone::Graveyard, 9),
                    (P0, "Island", Zone::Library, 4),
                ];
                listed.extend(package.map(|card| (P0, card, Zone::Battlefield, 1)));
                let state = board(2, loop_detection, &listed);
                let mut script = Script::new(state, &package);
                let altar = named(&script.state, P0, "Altar of Dementia");
                let cathodion = named(&script.state, P0, "Cathodion");
                for _ in 0..3 {
                    let mill = ability(&script.state, altar, "Sacrifice a creature");
                    let answers = [sacrifice(cathodion), target(TargetRef::Player(milled))];
                    script.play(mill, &answers);
                    script.cast("Cathodion", &[]);
                }
                let zones = script
                    .state
                    .objects
                    .values()
                    .filter(|card| card.owner == P0);
                let left = zones.filter(|card| card.zone == Zone::Graveyard).count();
                assert_eq!(left, count as usize * 3, "reach guard");
                assert_eq!(permanents(&script.state, "Cathodion"), 1, "reach guard");
                assert_eq!(script.count(), count, "{milled:?}");
                assert_eq!(script.findings().len(), usize::from(count > 0));
            }
        }

        /// Animar makes each Eternal Scourge free, so only the exiled cards run down.
        #[test]
        fn cards_spent_from_exile_are_no_repetition() {
            let mut listed = vec![
                (P0, "Animar, Soul of Elements", Zone::Battlefield, 1),
                (P0, "Eternal Scourge", Zone::Exile, 3),
            ];
            listed.extend(ALTAR_PACKAGE.map(|card| (P0, card, Zone::Battlefield, 1)));
            let mut state = board(2, LoopDetectionMode::Interactive, &listed);
            let animar = named(&state, P0, "Animar, Soul of Elements");
            let object = state.objects.get_mut(&animar).expect("on the board");
            let counters = object.counters_mut(Reader::Outside);
            counters.insert(CounterType::Plus1Plus1, 3);
            let mut script = Script::new(state, &ALTAR_PACKAGE);
            for _ in 0..3 {
                script.cast("Eternal Scourge", &[]);
                let scourge = permanent(&script.state, "Eternal Scourge");
                script.altar(scourge);
            }
            assert_eq!(permanents(&script.state, "Treasure"), 3, "reach guard");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Luminous Broodmoth returns each creature once, with a flying counter that bars a second time.
        #[test]
        fn creatures_returned_once_are_no_repetition() {
            let package = ["Goblin Bombardment", "Luminous Broodmoth"];
            let creatures = ["Memnite", "Grizzly Bears", "Llanowar Elves"];
            let mut listed = package
                .map(|card| (P0, card, Zone::Battlefield, 1))
                .to_vec();
            listed.extend(creatures.map(|card| (P0, card, Zone::Battlefield, 1)));
            let state = board(2, LoopDetectionMode::Interactive, &listed);
            let mut script = Script::new(state, &package);
            let bombardment = named(&script.state, P0, "Goblin Bombardment");
            for creature in creatures {
                let fodder = permanent(&script.state, creature);
                let shot = ability(&script.state, bombardment, "Sacrifice a creature");
                let answers = [sacrifice(fodder), target(TargetRef::Player(P1))];
                script.play(shot, &answers);
                let returned = permanent(&script.state, creature);
                let counters = script.state.objects[&returned].counters(Reader::Outside);
                assert_eq!(counters.len(), 1, "reach guard: {creature}");
            }
            assert_eq!(script.life(P1), 17, "reach guard: three shots");
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// The same with a package's own creatures.
        #[test]
        fn package_creatures_returned_once_are_no_repetition() {
            let package = [
                "Pitiless Plunderer",
                "Reassembling Skeleton",
                "Viscera Seer",
                "Luminous Broodmoth",
            ];
            let listed = package.map(|card| (P0, card, Zone::Battlefield, 1));
            let state = board(2, LoopDetectionMode::Interactive, &listed);
            let mut script = Script::new(state, &package);
            for creature in &package[..3] {
                let seer = permanent(&script.state, "Viscera Seer");
                let fodder = permanent(&script.state, creature);
                script.act(ability(&script.state, seer, "Sacrifice a creature"));
                script.play(sacrifice(fodder), &[]);
                let returned = permanent(&script.state, creature);
                let counters = script.state.objects[&returned].counters(Reader::Outside);
                assert_eq!(counters.len(), 1, "reach guard: {creature}");
            }
            assert_eq!(script.count(), 0);
            assert_eq!(script.findings(), []);
        }

        /// Ghave with its five +1/+1 counters, a Swamp for its first {1}, and P0's `others`, each its
        /// owner's card with one counter of the kind.
        fn ghave_board(
            loop_detection: LoopDetectionMode,
            season: Zone,
            others: &[(PlayerId, &str, CounterType)],
        ) -> Script {
            let mut listed = vec![
                (P0, "Ashnod's Altar", Zone::Battlefield, 1),
                (P0, "Doubling Season", season, 1),
                (P0, "Ghave, Guru of Spores", Zone::Battlefield, 1),
                (P0, "Swamp", Zone::Battlefield, 1),
            ];
            let bearers = others.iter();
            listed.extend(bearers.map(|(owner, card, _)| (*owner, *card, Zone::Battlefield, 1)));
            let mut state = board(2, loop_detection, &listed);
            let ghave = (P0, "Ghave, Guru of Spores", CounterType::Plus1Plus1);
            for ((owner, card, kind), count) in [(ghave, 5)]
                .into_iter()
                .chain(others.iter().cloned().map(|other| (other, 1)))
            {
                let id = named(&state, owner, card);
                let object = state.objects.get_mut(&id).expect("on the board");
                object.base_controller = Some(P0);
                object.counters_mut(Reader::Outside).insert(kind, count);
            }
            state.layers_dirty = LayersDirty::full();
            engine::game::public_state::finalize_public_state(&mut state);
            Script::new(state, &GHAVE_PACKAGE)
        }

        /// Doubling Season is still in the library, so each Saproling costs a counter for good.
        #[test]
        fn spent_counters_are_no_repetition() {
            let ghave = (P0, "Ghave, Guru of Spores", CounterType::Plus1Plus1);
            let others = [
                (P0, "Memnite"),
                (P0, "Grizzly Bears"),
                (P1, "Llanowar Elves"),
            ]
            .map(|(owner, card)| (owner, card, CounterType::Plus1Plus1));
            // Detection offers to spend Ghave's five, but not a counter of each of three creatures.
            for (loop_detection, others, bearers) in [
                (
                    LoopDetectionMode::Off,
                    &[][..],
                    [ghave.clone(), ghave.clone(), ghave],
                ),
                (LoopDetectionMode::Interactive, &others[..], others.clone()),
            ] {
                let mut script = ghave_board(loop_detection, Zone::Library, others);
                let step = Step::of(&script.state);
                for (owner, card, _) in &bearers {
                    let bearer = named(&script.state, *owner, card);
                    let before = plus_counters(&script.state, bearer);
                    script.grow_saproling(bearer);
                    script.ashnod();
                    let after = plus_counters(&script.state, bearer);
                    assert_eq!(after + 1, before, "reach guard: {card}");
                }
                assert_eq!(permanents(&script.state, "Saproling"), 0, "reach guard");
                assert_eq!(Step::of(&script.state), step, "reach guard: one step");
                assert_eq!(script.count(), 0, "{bearers:?}");
                assert_eq!(script.findings(), [], "{bearers:?}");
            }
        }

        /// Doubling Season makes two Saprolings of a counter and two counters of a Saproling, so each
        /// round after the Swamp's renews all it spends. The -1/-1 counter it takes off a creature was
        /// no supply.
        #[test]
        fn a_loop_that_renews_its_counters_is_a_repetition() {
            let withered = ["Grizzly Bears", "Ornithopter", "Phyrexian Walker"]
                .map(|card| (P0, card, CounterType::Minus1Minus1));
            let mut script = ghave_board(LoopDetectionMode::Off, Zone::Battlefield, &withered);
            let ghave = named(&script.state, P0, "Ghave, Guru of Spores");
            for (repetitions, (owner, card, _)) in (0..).zip(withered) {
                let creature = named(&script.state, owner, card);
                script.grow_saproling(ghave);
                script.ashnod();
                let saproling = named(&script.state, P0, "Saproling");
                let feed = ability(&script.state, ghave, "Sacrifice a creature");
                let answers = [target(TargetRef::Object(creature)), sacrifice(saproling)];
                script.play(feed, &answers);
                assert_eq!(
                    plus_counters(&script.state, creature),
                    1,
                    "reach guard: one of two counters met the -1/-1 counter"
                );
                assert_eq!(script.count(), repetitions);
            }
        }

        /// Splinter Twin's only ability is one it grants, so Midnight Guard alone can act.
        #[test]
        fn a_package_is_watched_when_two_of_its_cards_can_act() {
            for (package, watched) in [
                (["Midnight Guard", "Splinter Twin"], false),
                (OAK_PACKAGE, true),
            ] {
                let listed = package.map(|card| (P0, card, Zone::Library, 1));
                let state = board(2, LoopDetectionMode::Off, &listed);
                let mut report = Script::new(state, &package).watch.into_report();
                assert_eq!(
                    serde_json::json!(report)["packages"][0]["watched"],
                    serde_json::json!(watched),
                    "{package:?}"
                );
                report.packages[0].assembled_turn = Some(1);
                let mut run = ShortcutRun::default();
                run.record(1, 0, RunOutcome::Completed, report);
                let unwatched = usize::from(!watched);
                assert!(
                    run.covered().contains(&format!(
                        " {unwatched} with an assembled package not watched"
                    )),
                    "{package:?}: {}",
                    run.covered()
                );
            }
        }

        /// Splinter Twin lets Grizzly Bears act beside Midnight Guard, by an ability not its own.
        #[test]
        fn an_unwatched_package_performs_no_repetition() {
            // Splinter Twin enters while the Bears are alone, so it enchants them.
            let listed = ["Grizzly Bears", "Splinter Twin", "Midnight Guard"]
                .map(|card| (P0, card, Zone::Battlefield, 1));
            let state = board(2, LoopDetectionMode::Off, &listed);
            let bears = named(&state, P0, "Grizzly Bears");
            let mut script = Script::new(state, &["Grizzly Bears", "Midnight Guard"]);
            let copy = ability(&script.state, bears, "Create a token");
            script.play(copy, &[]);
            assert_eq!(permanents(&script.state, "Grizzly Bears"), 2, "reach guard");
            assert_eq!(script.count(), 0);
        }

        #[test]
        fn a_spells_delayed_trigger_acts_for_it() {
            let package = ["Ashnod's Altar", "First Day of Class"];
            let listed = [
                (P0, "Ashnod's Altar", Zone::Battlefield, 1),
                (P0, "Putrid Goblin", Zone::Battlefield, 1),
                (P0, "Mountain", Zone::Battlefield, 2),
                (P0, "First Day of Class", Zone::Hand, 1),
            ];
            let mut script = Script::new(board(2, LoopDetectionMode::Off, &listed), &package);
            assert!(script.watch.report.packages[0].watched);
            let first_day = named(&script.state, P0, "First Day of Class");
            let cast = GameAction::CastSpell {
                object_id: first_day,
                card_id: script.state.objects[&first_day].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            };
            script.play(cast, &[]);
            let altar = named(&script.state, P0, "Ashnod's Altar");
            for repetitions in 1..=3 {
                let goblin = named(&script.state, P0, "Putrid Goblin");
                script.act(ability(&script.state, altar, "Sacrifice a creature"));
                script.play(sacrifice(goblin), &[]);
                assert_eq!(
                    permanents(&script.state, "Putrid Goblin"),
                    1,
                    "reach guard: the Goblin is back"
                );
                assert_eq!(script.count(), repetitions);
            }
        }

        #[test]
        fn a_returned_package_creature_is_a_repetition() {
            let mut script = altar_board(LoopDetectionMode::Off, 0);
            for _ in 0..2 {
                let skeleton = named(&script.state, P0, "Reassembling Skeleton");
                script.altar(skeleton);
                let raise = ability(&script.state, skeleton, "Return this card");
                script.play(raise, &[]);
                assert_eq!(
                    permanents(&script.state, "Reassembling Skeleton"),
                    1,
                    "reach guard: the Skeleton is back"
                );
            }
            assert_eq!(script.count(), 2);
        }

        /// The player's dump, restored at P0's offer. Regenerating it requires re-gzipping it.
        fn familiar_offer_state() -> GameState {
            use std::io::Read;
            let bytes =
                include_bytes!("../../../engine/tests/fixtures/familiar_relic_turn5_2p.json.gz");
            let mut json = String::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_string(&mut json)
                .expect("the Familiar dump inflates");
            let json = engine::types::game_state::record_captured_onsets_json(&json);
            let document: serde_json::Value =
                serde_json::from_str(&json).expect("the Familiar dump is JSON");
            serde_json::from_value::<engine::types::game_state::PersistedGameState>(
                document["gameState"].clone(),
            )
            .expect("the Familiar dump decodes")
            .into_game_state()
            .expect("the Familiar dump restores")
        }

        #[test]
        fn the_familiar_loop_counts_each_play() {
            let mut state = familiar_offer_state();
            apply(&mut state, P0, GameAction::DeclineShortcut).expect("P0 declines");
            state.loop_detection = LoopDetectionMode::Off;
            let mut script = Script::new(state, &FAMILIAR_PACKAGE);
            let life = script.life(P1);
            for _ in 0..2 {
                let familiar = named(&script.state, P0, "Cauldron Familiar");
                if script.state.objects[&familiar].zone == Zone::Battlefield {
                    let feeder = named(&script.state, P0, "Carrion Feeder");
                    let feed = ability(&script.state, feeder, "Sacrifice a creature");
                    script.play(feed, &[sacrifice(familiar)]);
                }
                let raise = ability(&script.state, familiar, "Sacrifice a Food");
                script.play(raise, &[]);
            }
            assert_eq!(script.life(P1), life - 2, "reach guard: two drains");
            assert_eq!(script.count(), 2);
        }

        #[test]
        fn each_ballista_ping_is_a_repetition() {
            let mut script = heliod_board(2, LoopDetectionMode::Off, &[]);
            script.give_lifelink();
            for _ in 0..2 {
                script.ping(TargetRef::Player(P1));
            }
            assert_eq!(script.life(P1), 18, "reach guard: two pings");
            assert_eq!(script.count(), 2);
            assert_eq!(script.findings(), [], "a seat at the need is not past it");
        }

        #[test]
        fn a_package_is_assembled_when_its_last_card_is_cast_or_played() {
            let land = (P0, "Forest", Zone::Hand, 1);
            let state = oak_board(LoopDetectionMode::Off, &[land]).state;
            let forest = state
                .objects
                .values()
                .find(|object| object.name == "Forest" && object.zone == Zone::Hand)
                .expect("a Forest is in hand");
            let play = GameAction::PlayLand {
                object_id: forest.id,
                card_id: forest.card_id,
            };
            let mut script = Script::new(state, &["Forest", "Scurry Oak"]);
            script.act(play);
            assert_eq!(script.watch.report.packages[0].assembled_turn, None);
            script.grow_oak(|state| permanents(state, "Scurry Oak") == 1);
            assert_eq!(
                script.watch.report.packages[0].assembled_turn,
                Some(script.state.turn_number)
            );
        }

        #[test]
        fn the_report_holds_an_offer_its_answers_and_the_first_repetition() {
            let bolt = [
                (P1, "Lightning Bolt", Zone::Hand, 1),
                (P1, "Mountain", Zone::Battlefield, 1),
            ];
            let mut script = heliod_offer(&bolt);
            let WaitingFor::LoopShortcut {
                predicted_winner,
                certificate,
                schema,
                ..
            } = script.state.waiting_for.clone()
            else {
                unreachable!("heliod_offer stops at the offer");
            };
            let step = Step::of(&script.state);
            let declared = GameAction::DeclareShortcut {
                count: schema.iteration_count.clone(),
                template: None,
            };
            script.act(declared.clone());
            let shorten = shorten_at_zero(&script);
            script.act(shorten.clone());
            let report = serde_json::json!(script.watch.into_report());
            assert_eq!(
                report["offers"],
                serde_json::json!([{
                    "family": "Loop",
                    "turn": step.turn,
                    "phase": step.phase,
                    "proposer": 0,
                    "count": schema.iteration_count,
                    "win_kind": certificate.win_kind,
                    "predicted_winner": predicted_winner,
                    "answer": declared,
                    "responses": [{ "seat": 1, "answer": shorten, "zero_place": true }],
                }])
            );
            assert_eq!(
                report["packages"][0]["first_repetition"],
                serde_json::json!(step)
            );
        }

        #[test]
        fn three_pings_in_a_step_without_an_offer_are_undetected() {
            let mut script = heliod_board(2, LoopDetectionMode::Off, &[]);
            let step = Step::of(&script.state);
            script.give_lifelink();
            for _ in 0..3 {
                script.ping(TargetRef::Player(P1));
            }
            assert_eq!(script.life(P1), 17, "reach guard: three pings");
            assert_eq!(
                script.findings(),
                [Finding::Undetected {
                    seat: P0,
                    package: HELIOD_PACKAGE.map(str::to_string).into(),
                    step,
                    count: 3,
                }]
            );
        }

        #[test]
        fn repetitions_are_counted_by_the_step() {
            let mut script = heliod_board(2, LoopDetectionMode::Off, &[]);
            script.give_lifelink();
            for _ in 0..2 {
                script.ping(TargetRef::Player(P1));
            }
            assert_eq!(script.count(), 2);
            script.act(GameAction::PassPriority);
            script.settle(
                &[GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                }],
                |state| state.phase == Phase::PostCombatMain && idle(state),
            );
            script.ping(TargetRef::Player(P1));
            assert_eq!(script.life(P1), 17, "reach guard: the third ping");
            assert_eq!(script.count(), 1);
            assert_eq!(script.findings(), []);
        }

        #[test]
        fn another_seats_ballista_is_no_repetition_of_this_seats_package() {
            let mut script = heliod_board(
                2,
                LoopDetectionMode::Off,
                &[(P1, "Walking Ballista", Zone::Battlefield, 1)],
            );
            script.give_lifelink();
            let theirs = named(&script.state, P1, "Walking Ballista");
            for _ in 0..2 {
                script.act(GameAction::PassPriority);
                assert_eq!(
                    script.state.waiting_for,
                    WaitingFor::Priority { player: P1 }
                );
                let ping = ability(&script.state, theirs, "Remove a +1/+1 counter");
                script.play(ping, &[target(TargetRef::Player(P0))]);
            }
            assert_eq!(script.life(P0), 18, "reach guard: P1 pinged twice");
            assert_eq!(script.count(), 0);
        }

        #[test]
        fn another_seats_dying_creatures_leave_the_repetition_whole() {
            let mut script = heliod_board(
                2,
                LoopDetectionMode::Off,
                &[(P1, "Llanowar Elves", Zone::Battlefield, 2)],
            );
            script.give_lifelink();
            for _ in 0..2 {
                let elf = script
                    .state
                    .battlefield
                    .iter()
                    .copied()
                    .find(|id| script.state.objects[id].name == "Llanowar Elves")
                    .expect("an Elf is left");
                script.ping(TargetRef::Object(elf));
            }
            assert_eq!(
                permanents(&script.state, "Llanowar Elves"),
                0,
                "reach guard"
            );
            assert_eq!(script.life(P1), 20, "reach guard");
            let ballista = named(&script.state, P0, "Walking Ballista");
            assert_eq!(
                script.state.objects[&ballista].power(Reader::Outside),
                Some(2),
                "reach guard: the 0/0 Ballista has two counters"
            );
            assert_eq!(script.count(), 2);
        }

        #[test]
        fn a_trigger_only_period_is_a_repetition() {
            let mut script = oak_board(LoopDetectionMode::Off, &[]);
            script.grow_oak(|state| permanents(state, "Squirrel") >= 3);
            assert_eq!(permanents(&script.state, "Squirrel"), 3, "reach guard");
            assert!(script.count() >= 1);
        }

        #[test]
        fn the_offer_comes_within_its_need() {
            let script = heliod_offer(&[]);
            assert!(
                (1..=OFFER_NEEDS).contains(&script.count()),
                "{} repetitions at the offer",
                script.count()
            );
            assert_eq!(script.findings(), []);
        }

        #[test]
        fn a_step_with_an_offer_is_detected() {
            let mut script = heliod_offer(&[]);
            let step = Step::of(&script.state);
            script.act(GameAction::DeclineShortcut);
            script.settle(&[], idle);
            for _ in 0..2 {
                script.ping(TargetRef::Player(P1));
                if at_offer(&script.state) {
                    script.act(GameAction::DeclineShortcut);
                }
            }
            assert_eq!(Step::of(&script.state), step, "reach guard: one step");
            assert!(script.count() > OFFER_NEEDS, "reach guard: past the need");
            let findings = script.findings();
            assert!(
                !findings
                    .iter()
                    .any(|finding| matches!(finding, Finding::Undetected { .. })),
                "{findings:?}"
            );
        }

        #[test]
        fn declining_an_offer_that_names_the_proposer_the_winner_is_a_violation() {
            let mut script = heliod_offer(&[]);
            let WaitingFor::LoopShortcut {
                predicted_winner,
                schema,
                ..
            } = script.state.waiting_for.clone()
            else {
                unreachable!("heliod_offer stops at the offer");
            };
            assert_eq!(predicted_winner, Some(P0), "reach guard");
            let step = Step::of(&script.state);
            script.act(GameAction::DeclineShortcut);
            assert_eq!(
                script.watch.report.offers[0].answer,
                Some(GameAction::DeclineShortcut)
            );
            assert_eq!(
                script.findings(),
                [Finding::DeclinedOwnWin { seat: P0, step }]
            );

            let mut script = heliod_offer(&[]);
            let declared = GameAction::DeclareShortcut {
                count: schema.iteration_count,
                template: None,
            };
            script.act(declared.clone());
            assert_eq!(script.watch.report.offers[0].answer, Some(declared));
            assert_eq!(script.findings(), []);
        }

        #[test]
        fn declining_an_offer_that_names_no_winner_is_allowed() {
            let mut script = oak_board(LoopDetectionMode::Interactive, &[]);
            script.grow_oak(|_| false);
            assert!(
                matches!(
                    script.state.waiting_for,
                    WaitingFor::LoopShortcut {
                        proposer: P0,
                        predicted_winner: None,
                        ..
                    }
                ),
                "reach guard: {:?}",
                script.state.waiting_for
            );
            script.act(GameAction::DeclineShortcut);
            assert_eq!(script.findings(), []);
        }

        /// P0's twelve repetitions of the Familiar loop, proposed on the dump; `armed` gives P1
        /// Lightning Bolt and an untapped Mountain.
        fn familiar_window(armed: bool) -> Script {
            let mut state = familiar_offer_state();
            if armed {
                for (card, zone) in [
                    ("Lightning Bolt", Zone::Hand),
                    ("Mountain", Zone::Battlefield),
                ] {
                    let face = cards().get_face_by_name(card).expect("a fixture card");
                    let id = engine::game::deck_loading::create_object_from_card_face(
                        &mut state, face, P1,
                    );
                    engine::game::zones::move_to_zone(&mut state, id, zone, &mut Vec::new());
                }
                state.layers_dirty = LayersDirty::full();
            }
            let mut script = Script::new(state, &FAMILIAR_PACKAGE);
            script.act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(12),
                template: None,
            });
            assert!(
                matches!(script.state.waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == P1),
                "reach guard: P1 answers"
            );
            script
        }

        fn shorten_at_zero(script: &Script) -> GameAction {
            zero_place_shorten(&script.state, P1)
                .expect("reach guard: P1 has a zero place")
                .0
        }

        /// The names of the card an answer casts and of the object it targets.
        fn cast_and_target<'a>(
            state: &'a GameState,
            answer: &[GameAction],
        ) -> Option<(&'a str, &'a str)> {
            let [GameAction::CastSpell { object_id, .. }, GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            }, ..] = answer
            else {
                return None;
            };
            Some((
                &state.objects.get(object_id)?.name,
                &state.objects.get(target)?.name,
            ))
        }

        #[test]
        fn a_zero_place_shorten_without_a_proven_answer_is_a_violation() {
            let mut script = familiar_window(false);
            let step = Step::of(&script.state);
            let shorten = shorten_at_zero(&script);
            script.act(shorten);
            assert_eq!(
                script.findings(),
                [Finding::ZeroPlaceUnproven { seat: P1, step }]
            );
        }

        #[test]
        fn a_zero_place_answer_left_unplayed_is_a_violation() {
            let mut script = familiar_window(true);
            let shorten = shorten_at_zero(&script);
            let (_, answer) =
                zero_place_answer(&script.state, P1, &script.configs[&P1], &script.session)
                    .expect("reach guard: an answer is proven");
            assert_eq!(
                cast_and_target(&script.state, &answer),
                Some(("Lightning Bolt", "Samwise Gamgee")),
                "reach guard: {answer:?}"
            );
            script.act(shorten);
            // CR 733.2c: P1 must act here, so it leaves the answer at the Bolt's target.
            script.act(answer[0].clone());
            let step = Step::of(&script.state);
            let feeder = named(&script.state, P0, "Carrion Feeder");
            let elsewhere = target(TargetRef::Object(feeder));
            script.act(elsewhere.clone());
            assert_eq!(
                script.findings(),
                [Finding::ZeroPlaceNotFollowed {
                    seat: P1,
                    step,
                    expected: answer[1].clone().into(),
                    played: elsewhere.into(),
                }]
            );
        }

        #[test]
        fn the_ai_plays_the_answer_its_zero_place_shorten_owes() {
            let mut script = familiar_window(true);
            let shorten = shorten_at_zero(&script);
            let mut played = Vec::new();
            let Script {
                state,
                watch,
                configs,
                session,
            } = &mut script;
            run_driver_loop(
                state,
                &HashSet::from([P0, P1]),
                configs,
                &mut StdRng::seed_from_u64(0),
                session,
                6,
                &mut |results, _, _| {
                    played.extend(results.iter().map(|result| result.action.clone()));
                    watch.observe(results, configs, session);
                },
            );
            assert_eq!(played.first(), Some(&shorten), "reach guard");
            assert_eq!(
                cast_and_target(state, &played[1..]),
                Some(("Lightning Bolt", "Samwise Gamgee")),
                "reach guard: {played:?}"
            );
            assert_eq!(script.findings(), []);
        }
    }
}
