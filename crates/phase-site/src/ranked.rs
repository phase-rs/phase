use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::{require_origin, require_session};
use crate::config::PremadeDeck;
use crate::db::{db, insert_ledger};
use crate::economy;
use crate::AppState;

pub const RANKED_QUEUES: &[&str] = &["standard", "pioneer", "modern"];
pub const PLACEMENT_GAMES: u32 = 5;
pub const K_BASE: f64 = 32.0;
pub const K_PLACEMENT: f64 = 64.0;
pub const MYTHIC_DECAY_PER_DAY: u32 = 25;
pub const MYTHIC_GRACE_DAYS: u32 = 6;
pub const CLAIM_WINDOW_MS: i64 = 7 * 86_400_000;
pub const TIER_FLOOR_MIN_GAMES: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tier {
    pub key: &'static str,
    pub floor: u32,
    pub division_span: u32,
}

pub const BRONZE: Tier = Tier {
    key: "bronze",
    floor: 800,
    division_span: 200,
};
pub const SILVER: Tier = Tier {
    key: "silver",
    floor: 1000,
    division_span: 200,
};
pub const GOLD: Tier = Tier {
    key: "gold",
    floor: 1200,
    division_span: 200,
};
pub const PLATINUM: Tier = Tier {
    key: "platinum",
    floor: 1400,
    division_span: 200,
};
pub const DIAMOND: Tier = Tier {
    key: "diamond",
    floor: 1600,
    division_span: 200,
};
pub const MYTHIC: Tier = Tier {
    key: "mythic",
    floor: 1800,
    division_span: 0,
};

pub fn tier_for(mmr: u32) -> Tier {
    if mmr >= MYTHIC.floor {
        MYTHIC
    } else if mmr >= DIAMOND.floor {
        DIAMOND
    } else if mmr >= PLATINUM.floor {
        PLATINUM
    } else if mmr >= GOLD.floor {
        GOLD
    } else if mmr >= SILVER.floor {
        SILVER
    } else {
        BRONZE
    }
}

/// 4 (lowest) .. 1 (highest) within a tier; Mythic is always 1.
pub fn division_for(mmr: u32) -> u8 {
    let tier = tier_for(mmr);
    if tier.division_span == 0 {
        return 1;
    }
    let offset = mmr.saturating_sub(tier.floor);
    let step = (offset / (tier.division_span / 4).max(1)).min(3);
    (4 - step) as u8
}

pub fn rank_label(mmr: u32) -> String {
    let t = tier_for(mmr);
    let name = match t.key {
        "bronze" => "Bronze",
        "silver" => "Silver",
        "gold" => "Gold",
        "platinum" => "Platinum",
        "diamond" => "Diamond",
        _ => "Mythic",
    };
    if t.key == "mythic" {
        "Mythic".to_string()
    } else {
        format!("{name} {}", division_for(mmr))
    }
}

/// Tier floors apply only to Bronze/Silver/Gold once the account has played
/// `TIER_FLOOR_MIN_GAMES` games in the queue.
pub fn floor_for(tier: Tier, games: u32) -> Option<u32> {
    if games < TIER_FLOOR_MIN_GAMES {
        return None;
    }
    match tier.key {
        "bronze" | "silver" | "gold" => Some(tier.floor),
        _ => None,
    }
}

fn expected_score(a: u32, b: u32) -> f64 {
    1.0 / (1.0 + 10f64.powf((b as f64 - a as f64) / 400.0))
}

/// Zero-sum Elo update from A's perspective. `score`: 1.0 win, 0.5 draw, 0.0 loss.
pub fn elo_change(a: u32, b: u32, score: f64, k: f64) -> (u32, u32, i32) {
    let e = expected_score(a, b);
    let mut delta = (k * (score - e)).round() as i32;
    if score == 1.0 && delta < 1 {
        delta = 1;
    }
    if score == 0.0 && delta > -1 {
        delta = -1;
    }
    if score == 0.5 {
        // Draw should not blow out MMR; still zero-sum.
        delta = delta.clamp(-(k as i32), k as i32);
    }
    let na = (a as i32 + delta).clamp(0, 4000) as u32;
    let actual_delta = na as i32 - a as i32;
    let nb = (b as i32 - actual_delta).clamp(0, 4000) as u32;
    (na, nb, actual_delta)
}

pub fn apply_decay(mmr: u32, last_active_ms: i64, now_ms: i64) -> u32 {
    if tier_for(mmr) != MYTHIC {
        return mmr;
    }
    let inactive_days = (now_ms - last_active_ms).max(0) / 86_400_000;
    if inactive_days <= MYTHIC_GRACE_DAYS as i64 {
        return mmr;
    }
    let penalty = (inactive_days - MYTHIC_GRACE_DAYS as i64) as u32 * MYTHIC_DECAY_PER_DAY;
    mmr.saturating_sub(penalty).max(MYTHIC.floor)
}

pub fn soft_reset(mmr: u32) -> u32 {
    let x = 1000i64 + (mmr as i64 - 1000) / 2;
    x.clamp(800, 2400) as u32
}

/// Total packs for a season tier: 1 participation + tier packs (Bronze 1,
/// Silver 2, Gold 3, Platinum 4, Diamond 5, Mythic 7).
pub fn season_reward_packs(tier: Tier) -> u32 {
    let tier_packs = match tier.key {
        "bronze" => 1,
        "silver" => 2,
        "gold" => 3,
        "platinum" => 4,
        "diamond" => 5,
        _ => 7,
    };
    1 + tier_packs
}

pub fn season_cosmetic(season: u32, tier: Tier) -> String {
    format!("{} {} badge", tier.key, season)
}

/// Ranked pack points are human-only: classify a report mode.
pub fn mode_is_human(mode: &str) -> bool {
    mode == "ranked" || mode == "casual"
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeckChoice {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub premade_id: Option<String>,
    #[serde(default)]
    pub main: Option<Vec<crate::config::DeckEntry>>,
    #[serde(default)]
    pub sideboard: Option<Vec<crate::config::DeckEntry>>,
}

impl DeckChoice {
    pub fn normalized(&self) -> Result<Self, String> {
        let kind = if self.kind.is_empty() {
            "premade"
        } else {
            self.kind.as_str()
        };
        match kind {
            "premade" => {
                let pid = self
                    .premade_id
                    .clone()
                    .ok_or_else(|| "premade deck id required".to_string())?;
                Ok(Self {
                    kind: "premade".into(),
                    premade_id: Some(pid),
                    main: None,
                    sideboard: None,
                })
            }
            "custom" => {
                let main = self
                    .main
                    .clone()
                    .ok_or_else(|| "custom deck needs main".to_string())?;
                if main.is_empty() {
                    return Err("custom deck main is empty".into());
                }
                Ok(Self {
                    kind: "custom".into(),
                    premade_id: None,
                    main: Some(main),
                    sideboard: self.sideboard.clone(),
                })
            }
            _ => Err("deck kind must be premade or custom".into()),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }
}

/// Bucket ranked pairing by deck strength proxy. Premade decks are bucketed by
/// their curated difficulty/archetype; custom decks by unique card count band.
pub fn bucket_for(choice: &DeckChoice, premade: Option<&PremadeDeck>) -> u8 {
    if choice.kind == "premade" {
        return premade
            .map(|p| match p.difficulty.as_str() {
                "beginner" => 0,
                "intermediate" => 1,
                _ => 2,
            })
            .unwrap_or(0);
    }
    let unique = choice
        .main
        .as_ref()
        .map(|m| {
            let mut names: Vec<&str> = m.iter().map(|e| e.name.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            names.len()
        })
        .unwrap_or(0);
    ((unique / 8) as u8).min(9)
}

#[derive(Debug, Clone, Serialize)]
pub struct RankedTicketView {
    pub ticket: String,
    pub queue_id: String,
    pub season: u32,
    pub deck_bucket: u8,
    pub mmr: u32,
    pub rank: String,
    pub tier: &'static str,
    pub division: u8,
    pub placements_remaining: u32,
    pub placements_boost: bool,
}

fn season_for_ms(state: &AppState, now: i64) -> u32 {
    let w = economy::week_index(now);
    (w / state.catalog.season_weeks.max(1)) as u32
}

fn season_end_ms(state: &AppState, season: u32) -> i64 {
    let weeks = ((season as u64) + 1) * state.catalog.season_weeks.max(1);
    (weeks * 604_800 - 3 * 86_400) as i64 * 1000
}

fn ensure_profile(
    conn: &Connection,
    user_id: i64,
    queue_id: &str,
    season: u32,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO ranked_profiles (user_id, queue_id, season, mmr, peak_mmr, wins, losses, draws, updated_at)
         VALUES (?1, ?2, ?3, 1200, 1200, 0, 0, 0, ?4)",
        params![user_id, queue_id, season, now],
    )?;
    Ok(())
}

fn load_profile(
    conn: &Connection,
    user_id: i64,
    queue_id: &str,
    season: u32,
) -> rusqlite::Result<ProfileRow> {
    conn.query_row(
        "SELECT mmr, peak_mmr, wins, losses, draws, updated_at FROM ranked_profiles WHERE user_id = ?1 AND queue_id = ?2 AND season = ?3",
        params![user_id, queue_id, season],
        |r| {
            Ok(ProfileRow {
                mmr: r.get::<_, i64>(0)? as u32,
                peak_mmr: r.get::<_, i64>(1)? as u32,
                wins: r.get::<_, i64>(2)? as u32,
                losses: r.get::<_, i64>(3)? as u32,
                draws: r.get::<_, i64>(4)? as u32,
                updated_at: r.get::<_, i64>(5)?,
            })
        },
    )
}

struct ProfileRow {
    mmr: u32,
    peak_mmr: u32,
    wins: u32,
    losses: u32,
    draws: u32,
    updated_at: i64,
}

fn profile_games(p: &ProfileRow) -> u32 {
    p.wins + p.losses + p.draws
}

// ---------- handlers ----------

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

#[derive(Deserialize)]
pub struct TicketBody {
    pub queue_id: String,
    #[serde(default)]
    pub deck: Option<DeckChoice>,
}

pub async fn issue_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<TicketBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    if !RANKED_QUEUES.contains(&body.queue_id.as_str()) {
        return err(
            StatusCode::BAD_REQUEST,
            "ranked queues are standard, pioneer and modern only",
        );
    }
    let now = state.clock.now_ms();
    let season = season_for_ms(&state, now);
    // R8: deck is optional — fall back to the first premade deck for the queue.
    let choice = match body.deck {
        Some(c) => match c.normalized() {
            Ok(c) => c,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
        None => {
            let Some(p) = state.premades.for_format(&body.queue_id).into_iter().next() else {
                return err(StatusCode::BAD_REQUEST, "no premade deck for queue");
            };
            DeckChoice {
                kind: "premade".into(),
                premade_id: Some(p.id.clone()),
                main: None,
                sideboard: None,
            }
        }
    };
    let premade = if choice.kind == "premade" {
        match state
            .premades
            .by_id(choice.premade_id.as_deref().unwrap_or(""))
        {
            Some(p) => {
                if !p.format_ids.iter().any(|f| f == &body.queue_id) {
                    return err(StatusCode::BAD_REQUEST, "premade deck does not match queue");
                }
                Some(p)
            }
            None => return err(StatusCode::BAD_REQUEST, "unknown premade deck"),
        }
    } else {
        None
    };
    let bucket = bucket_for(&choice, premade);
    let mut raw = [0u8; 16];
    rand::rng().fill_bytes(&mut raw);
    let ticket: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let conn = db(&state);
    if let Err(e) = ensure_profile(&conn, user.id, &body.queue_id, season, now) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    if let Err(e) = conn.execute(
        "INSERT INTO ranked_tickets (ticket, user_id, queue_id, season, deck_bucket, issued_at_ms, used) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
        params![ticket, user.id, body.queue_id, season, bucket as i64, now],
    ) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let p = load_profile(&conn, user.id, &body.queue_id, season).unwrap();
    let games = profile_games(&p);
    let show_mmr = apply_decay(p.mmr, p.updated_at, now);
    let tier = tier_for(show_mmr);
    let placements = PLACEMENT_GAMES.saturating_sub(games);
    Json(RankedTicketView {
        ticket,
        queue_id: body.queue_id,
        season,
        deck_bucket: bucket,
        mmr: show_mmr,
        rank: rank_label(show_mmr),
        tier: tier.key,
        division: division_for(show_mmr),
        placements_remaining: placements,
        placements_boost: placements > 0,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct ReportBody {
    pub ticket: String,
    pub opponent_ticket: String,
    pub result: String,
}

fn report_view(status: &str, profile: Option<&ProfileRow>, delta: i32) -> serde_json::Value {
    match profile {
        Some(p) => json!({
            "status": status,
            "mmr": p.mmr,
            "peak_mmr": p.peak_mmr,
            "rank": rank_label(p.mmr),
            "tier": tier_for(p.mmr).key,
            "division": division_for(p.mmr),
            "delta": delta,
            "wins": p.wins,
            "losses": p.losses,
            "draws": p.draws,
            "placements_remaining": PLACEMENT_GAMES.saturating_sub(profile_games(p)),
        }),
        None => json!({"status": status}),
    }
}

pub async fn report_ranked(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ReportBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    if !matches!(body.result.as_str(), "win" | "loss" | "draw") {
        return err(StatusCode::BAD_REQUEST, "result must be win, loss or draw");
    }
    if body.ticket == body.opponent_ticket {
        return err(StatusCode::BAD_REQUEST, "ticket cannot be its own opponent");
    }
    let now = state.clock.now_ms();
    let conn = db(&state);
    let mine: Option<(i64, String, u32, i64)> = conn
        .query_row(
            "SELECT user_id, queue_id, season, used FROM ranked_tickets WHERE ticket = ?1",
            params![body.ticket],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u32,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()
        .unwrap();
    let Some((owner, queue_id, season, used)) = mine else {
        return err(StatusCode::NOT_FOUND, "unknown ticket");
    };
    if owner != user.id {
        return err(StatusCode::FORBIDDEN, "ticket belongs to another account");
    }
    if used != 0 {
        return err(StatusCode::CONFLICT, "ticket already used");
    }
    let opp: Option<(i64, String, u32, i64)> = conn
        .query_row(
            "SELECT user_id, queue_id, season, used FROM ranked_tickets WHERE ticket = ?1",
            params![body.opponent_ticket],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u32,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()
        .unwrap();
    let Some((opp_user, opp_queue, opp_season, opp_used)) = opp else {
        return err(StatusCode::BAD_REQUEST, "unknown opponent ticket");
    };
    if opp_user == user.id {
        return err(
            StatusCode::BAD_REQUEST,
            "cannot report a match against yourself",
        );
    }
    if queue_id != opp_queue || season != opp_season || opp_used != 0 {
        return err(
            StatusCode::BAD_REQUEST,
            "tickets are not from the same open match",
        );
    }
    // Same-match guarantee: tickets were issued in the same season/queue; an
    // opponent ticket already paired to a different ticket blocks new pairings.
    // (Frontend supplies both tickets from the paired match.)
    let existing: Option<String> = conn
        .query_row(
            "SELECT result FROM ranked_reports WHERE ticket = ?1 AND opponent_ticket = ?2",
            params![&body.ticket, &body.opponent_ticket],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    if let Some(result) = existing {
        if result == body.result {
            let p = load_profile(&conn, user.id, &queue_id, season).ok();
            return Json(report_view("duplicate", p.as_ref(), 0)).into_response();
        }
        return err(StatusCode::CONFLICT, "opponent reports a different result");
    }
    conn.execute(
        "INSERT INTO ranked_reports (ticket, opponent_ticket, user_id, result, reported_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![&body.ticket, &body.opponent_ticket, user.id, body.result, now],
    )
    .unwrap();
    let mutual: Option<String> = conn
        .query_row(
            "SELECT result FROM ranked_reports WHERE ticket = ?1 AND opponent_ticket = ?2",
            params![&body.opponent_ticket, &body.ticket],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    let Some(opp_result) = mutual else {
        let p = load_profile(&conn, user.id, &queue_id, season).ok();
        return Json(report_view("pending", p.as_ref(), 0)).into_response();
    };
    let complementary = (body.result == "win" && opp_result == "loss")
        || (body.result == "loss" && opp_result == "win")
        || (body.result == "draw" && opp_result == "draw");
    if !complementary {
        return err(StatusCode::CONFLICT, "reports disagree");
    }
    // Resolve both profiles atomically.
    let tx_result: Result<(ProfileRow, i32), String> = (|| {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;
        let a = load_profile(&conn, user.id, &queue_id, season).map_err(|e| e.to_string())?;
        let b = load_profile(&conn, opp_user, &queue_id, season).map_err(|e| e.to_string())?;
        let a_mmr = apply_decay(a.mmr, a.updated_at, now);
        let b_mmr = apply_decay(b.mmr, b.updated_at, now);
        let k = if profile_games(&a) < PLACEMENT_GAMES {
            K_PLACEMENT
        } else {
            K_BASE
        };
        let score = match body.result.as_str() {
            "win" => 1.0,
            "loss" => 0.0,
            _ => 0.5,
        };
        let (mut new_a, mut new_b, delta) = elo_change(a_mmr, b_mmr, score, k);
        let a_tier = tier_for(a_mmr);
        let b_tier = tier_for(b_mmr);
        let resolved_games_a = profile_games(&a) + 1;
        let resolved_games_b = profile_games(&b) + 1;
        if let Some(floor) = floor_for(a_tier, resolved_games_a) {
            new_a = new_a.max(floor);
        }
        if let Some(floor) = floor_for(b_tier, resolved_games_b) {
            new_b = new_b.max(floor);
        }
        let (w, l, d) = match body.result.as_str() {
            "win" => (1, 0, 0),
            "loss" => (0, 1, 0),
            _ => (0, 0, 1),
        };
        let (ow, ol, od) = match body.result.as_str() {
            "win" => (0, 1, 0),
            "loss" => (1, 0, 0),
            _ => (0, 0, 1),
        };
        conn.execute(
            "UPDATE ranked_profiles SET mmr = ?1, peak_mmr = MAX(peak_mmr, ?1), wins = wins + ?2, losses = losses + ?3, draws = draws + ?4, updated_at = ?5
             WHERE user_id = ?6 AND queue_id = ?7 AND season = ?8",
            params![new_a as i64, w, l, d, now, user.id, &queue_id, season],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE ranked_profiles SET mmr = ?1, peak_mmr = MAX(peak_mmr, ?1), wins = wins + ?2, losses = losses + ?3, draws = draws + ?4, updated_at = ?5
             WHERE user_id = ?6 AND queue_id = ?7 AND season = ?8",
            params![new_b as i64, ow, ol, od, now, opp_user, &queue_id, season],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE ranked_tickets SET used = 1 WHERE ticket IN (?1, ?2)",
            params![&body.ticket, &body.opponent_ticket],
        )
        .map_err(|e| e.to_string())?;
        let mut pair: Vec<&str> = vec![&body.ticket, &body.opponent_ticket];
        pair.sort_unstable();
        let pair_key = pair.join(":");
        conn.execute(
            "INSERT OR IGNORE INTO ranked_matches (season, queue_id, pair_key, winner_user_id, loser_user_id, draw, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                season as i64,
                &queue_id,
                &pair_key,
                if body.result == "win" { Some(user.id) } else if body.result == "loss" { Some(opp_user) } else { None },
                if body.result == "win" { Some(opp_user) } else if body.result == "loss" { Some(user.id) } else { None },
                if body.result == "draw" { 1 } else { 0 },
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        // Economy credit for both human players (ranked counts as human mode).
        let _ = economy::apply_match_report(
            &conn,
            &state.pool,
            user.id,
            &format!("ranked-{pair_key}-{}", user.id),
            &queue_id,
            "ranked",
            if body.result == "win" {
                "win"
            } else if body.result == "loss" {
                "loss"
            } else {
                "draw"
            },
            &economy::MatchCounts::default(),
            now,
        );
        let _ = economy::apply_match_report(
            &conn,
            &state.pool,
            opp_user,
            &format!("ranked-{pair_key}-{}", opp_user),
            &queue_id,
            "ranked",
            if body.result == "win" {
                "loss"
            } else if body.result == "loss" {
                "win"
            } else {
                "draw"
            },
            &economy::MatchCounts::default(),
            now,
        );
        let _ = insert_ledger(
            &conn,
            user.id,
            "ranked_result",
            &json!({"queue_id": queue_id, "season": season, "result": body.result, "delta": delta})
                .to_string(),
            now,
        );
        conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
        let updated = load_profile(&conn, user.id, &queue_id, season).map_err(|e| e.to_string())?;
        Ok((updated, delta))
    })();
    match tx_result {
        Ok((updated, delta)) => Json(report_view("matched", Some(&updated), delta)).into_response(),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            err(StatusCode::INTERNAL_SERVER_ERROR, &e)
        }
    }
}

pub async fn my_rank(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let now = state.clock.now_ms();
    let season = season_for_ms(&state, now);
    let conn = db(&state);
    let mut out = Vec::new();
    for queue_id in RANKED_QUEUES {
        let _ = ensure_profile(&conn, user.id, queue_id, season, now);
        let Ok(p) = load_profile(&conn, user.id, queue_id, season) else {
            continue;
        };
        let mmr = apply_decay(p.mmr, p.updated_at, now);
        let tier = tier_for(mmr);
        let games = profile_games(&p);
        out.push(json!({
            "queue_id": queue_id,
            "season": season,
            "mmr": mmr,
            "peak_mmr": p.peak_mmr.max(mmr),
            "rank": rank_label(mmr),
            "tier": tier.key,
            "division": division_for(mmr),
            "wins": p.wins,
            "losses": p.losses,
            "draws": p.draws,
            "games": games,
            "placements_remaining": PLACEMENT_GAMES.saturating_sub(games),
            "free_pass_points": p.wins + 2 * p.draws + p.losses,
            "season_reward_packs": season_reward_packs(tier),
            "season_reward_cosmetic": season_cosmetic(season, tier),
        }));
    }
    Json(json!({"season": season, "queues": out, "claim_window_days": 7, "soft_reset_formula": "1000 + (mmr - 1000)/2, clamped 800..2400"})).into_response()
}

#[derive(Deserialize)]
pub struct ClaimBody {
    pub season: u32,
    pub queue_id: String,
}

pub async fn claim_reward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ClaimBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    if !RANKED_QUEUES.contains(&body.queue_id.as_str()) {
        return err(StatusCode::BAD_REQUEST, "unknown ranked queue");
    }
    let now = state.clock.now_ms();
    let current_season = season_for_ms(&state, now);
    if body.season >= current_season {
        return err(StatusCode::CONFLICT, "season has not ended yet");
    }
    let end = season_end_ms(&state, body.season);
    let until = end + CLAIM_WINDOW_MS;
    if now > until {
        return err(StatusCode::GONE, "claim window closed");
    }
    let conn = db(&state);
    let profile: Option<ProfileRow> = conn
        .query_row(
            "SELECT mmr, peak_mmr, wins, losses, draws, updated_at FROM ranked_profiles WHERE user_id = ?1 AND queue_id = ?2 AND season = ?3",
            params![user.id, &body.queue_id, body.season as i64],
            |r| Ok(ProfileRow { mmr: r.get::<_, i64>(0)? as u32, peak_mmr: r.get::<_, i64>(1)? as u32, wins: r.get::<_, i64>(2)? as u32, losses: r.get::<_, i64>(3)? as u32, draws: r.get::<_, i64>(4)? as u32, updated_at: r.get::<_, i64>(5)? }))
        .optional()
        .unwrap();
    let Some(p) = profile else {
        return err(StatusCode::NOT_FOUND, "no ranked profile for that season");
    };
    if profile_games(&p) == 0 {
        return err(StatusCode::BAD_REQUEST, "no games played that season");
    }
    let tier = tier_for(p.peak_mmr.max(p.mmr));
    let packs = season_reward_packs(tier);
    let cosmetic = season_cosmetic(body.season, tier);
    let existing: Option<(Option<i64>,)> = conn
        .query_row(
            "SELECT claimed_at_ms FROM season_rewards WHERE user_id = ?1 AND season = ?2 AND queue_id = ?3",
            params![user.id, body.season as i64, &body.queue_id],
            |r| Ok((r.get(0)?,)),
        )
        .optional()
        .unwrap();
    match existing {
        Some((Some(_),)) => return err(StatusCode::CONFLICT, "reward already claimed"),
        Some((None,)) => {}
        None => {
            conn.execute(
                "INSERT INTO season_rewards (user_id, season, queue_id, tier, packs, cosmetic, claimable_until_ms, claimed_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                params![user.id, body.season as i64, &body.queue_id, tier.key, packs as i64, &cosmetic, until],
            )
            .unwrap();
        }
    }
    let sets = state.pool.set_codes();
    let set_code = sets
        .get((body.season as usize) % sets.len().max(1))
        .cloned()
        .unwrap_or_else(|| "FRA".into());
    conn.execute(
        "INSERT INTO packs (user_id, set_code, count) VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id, set_code) DO UPDATE SET count = count + excluded.count",
        params![user.id, &set_code, packs as i64],
    )
    .unwrap();
    conn.execute(
        "UPDATE season_rewards SET claimed_at_ms = ?1 WHERE user_id = ?2 AND season = ?3 AND queue_id = ?4",
        params![now, user.id, body.season as i64, &body.queue_id],
    )
    .unwrap();
    let _ = insert_ledger(&conn, user.id, "season_reward_claim", &json!({"season": body.season, "queue_id": body.queue_id, "tier": tier.key, "packs": packs, "cosmetic": cosmetic, "set_code": set_code}).to_string(), now);
    Json(json!({"claimed": true, "season": body.season, "queue_id": body.queue_id, "tier": tier.key, "packs": packs, "set_code": set_code, "cosmetic": cosmetic})).into_response()
}

#[derive(Deserialize)]
pub struct LeaderboardQuery {
    pub queue_id: Option<String>,
    pub season: Option<u32>,
}

pub async fn leaderboard(
    State(state): State<AppState>,
    Query(q): Query<LeaderboardQuery>,
) -> Response {
    let queue_id = q.queue_id.unwrap_or_else(|| "standard".into());
    if !RANKED_QUEUES.contains(&queue_id.as_str()) {
        return err(StatusCode::BAD_REQUEST, "unknown ranked queue");
    }
    let now = state.clock.now_ms();
    let season = q.season.unwrap_or_else(|| season_for_ms(&state, now));
    let conn = db(&state);
    let mut stmt = conn
        .prepare(
            "SELECT u.handle, u.display_name, p.mmr, p.peak_mmr, p.wins, p.losses, p.draws, p.updated_at
             FROM ranked_profiles p JOIN users u ON u.id = p.user_id
             WHERE p.queue_id = ?1 AND p.season = ?2
             ORDER BY p.mmr DESC, p.wins DESC, u.handle ASC LIMIT 50",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![&queue_id, season as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u32,
                r.get::<_, i64>(3)? as u32,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })
        .unwrap();
    let mut players = Vec::new();
    for row in rows.flatten() {
        let mmr = apply_decay(row.2, row.7, now);
        players.push(json!({"handle": row.0, "display_name": row.1, "mmr": mmr, "peak_mmr": row.3.max(mmr), "rank": rank_label(mmr), "wins": row.4, "losses": row.5, "draws": row.6}));
    }
    Json(json!({"queue_id": queue_id, "season": season, "players": players})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_divisions_and_labels() {
        assert_eq!(tier_for(799).key, "bronze");
        assert_eq!(rank_label(800), "Bronze 4");
        assert_eq!(rank_label(999), "Bronze 1");
        assert_eq!(rank_label(1049), "Silver 4");
        assert_eq!(rank_label(1050), "Silver 3");
        assert_eq!(rank_label(1200), "Gold 4");
        assert_eq!(rank_label(1600), "Diamond 4");
        assert_eq!(rank_label(1800), "Mythic");
        assert_eq!(division_for(1850), 1);
        assert_eq!(floor_for(BRONZE, 19), None);
        assert_eq!(floor_for(BRONZE, 20), Some(800));
        assert_eq!(floor_for(GOLD, 20), Some(1200));
        assert_eq!(floor_for(PLATINUM, 20), None);
    }

    #[test]
    fn elo_is_zero_sum_and_win_always_gains_at_least_one() {
        for (a, b) in [(1200, 1200), (900, 1600), (1700, 900), (1200, 1199)] {
            for score in [1.0, 0.0, 0.5] {
                let (na, nb, delta) = elo_change(a, b, score, 32.0);
                assert_eq!(
                    nb as i64,
                    b as i64 - delta as i64,
                    "zero-sum broken for {a} vs {b} score {score}"
                );
                if score == 1.0 {
                    assert!(delta >= 1);
                }
                if score == 0.0 {
                    assert!(delta <= -1);
                }
                assert!(na <= 4000 && nb <= 4000);
            }
        }
    }

    #[test]
    fn mythic_decay_only_applies_beyond_grace_and_clamps_to_floor() {
        let day = 86_400_000i64;
        let t0 = 1_798_200_000_000;
        assert_eq!(apply_decay(1850, t0, t0 + 6 * day), 1850);
        assert_eq!(apply_decay(1850, t0, t0 + 7 * day), 1825);
        assert_eq!(apply_decay(1850, t0, t0 + 30 * day), 1800);
        assert_eq!(apply_decay(1500, t0, t0 + 30 * day), 1500);
    }

    #[test]
    fn soft_reset_matches_formula() {
        assert_eq!(soft_reset(1200), 1100);
        assert_eq!(soft_reset(1000), 1000);
        assert_eq!(soft_reset(800), 900);
        assert_eq!(soft_reset(2400), 1700);
        assert_eq!(soft_reset(3000), 2000);
    }

    #[test]
    fn season_rewards_follow_tier_table() {
        assert_eq!(season_reward_packs(BRONZE), 2);
        assert_eq!(season_reward_packs(SILVER), 3);
        assert_eq!(season_reward_packs(GOLD), 4);
        assert_eq!(season_reward_packs(PLATINUM), 5);
        assert_eq!(season_reward_packs(DIAMOND), 6);
        assert_eq!(season_reward_packs(MYTHIC), 8);
        assert_eq!(season_cosmetic(3, GOLD), "gold 3 badge");
    }

    #[test]
    fn bucket_for_premade_and_custom() {
        let prem = DeckChoice {
            kind: "premade".into(),
            premade_id: Some("x".into()),
            main: None,
            sideboard: None,
        };
        let deck = PremadeDeck {
            id: "x".into(),
            name: "x".into(),
            format_ids: vec!["standard".into()],
            difficulty: "beginner".into(),
            archetype: "aggro".into(),
            plan: String::new(),
            main: vec![],
            sideboard: vec![],
        };
        assert_eq!(bucket_for(&prem, Some(&deck)), 0);
        let main: Vec<crate::config::DeckEntry> = (0..24)
            .map(|i| crate::config::DeckEntry {
                name: format!("card{i}"),
                count: 4,
            })
            .collect();
        let custom = DeckChoice {
            kind: "custom".into(),
            premade_id: None,
            main: Some(main),
            sideboard: None,
        };
        assert_eq!(bucket_for(&custom, None), 3);
    }
}
