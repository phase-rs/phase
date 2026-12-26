//! Post-match enjoyment feedback: "Would you play this format again?"
//!
//! Deliberately lightweight and non-blocking. Votes store the player's result
//! so winner and loser averages can be combined equally instead of letting
//! winner bias dominate, then Bayes-smooth toward a neutral prior so a couple
//! of votes cannot top or bury a format.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;

use crate::{actor_identity, db, err, AppState};

const PRIOR_WEIGHT: f64 = 10.0;
const SITE_AVERAGE: f64 = 0.5;

pub fn answer_points(answer: &str) -> Option<f64> {
    match answer {
        "yes" => Some(1.0),
        "maybe" => Some(0.5),
        "no" => Some(0.0),
        _ => None,
    }
}

fn valid_result(result: &str) -> bool {
    matches!(result, "win" | "loss" | "draw")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tally {
    pub votes: u64,
    pub winner_votes: u64,
    pub loser_votes: u64,
    pub draw_votes: u64,
    pub winner_avg: Option<f64>,
    pub loser_avg: Option<f64>,
    pub combined: f64,
    pub smoothed: f64,
    pub rotation_multiplier: f64,
}

/// Combine winner and loser enjoyment equally (when both exist), then apply
/// the `(points + 10 * site_average) / (responses + 10)` smoothing.
pub fn tally(rows: &[(String, String)], site_average: f64) -> Tally {
    let mut win_sum = 0.0;
    let mut win_n = 0u64;
    let mut loss_sum = 0.0;
    let mut loss_n = 0u64;
    let mut draw_sum = 0.0;
    let mut draw_n = 0u64;
    for (result, answer) in rows {
        let Some(points) = answer_points(answer) else {
            continue;
        };
        match result.as_str() {
            "win" => {
                win_sum += points;
                win_n += 1;
            }
            "loss" => {
                loss_sum += points;
                loss_n += 1;
            }
            "draw" => {
                draw_sum += points;
                draw_n += 1;
            }
            _ => {}
        }
    }
    let winner_avg = (win_n > 0).then(|| win_sum / win_n as f64);
    let loser_avg = (loss_n > 0).then(|| loss_sum / loss_n as f64);
    let draw_avg = (draw_n > 0).then(|| draw_sum / draw_n as f64);
    let combined = match (winner_avg, loser_avg) {
        (Some(w), Some(l)) => (w + l) / 2.0,
        (Some(w), None) => w,
        (None, Some(l)) => l,
        (None, None) => draw_avg.unwrap_or(site_average),
    };
    let responses = win_n + loss_n + draw_n;
    let smoothed = (combined * responses as f64 + PRIOR_WEIGHT * site_average)
        / (responses as f64 + PRIOR_WEIGHT);
    let rotation_multiplier = if smoothed <= site_average {
        0.75 + 0.5 * smoothed
    } else {
        0.5 + smoothed
    };
    Tally {
        votes: responses,
        winner_votes: win_n,
        loser_votes: loss_n,
        draw_votes: draw_n,
        winner_avg,
        loser_avg,
        combined,
        smoothed,
        rotation_multiplier,
    }
}

pub fn tally_json(format_id: &str, t: &Tally) -> serde_json::Value {
    json!({
        "format_id": format_id,
        "votes": t.votes,
        "winner_votes": t.winner_votes,
        "loser_votes": t.loser_votes,
        "draw_votes": t.draw_votes,
        "winner_avg": t.winner_avg,
        "loser_avg": t.loser_avg,
        "combined": t.combined,
        "smoothed": t.smoothed,
        "score_100": (t.smoothed * 100.0).round(),
        "rotation_multiplier": t.rotation_multiplier,
        "prior_weight": PRIOR_WEIGHT,
    })
}

#[derive(Deserialize)]
pub struct EnjoymentBody {
    pub format_id: String,
    pub match_id: String,
    pub result: String,
    pub answer: String,
}

pub async fn enjoyment_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<EnjoymentBody>,
) -> Response {
    if let Err(e) = crate::require_origin(&state, &headers) {
        return e.into_response();
    }
    if state.catalog.format(&body.format_id).is_none() {
        return err(StatusCode::BAD_REQUEST, "unknown format");
    }
    if !valid_result(&body.result) {
        return err(StatusCode::BAD_REQUEST, "result must be win, loss or draw");
    }
    if answer_points(&body.answer).is_none() {
        return err(StatusCode::BAD_REQUEST, "answer must be yes, maybe or no");
    }
    let match_id: String = body.match_id.trim().chars().take(128).collect();
    if match_id.is_empty() {
        return err(StatusCode::BAD_REQUEST, "match_id is required");
    }
    let (voter, cookie) = actor_identity(&state, &headers);
    let now = state.clock.now_ms();
    let conn = db(&state);
    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO enjoyment_votes
             (voter, format_id, match_id, result, answer, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                &voter,
                &body.format_id,
                &match_id,
                &body.result,
                &body.answer,
                now
            ],
        )
        .map(|n| n > 0)
        .unwrap_or(false);
    let mut resp = Json(json!({
        "ok": true,
        "recorded": inserted,
        "already_recorded": !inserted,
        "format_id": body.format_id,
    }))
    .into_response();
    if let Some(c) = cookie {
        resp.headers_mut().insert(axum::http::header::SET_COOKIE, c);
    }
    resp
}

#[derive(Deserialize)]
pub struct EnjoymentQuery {
    pub format_id: String,
}

pub async fn enjoyment_get(
    State(state): State<AppState>,
    Query(q): Query<EnjoymentQuery>,
) -> Response {
    if state.catalog.format(&q.format_id).is_none() {
        return err(StatusCode::BAD_REQUEST, "unknown format");
    }
    let conn = db(&state);
    let mut rows_out: Vec<(String, String)> = Vec::new();
    if let Ok(mut stmt) = conn
        .prepare("SELECT result, answer FROM enjoyment_votes WHERE format_id = ?1 ORDER BY id ASC")
    {
        if let Ok(rows) = stmt.query_map(params![&q.format_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            rows_out = rows.filter_map(Result::ok).collect();
        }
    }
    let t = tally(&rows_out, SITE_AVERAGE);
    Json(tally_json(&q.format_id, &t)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winner_and_loser_average_are_weighted_equally() {
        // Winner: two yes (1.0 avg), loser: one no (0.0 avg).
        // Raw average would be 2/3 = 0.667; equal-role combine gives 0.5.
        let rows = vec![
            ("win".into(), "yes".into()),
            ("win".into(), "yes".into()),
            ("loss".into(), "no".into()),
        ];
        let t = tally(&rows, 0.5);
        assert_eq!(t.winner_votes, 2);
        assert_eq!(t.loser_votes, 1);
        assert!((t.combined - 0.5).abs() < 1e-9);
        // (0.5*3 + 0.5*10) / 13 = 0.5
        assert!((t.smoothed - 0.5).abs() < 1e-9);
        assert!((t.rotation_multiplier - 1.0).abs() < 1e-9);
    }

    #[test]
    fn smoothing_pulls_small_samples_to_prior() {
        let t = tally(&[("win".into(), "yes".into())], 0.5);
        assert_eq!(t.votes, 1);
        // (1.0*1 + 0.5*10) / 11 = 0.54545
        assert!((t.smoothed - 6.0 / 11.0).abs() < 1e-9);
        assert!(t.smoothed < 0.6);
    }

    #[test]
    fn multiplier_stays_inside_limits() {
        let no_rows: Vec<(String, String)> = (0..500)
            .map(|_| ("win".to_string(), "no".to_string()))
            .collect();
        let low = tally(&no_rows, 0.5);
        assert!(low.rotation_multiplier >= 0.75 && low.rotation_multiplier < 0.8);
        let yes_rows: Vec<(String, String)> = (0..500)
            .map(|_| ("win".to_string(), "yes".to_string()))
            .collect();
        let high = tally(&yes_rows, 0.5);
        assert!(high.rotation_multiplier > 1.45 && high.rotation_multiplier <= 1.5);
    }

    #[test]
    fn maybe_counts_half() {
        let t = tally(&[("loss".into(), "maybe".into())], 0.5);
        assert!((t.loser_avg.unwrap() - 0.5).abs() < 1e-9);
        assert!((t.smoothed - 0.5).abs() < 1e-9);
    }
}
