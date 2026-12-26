pub mod auth;
pub mod config;
pub mod db;
pub mod economy;
pub mod enjoyment;
pub mod ranked;
pub mod share;
pub mod universes_beyond;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use format_catalog::{schedule_week, FormatCatalog, WeekSchedule};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{
    clear_session_cookie, hash_password, new_session, normalize_display_name, normalize_handle,
    require_origin, require_session, session_cookie, session_user, sha256_hex, verify_password,
    AuthError, SessionUser, GUEST_COOKIE, SESSION_COOKIE,
};
use crate::config::{Clock, Config, EconomyPool, PremadeDecks};
use crate::db::db;

#[derive(Clone)]
pub struct AppState {
    pub db: db::Db,
    pub cfg: Arc<Config>,
    pub catalog: Arc<FormatCatalog>,
    pub pool: Arc<EconomyPool>,
    pub premades: Arc<PremadeDecks>,
    pub clock: Arc<Clock>,
    pub ub: Arc<universes_beyond::UniversesBeyondIndex>,
}

impl AppState {
    pub fn new(conn: Connection, cfg: Config) -> Self {
        let ub = Arc::new(universes_beyond::UniversesBeyondIndex::load(Some(
            &cfg.card_data_path,
        )));
        Self {
            db: Arc::new(std::sync::Mutex::new(conn)),
            cfg: Arc::new(cfg),
            catalog: Arc::new(FormatCatalog::load().expect("bundled format catalog must parse")),
            pool: Arc::new(EconomyPool::load().expect("bundled economy pool must parse")),
            premades: Arc::new(PremadeDecks::load().expect("bundled premade decks must parse")),
            clock: Arc::new(Clock::default()),
            ub,
        }
    }

    pub fn test_state() -> Self {
        let mut s = Self::new(db::open_memory().expect("memory db"), Config::default());
        s.cfg = Arc::new(Config::default());
        s
    }

    pub fn with_clock(mut self, ms: u64) -> Self {
        self.clock = Clock::fixed(ms);
        self
    }

    pub fn curated_count(&self, format_id: &str) -> usize {
        self.premades.curated_count(format_id)
    }

    /// A format is ready for Play Now / Spotlight only when it has at least
    /// `MIN_CURATED_DECKS` real curated decks and is a queueable two-seat format.
    pub fn format_ready(&self, fmt: &format_catalog::CatalogFormat) -> bool {
        fmt.queueable && fmt.seats == 2 && self.curated_count(&fmt.id) >= config::MIN_CURATED_DECKS
    }

    /// Rotation catalog restricted to ready formats, so Spotlight never
    /// promotes a format whose loaner decks would be a bare basic land pile.
    pub fn rotation_catalog(&self) -> FormatCatalog {
        let mut c = (*self.catalog).clone();
        c.formats.retain(|f| self.format_ready(f));
        c
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/catalog", get(catalog_api))
        .route("/api/rotation", get(rotation_api))
        .route("/api/interest", get(interest_get).post(interest_post))
        .route("/api/premade-decks", get(premade_api))
        .route("/api/economy/summary", get(economy::economy_summary))
        .route("/api/me/economy", get(economy::economy_me))
        .route("/api/me/collection", get(economy::collection_me))
        .route("/api/me/quests", get(economy::quests_me))
        .route("/api/me/packs/{set_code}/open", post(economy::open_pack))
        .route("/api/me/craft", post(economy::craft))
        .route("/api/matches", post(economy::report_match))
        .route("/api/queue/join", post(queue_join))
        .route("/api/queue/poll", get(queue_poll))
        .route("/api/queue/leave", post(queue_leave))
        .route("/api/quick-match", get(quick_match))
        .route("/api/cards", get(cards_api))
        .route("/api/universes-beyond", get(universes_beyond_api))
        .route(
            "/api/enjoyment",
            get(enjoyment::enjoyment_get).post(enjoyment::enjoyment_post),
        )
        .route("/api/heirloom", get(heirloom_rules))
        .route("/api/auth/signup", post(signup))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
        .route("/api/ranked/tickets", post(ranked::issue_ticket))
        .route("/api/ranked/report", post(ranked::report_ranked))
        .route("/api/rank/me", get(ranked::my_rank))
        .route("/api/rank/claim", post(ranked::claim_reward))
        .route("/api/rank/leaderboard", get(ranked::leaderboard))
        .route("/api/friends", get(friends_list))
        .route("/api/friends/request", post(friends_request))
        .route("/api/friends/accept", post(friends_accept))
        .route("/api/challenges", post(challenge_create))
        .route("/api/challenges/{token}", get(challenge_get))
        .route("/api/challenges/{token}/accept", post(challenge_accept))
        .route("/api/share/result", post(share::create_share))
        .route("/r/{token}", get(share::share_page))
        .route("/r/{token}/card.png", get(share::share_png))
        .route("/tutorial", get(tutorial_page))
        .route("/", get(landing_page))
        .layer(DefaultBodyLimit::max(128 * 1024))
        .with_state(state)
}

pub async fn serve(listener: tokio::net::TcpListener, state: AppState) -> std::io::Result<()> {
    auth::sweep_sessions(&state);
    axum::serve(listener, router(state)).await
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

// ---------- health / landing / tutorial ----------

async fn health(State(state): State<AppState>) -> Response {
    Json(json!({
        "ok": true,
        "service": "phase-site",
        "formats": state.catalog.formats.len(),
        "gatherling_formats": state.catalog.gatherling_count,
    }))
    .into_response()
}

async fn landing_page(State(state): State<AppState>) -> Response {
    let origin = state.cfg.origin.trim_end_matches('/');
    Html(format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Phase Site — play Magic, no deck required</title>\
<body style=\"margin:0;background:#101418;color:#f4f4f5;font:16px/1.6 system-ui,sans-serif\"><main style=\"max-width:46rem;margin:3rem auto;padding:0 1.2rem\">\
<h1 style=\"font-size:2.4rem;line-height:1.1\">Play a queue. No deck building required.</h1>\
<p>Phase Site is a community-run <strong>Magic: The Gathering</strong> play platform: rotating Spotlight queues, {formats} formats including {gatherling} Gatherling community formats, free loaner decks, collections, and ranked ladders.</p>\
<p><a style=\"color:#ff9a4d\" href=\"/tutorial\">New player tutorial</a> · <a style=\"color:#ff9a4d\" href=\"{origin}/\">Open the app</a> · <a style=\"color:#ff9a4d\" href=\"/api/catalog\">Format catalog API</a></p>\
<p style=\"color:#a1a1aa;font-size:.9rem\">Unofficial fan-made project. Not affiliated with or endorsed by Wizards of the Coast. Magic: The Gathering is a trademark of Wizards of the Coast.</p>\
</main></body>",
        formats = state.catalog.formats.len(),
        gatherling = state.catalog.gatherling_count,
        origin = auth::html_escape(origin),
    ))
    .into_response()
}

async fn tutorial_page(State(state): State<AppState>) -> Response {
    let path = state.cfg.onboarding_doc.clone();
    let md = match tokio::fs::read_to_string(&path).await {
        Ok(md) => md,
        Err(_) => return err(StatusCode::NOT_FOUND, "tutorial document not found"),
    };
    let mut opts = pulldown_cmark::Options::empty();
    opts.insert(pulldown_cmark::Options::ENABLE_TABLES);
    opts.insert(pulldown_cmark::Options::ENABLE_STRIKETHROUGH);
    let parser = pulldown_cmark::Parser::new_ext(&md, opts).filter_map(|ev| match ev {
        pulldown_cmark::Event::Html(_) | pulldown_cmark::Event::InlineHtml(_) => None,
        other => Some(other),
    });
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, parser);
    let page = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>New Player Tutorial — Phase Site</title>\
<style>body{{margin:0;background:#101418;color:#f4f4f5;font:16px/1.65 system-ui,sans-serif}}main{{max-width:48rem;margin:2.5rem auto;padding:0 1.2rem}}a{{color:#ff9a4d}}h1,h2,h3{{line-height:1.2}}code{{background:#1c222b;padding:.12em .35em;border-radius:4px}}pre{{background:#1c222b;padding:1rem;border-radius:8px;overflow:auto}}li{{margin:.3rem 0}}hr{{border:0;border-top:1px solid #2b323c}}.back{{display:inline-block;margin-bottom:1rem;color:#ff9a4d}}</style>\
</head><body><main><a class=\"back\" href=\"/\">&larr; Phase Site</a>{body}</main></body></html>"
    );
    Html(page).into_response()
}

// ---------- catalog ----------

#[derive(Deserialize)]
struct CatalogQuery {
    source: Option<String>,
    q: Option<String>,
    queueable: Option<bool>,
}

async fn catalog_api(State(state): State<AppState>, Query(q): Query<CatalogQuery>) -> Response {
    let needle = q.q.unwrap_or_default().trim().to_ascii_lowercase();
    let source = q.source.unwrap_or_default().to_ascii_lowercase();
    let formats: Vec<&format_catalog::CatalogFormat> = state
        .catalog
        .formats
        .iter()
        .filter(|f| match source.as_str() {
            "" | "all" => true,
            "gatherling" => state.catalog.is_gatherling(f),
            "usual" => f.sources.iter().any(|s| s == "usual"),
            "endstep" => state.catalog.is_endstep(f),
            "static" => state.catalog.static_queue_ids.iter().any(|id| id == &f.id),
            other => f.source == other || f.sources.iter().any(|s| s == other),
        })
        .filter(|f| q.queueable.map(|qq| qq == f.queueable).unwrap_or(true))
        .filter(|f| {
            needle.is_empty()
                || f.name.to_ascii_lowercase().contains(&needle)
                || f.id.to_ascii_lowercase().contains(&needle)
                || f.description.to_ascii_lowercase().contains(&needle)
        })
        .collect();
    let formats: Vec<Value> = formats
        .into_iter()
        .map(|f| {
            let mut v = json!(f);
            v["ready"] = json!(state.format_ready(f));
            v["curated_decks"] = json!(state.curated_count(&f.id));
            v
        })
        .collect();
    Json(json!({
        "version": state.catalog.version,
        "total": formats.len(),
        "catalog_total": state.catalog.formats.len(),
        "gatherling_count": state.catalog.gatherling_count,
        "static_queue_ids": state.catalog.static_queue_ids,
        "rotation_pool_ids": state.catalog.rotation_pool_ids,
        "house_format_id": state.catalog.house_format_id,
        "min_curated_decks": config::MIN_CURATED_DECKS,
        "slots_per_week": state.catalog.slots_per_week,
        "season_weeks": state.catalog.season_weeks,
        "rotation_cycle_weeks": state.catalog.rotation_cycle_weeks,
        "floor_opt_ins": state.catalog.floor_opt_ins,
        "formats": formats,
    }))
    .into_response()
}

// ---------- interest + rotation ----------

fn actor_identity(state: &AppState, headers: &HeaderMap) -> (String, Option<HeaderValue>) {
    if let Some(u) = session_user(state, headers) {
        return (format!("user:{}", u.id), None);
    }
    if let Some(v) = auth::cookie_value(headers, GUEST_COOKIE) {
        let v: String = v
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(64)
            .collect();
        if v.len() >= 8 {
            return (v, None);
        }
    }
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let cookie = HeaderValue::from_str(&format!(
        "{GUEST_COOKIE}={id}; Path=/; Max-Age=15552000; SameSite=Lax"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("site_vid=; Path=/; Max-Age=0"));
    (id, Some(cookie))
}

fn season_counts(conn: &Connection, season: i64) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    if let Ok(mut stmt) = conn
        .prepare("SELECT format_id, COUNT(*) FROM interest WHERE season = ?1 GROUP BY format_id")
    {
        if let Ok(rows) = stmt.query_map(params![season], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        }) {
            for row in rows.flatten() {
                out.insert(row.0, row.1.max(0) as u32);
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct InterestBody {
    format_id: String,
}

async fn interest_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<InterestBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Some(fmt) = state.catalog.format(&body.format_id) else {
        return err(StatusCode::BAD_REQUEST, "unknown format");
    };
    if !fmt.rotatable {
        return err(
            StatusCode::BAD_REQUEST,
            "format is not in the rotation pool",
        );
    }
    let (voter, cookie) = actor_identity(&state, &headers);
    let now = state.clock.now_ms();
    let season = (economy::week_index(now) / state.catalog.season_weeks.max(1)) as i64;
    let conn = db(&state);
    if let Err(e) = conn.execute(
        "INSERT OR IGNORE INTO interest (season, format_id, voter, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![season, &body.format_id, &voter, now],
    ) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM interest WHERE season = ?1 AND format_id = ?2",
            params![season, &body.format_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut resp = Json(json!({
        "format_id": body.format_id,
        "season": season,
        "count": count,
        "floor_opt_ins": state.catalog.floor_opt_ins,
        "meets_floor": count >= state.catalog.floor_opt_ins as i64,
    }))
    .into_response();
    if let Some(c) = cookie {
        resp.headers_mut().insert(header::SET_COOKIE, c);
    }
    resp
}

async fn interest_get(State(state): State<AppState>) -> Response {
    let now = state.clock.now_ms();
    let season = (economy::week_index(now) / state.catalog.season_weeks.max(1)) as i64;
    let conn = db(&state);
    let counts = season_counts(&conn, season);
    Json(json!({"season": season, "floor_opt_ins": state.catalog.floor_opt_ins, "counts": counts}))
        .into_response()
}

#[derive(Deserialize)]
struct RotationQuery {
    weeks: Option<u32>,
}

fn schedule_view(state: &AppState, s: &WeekSchedule) -> Value {
    let slots: Vec<Value> = s
        .slots
        .iter()
        .map(|slot| {
            let mut v = json!(slot);
            if let Some(f) = state.catalog.format(&slot.format_id) {
                v["format"] = json!(f);
            }
            v
        })
        .collect();
    json!({
        "week_index": s.week_index,
        "week_start_unix": s.week_start_unix,
        "season_index": s.season_index,
        "week_in_season": s.week_in_season,
        "cycle_index": s.cycle_index,
        "week_in_cycle": s.week_in_cycle,
        "slots": slots,
    })
}

async fn rotation_api(State(state): State<AppState>, Query(q): Query<RotationQuery>) -> Response {
    let now = state.clock.now_ms();
    let current_week = economy::week_index(now);
    let weeks = q.weeks.unwrap_or(1).clamp(1, 12);
    let conn = db(&state);
    let mut cache: BTreeMap<i64, BTreeMap<String, u32>> = BTreeMap::new();
    let rotation_catalog = state.rotation_catalog();
    let mut schedules = Vec::new();
    for offset in 0..weeks as u64 {
        let w = current_week + offset;
        let season = (w / state.catalog.season_weeks.max(1)) as i64;
        let counts = cache
            .entry(season)
            .or_insert_with(|| season_counts(&conn, season));
        let sched = schedule_week(&rotation_catalog, w, counts);
        schedules.push(schedule_view(&state, &sched));
    }
    let current = schedules.first().cloned().unwrap_or(Value::Null);
    Json(json!({
        "now_ms": now,
        "current_week_unix": current_week,
        "week_start_unix": format_catalog::week_start_unix(current_week),
        "slots_per_week": state.catalog.slots_per_week,
        "season_weeks": state.catalog.season_weeks,
        "floor_opt_ins": state.catalog.floor_opt_ins,
        "static_queue_ids": state.catalog.static_queue_ids,
        "house_format_id": state.catalog.house_format_id,
        "house_interval_weeks": state.catalog.house_interval_weeks,
        "heirloom_night": {"weekday": "Thursday", "time_utc": "19:00"},
        "current": current,
        "upcoming": schedules,
        "interest": cache.get(&((current_week / state.catalog.season_weeks.max(1)) as i64)).cloned().unwrap_or_default(),
    }))
    .into_response()
}

// ---------- premade decks (R8.1) ----------

#[derive(Deserialize)]
struct PremadeQuery {
    format_id: Option<String>,
}

async fn premade_api(State(state): State<AppState>, Query(q): Query<PremadeQuery>) -> Response {
    match q.format_id.as_deref() {
        Some(fid) => {
            let Some(fmt) = state.catalog.format(fid) else {
                return err(StatusCode::BAD_REQUEST, "unknown format");
            };
            let decks: Vec<Value> = state
                .premades
                .for_format(fid)
                .into_iter()
                .map(|d| json!(d))
                .collect();
            let ready = state.format_ready(fmt);
            Json(json!({
                "format_id": fid,
                "decks": decks,
                "curated_count": decks.len(),
                "ready": ready,
                "min_curated_decks": config::MIN_CURATED_DECKS,
                "fallback_available": false,
            }))
            .into_response()
        }
        None => Json(json!({
            "decks": state.premades.decks,
            "total": state.premades.decks.len(),
            "min_curated_decks": config::MIN_CURATED_DECKS,
        }))
        .into_response(),
    }
}

async fn heirloom_rules() -> Response {
    match serde_json::from_str::<Value>(config::HEIRLOOM_LEGALITY_JSON) {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("engine_price_enforcement".into(), json!(false));
                obj.insert(
                    "warning".into(),
                    json!("Online Heirloom is not enabled until the engine enforces the price cap; practice vs AI uses Legacy rules."),
                );
            }
            Json(v).into_response()
        }
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "heirloom rules unavailable",
        ),
    }
}

// ---------- free card library + quick match ----------

async fn cards_api(State(state): State<AppState>) -> Response {
    // Every card in the site pool is free to use. No account, packs, wildcards
    // or crafting currency gate access.
    let mut cards: BTreeMap<String, Value> = BTreeMap::new();
    for (set_code, set) in &state.pool.sets {
        for card in &set.cards {
            let entry = cards.entry(card.name.clone()).or_insert_with(|| {
                json!({
                    "name": card.name,
                    "rarity": card.rarity,
                    "colors": card.colors,
                    "sets": [],
                    "free": true,
                })
            });
            if let Some(sets) = entry["sets"].as_array_mut() {
                if !sets.iter().any(|v| v.as_str() == Some(set_code.as_str())) {
                    sets.push(json!(set_code));
                }
            }
        }
    }
    let list: Vec<Value> = cards.into_values().collect();
    Json(json!({
        "total": list.len(),
        "free": true,
        "note": "All cards are available to everyone from the first minute; no packs, wildcards or crafting currency.",
        "sets": state.pool.set_codes(),
        "cards": list,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct QuickMatchQuery {
    exclude: Option<String>,
}

async fn quick_match(State(state): State<AppState>, Query(q): Query<QuickMatchQuery>) -> Response {
    let excluded: std::collections::BTreeSet<String> = q
        .exclude
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let conn = db(&state);
    let mut waiting: BTreeMap<String, i64> = BTreeMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT format_id, COUNT(*) FROM queue_entries WHERE status = 'waiting' GROUP BY format_id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for row in rows.flatten() {
                waiting.insert(row.0, row.1);
            }
        }
    }
    let house = state.catalog.house_format_id.as_deref();
    let mut candidates: Vec<(bool, bool, i64, usize, String, Value)> = Vec::new();
    for f in &state.catalog.formats {
        if excluded.contains(&f.id.to_ascii_lowercase()) || !state.format_ready(f) {
            continue;
        }
        let w = waiting.get(&f.id).copied().unwrap_or(0);
        let is_house = house == Some(f.id.as_str());
        let featured = state.catalog.rotation_pool_ids.is_empty()
            || state.catalog.rotation_pool_ids.iter().any(|id| id == &f.id);
        let reason = if w > 0 {
            format!("{w} player(s) already waiting")
        } else if is_house {
            "House favourite".to_string()
        } else if featured {
            "Featured rotation".to_string()
        } else {
            "Ready queue".to_string()
        };
        candidates.push((
            w > 0,
            is_house,
            w,
            if featured { 0 } else { 1 },
            f.id.clone(),
            json!({
                "format_id": f.id,
                "name": f.name,
                "waiting": w,
                "curated_count": state.curated_count(&f.id),
                "reason": reason,
            }),
        ));
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    match candidates.into_iter().next() {
        Some((_, _, _, _, _, v)) => Json(json!({
            "recommended": v,
            "excluded": excluded,
            "ready_formats": state.catalog.formats.iter().filter(|f| state.format_ready(f)).count(),
        }))
        .into_response(),
        None => err(
            StatusCode::NOT_FOUND,
            "no ready formats left after exclusions (a format needs 4 curated decks)",
        ),
    }
}

// ---------- queue (default premade; deck-contents Universes Beyond preference) ----------

async fn universes_beyond_api(State(state): State<AppState>) -> Response {
    Json(json!({
        "cards": state.ub.names(),
        "source": "MTGJSON isUniversesBeyond + data/universes-beyond-overrides.json",
    }))
    .into_response()
}

#[derive(Deserialize)]
struct QueueJoinBody {
    format_id: String,
    /// Small matching preference, off by default: when true the player only
    /// wants opponents whose *deck* contains no Universes Beyond cards. It is
    /// not a queue key: players who leave this off still match anyone, and a
    /// clean-seeking player matches a clean deck even if its owner never
    /// touched the setting.
    #[serde(default)]
    only_face_no_ub: Option<bool>,
    #[serde(default)]
    deck: Option<ranked::DeckChoice>,
    #[serde(default)]
    guest_id: Option<String>,
}

/// Whether a queue deck choice contains a Universes Beyond card by the
/// exported card flag (all printings UB) or the correction override.
fn deck_choice_has_ub(state: &AppState, choice: &ranked::DeckChoice) -> bool {
    let entries = match choice.kind.as_str() {
        "premade" => choice
            .premade_id
            .as_deref()
            .and_then(|id| state.premades.by_id(id))
            .map(|d| {
                d.main
                    .iter()
                    .chain(d.sideboard.iter())
                    .map(|e| e.name.as_str())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        _ => choice
            .main
            .iter()
            .flatten()
            .chain(choice.sideboard.iter().flatten())
            .map(|e| e.name.as_str())
            .collect(),
    };
    entries.into_iter().any(|name| state.ub.is_ub(name))
}

fn deck_identity_for_anon(
    state: &AppState,
    headers: &HeaderMap,
    body_guest: Option<&str>,
) -> (String, Option<HeaderValue>) {
    if let Some(u) = session_user(state, headers) {
        return (format!("user:{}", u.id), None);
    }
    if let Some(v) = body_guest {
        let cleaned: String = v
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(64)
            .collect();
        if cleaned.len() >= 8 {
            return (format!("guest:{cleaned}"), None);
        }
    }
    let (id, cookie) = actor_identity(state, headers);
    if id.starts_with("user:") {
        (id, cookie)
    } else {
        (format!("guest:{id}"), cookie)
    }
}

async fn queue_join(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<QueueJoinBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Some(fmt) = state.catalog.format(&body.format_id) else {
        return err(StatusCode::BAD_REQUEST, "unknown format");
    };
    if !fmt.queueable {
        return err(StatusCode::BAD_REQUEST, "format is not queueable yet");
    }
    if !state.format_ready(fmt) {
        let have = state.curated_count(&fmt.id);
        return err(
            StatusCode::CONFLICT,
            &format!(
                "format is not ready to queue: needs {} curated loaner decks, has {}",
                config::MIN_CURATED_DECKS,
                have
            ),
        );
    }
    let user = session_user(&state, &headers);
    let (identity, cookie) = deck_identity_for_anon(&state, &headers, body.guest_id.as_deref());
    // Instance default: public queues match decks without Universes Beyond
    // cards. A player opts into UB by sending `only_face_no_ub: false`.
    let wants_clean = body.only_face_no_ub.unwrap_or(true);
    // Resolve deck. No deck => the first curated loaner for this format.
    // Readiness above guarantees at least MIN_CURATED_DECKS real decks; there
    // is no basic-land fallback.
    let deck_choice = match body.deck {
        Some(c) => match c.normalized() {
            Ok(c) => c,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
        None => {
            let curated = state
                .premades
                .for_format(&body.format_id)
                .into_iter()
                .next();
            match curated {
                Some(p) => ranked::DeckChoice {
                    kind: "premade".into(),
                    premade_id: Some(p.id.clone()),
                    main: None,
                    sideboard: None,
                },
                None => return err(StatusCode::BAD_REQUEST, "this format needs a deck"),
            }
        }
    };
    let joiner_has_ub = deck_choice_has_ub(&state, &deck_choice);
    if wants_clean && joiner_has_ub {
        return err(
            StatusCode::BAD_REQUEST,
            "deck contains Universes Beyond cards; enable Universes Beyond to use it",
        );
    }
    let (deck_kind, premade_id, deck_json) = match deck_choice.kind.as_str() {
        "premade" => {
            let pid = deck_choice.premade_id.clone().unwrap_or_default();
            match state.premades.by_id(&pid) {
                Some(p) if p.format_ids.iter().any(|f| f == &body.format_id) => {
                    ("premade".to_string(), Some(pid), deck_choice.to_json())
                }
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "premade deck does not match format",
                    )
                }
                None => return err(StatusCode::BAD_REQUEST, "unknown premade deck"),
            }
        }
        _ => ("custom".to_string(), None, deck_choice.to_json()),
    };

    let now = state.clock.now_ms();
    let entry_id = auth::random_hex(12);
    let conn = db(&state);
    // Try to pair with the oldest compatible waiting entry. Compatibility is
    // about deck contents, not a queue key: only a player who asked for a clean
    // opponent is filtered, and only against a deck that actually has UB cards.
    // `queue_entries.universes_beyond` is the legacy column name; it now holds
    // that `only_face_no_ub` preference (old 1 values map to the same intent).
    let waiting_rows: Vec<(String, Option<i64>, String, String, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, user_id, guest_id, deck_json, universes_beyond FROM queue_entries
                 WHERE format_id = ?1 AND status = 'waiting' AND guest_id != ?2
                 ORDER BY joined_at_ms ASC, id ASC",
            )
            .unwrap();
        stmt.query_map(params![&body.format_id, &identity], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
    };
    let mut waiting: Option<(String, Option<i64>, String)> = None;
    for (other_id, other_user, _other_guest, other_deck_json, other_clean) in waiting_rows {
        let other_choice: ranked::DeckChoice =
            serde_json::from_str(&other_deck_json).unwrap_or_default();
        let other_has_ub = deck_choice_has_ub(&state, &other_choice);
        let other_wants_clean = other_clean != 0;
        if (wants_clean && other_has_ub) || (other_wants_clean && joiner_has_ub) {
            continue;
        }
        waiting = Some((other_id, other_user, _other_guest));
        break;
    }
    let user_id = user.as_ref().map(|u| u.id);
    let label_for_opponent = match &user {
        Some(u) => u.display_name.clone().if_empty_then(&u.handle),
        None => "Player".to_string(),
    };
    let mut matched_with: Option<(String, String)> = None;
    if let Some((other_id, other_user, _)) = &waiting {
        // Never match an account with itself.
        if !(user_id.is_some() && other_user == &user_id) {
            let token = auth::random_hex(16);
            let other_label: String = match other_user {
                Some(oid) => conn
                    .query_row(
                        "SELECT display_name, handle FROM users WHERE id = ?1",
                        params![oid],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )
                    .map(|(dn, h)| dn.if_empty_then(&h))
                    .unwrap_or_else(|_| "Player".into()),
                None => "Player".into(),
            };
            conn.execute(
                "UPDATE queue_entries SET status = 'matched', match_token = ?1, opponent_label = ?2 WHERE id = ?3",
                params![&token, &label_for_opponent, other_id],
            )
            .ok();
            conn.execute(
                "INSERT INTO queue_entries (id, user_id, guest_id, format_id, universes_beyond, deck_json, deck_kind, premade_id, joined_at_ms, status, match_token, opponent_label)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'matched', ?10, ?11)",
                params![&entry_id, user_id, &identity, &body.format_id, wants_clean as i64, &deck_json, &deck_kind, premade_id, now, &token, &other_label],
            )
            .ok();
            matched_with = Some((token, other_label));
        }
    }
    if matched_with.is_none() {
        if let Err(e) = conn.execute(
            "INSERT INTO queue_entries (id, user_id, guest_id, format_id, universes_beyond, deck_json, deck_kind, premade_id, joined_at_ms, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'waiting')",
            params![&entry_id, user_id, &identity, &body.format_id, wants_clean as i64, &deck_json, &deck_kind, premade_id, now],
        ) {
            return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
        }
    }
    let (status, match_token, opponent) = match &matched_with {
        Some((t, o)) => ("matched", Some(t.clone()), Some(o.clone())),
        None => ("waiting", None, None),
    };
    let mut resp = Json(json!({
        "entry_id": entry_id,
        "format_id": body.format_id,
        "only_face_no_ub": wants_clean,
        "deck_has_ub": joiner_has_ub,
        "status": status,
        "match_token": match_token,
        "opponent": opponent,
        "deck_kind": deck_kind,
        "premade_id": premade_id,
    }))
    .into_response();
    if let Some(c) = cookie {
        resp.headers_mut().insert(header::SET_COOKIE, c);
    }
    resp
}

trait IfEmptyThen {
    fn if_empty_then(&self, fallback: &str) -> String;
}
impl IfEmptyThen for String {
    fn if_empty_then(&self, fallback: &str) -> String {
        if self.trim().is_empty() {
            fallback.to_string()
        } else {
            self.clone()
        }
    }
}

#[derive(Deserialize)]
struct EntryQuery {
    entry_id: String,
}

async fn queue_poll(State(state): State<AppState>, Query(q): Query<EntryQuery>) -> Response {
    let conn = db(&state);
    let row: Option<(String, Option<String>, Option<String>, String, i64, String)> = conn
        .query_row(
            "SELECT status, match_token, opponent_label, format_id, universes_beyond, deck_kind FROM queue_entries WHERE id = ?1",
            params![q.entry_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .unwrap();
    match row {
        Some((status, token, opponent, format_id, only_face_no_ub, deck_kind)) => Json(json!({
            "entry_id": q.entry_id, "status": status, "match_token": token, "opponent": opponent,
            "format_id": format_id, "only_face_no_ub": only_face_no_ub != 0, "deck_kind": deck_kind,
        }))
        .into_response(),
        None => err(StatusCode::NOT_FOUND, "unknown queue entry"),
    }
}

#[derive(Deserialize)]
struct LeaveBody {
    entry_id: String,
}

async fn queue_leave(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LeaveBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let conn = db(&state);
    let updated = conn
        .execute(
            "UPDATE queue_entries SET status = 'cancelled' WHERE id = ?1 AND status = 'waiting'",
            params![body.entry_id],
        )
        .unwrap_or(0);
    Json(json!({"entry_id": body.entry_id, "cancelled": updated > 0})).into_response()
}

// ---------- auth ----------

#[derive(Deserialize)]
struct SignupBody {
    handle: String,
    password: String,
    #[serde(default)]
    display_name: Option<String>,
}

async fn signup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SignupBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let handle = match normalize_handle(&body.handle) {
        Ok(h) => h,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e),
    };
    let display_name = match normalize_display_name(body.display_name.as_deref(), &handle) {
        Ok(d) => d,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e),
    };
    let password_hash = match hash_password(&body.password) {
        Ok(h) => h,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e),
    };
    let now = state.clock.now_ms();
    let (raw_session, hash) = new_session();
    let conn = db(&state);
    if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let result: Result<i64, String> = (|| {
        conn.execute(
            "INSERT INTO users (handle, display_name, password_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![&handle, &display_name, &password_hash, now],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") { "handle is already taken".to_string() } else { e.to_string() }
        })?;
        let uid = conn.last_insert_rowid();
        economy::grant_welcome(&conn, uid, &state.pool, now).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?3)",
            params![&hash, uid, now, now + 180 * 86_400_000],
        )
        .map_err(|e| e.to_string())?;
        Ok(uid)
    })();
    match result {
        Ok(uid) => {
            conn.execute_batch("COMMIT").ok();
            let cookie = session_cookie(&state, &raw_session);
            (
                StatusCode::CREATED,
                [(header::SET_COOKIE, cookie)],
                Json(json!({"user": SessionUser { id: uid, handle, display_name }, "starter": {"packs": 3, "cards": 36}})),
            )
                .into_response()
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK").ok();
            if e.contains("already taken") {
                err(StatusCode::CONFLICT, &e)
            } else {
                err(StatusCode::BAD_REQUEST, &e)
            }
        }
    }
}

#[derive(Deserialize)]
struct LoginBody {
    handle: String,
    password: String,
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let handle = body.handle.trim().to_ascii_lowercase();
    let now = state.clock.now_ms();
    let conn = db(&state);
    let row: Option<(i64, String, String, String)> = conn
        .query_row(
            "SELECT id, handle, display_name, password_hash FROM users WHERE handle = ?1",
            params![handle],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .unwrap();
    let Some((id, handle, display_name, hash)) = row else {
        return err(StatusCode::UNAUTHORIZED, "invalid handle or password");
    };
    if !verify_password(&body.password, &hash) {
        return err(StatusCode::UNAUTHORIZED, "invalid handle or password");
    }
    let (raw_session, token_hash) = new_session();
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?3)",
        params![&token_hash, id, now, now + 180 * 86_400_000],
    )
    .ok();
    let cookie = session_cookie(&state, &raw_session);
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({"user": SessionUser { id, handle, display_name }})),
    )
        .into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    if let Some(raw) = auth::cookie_value(&headers, SESSION_COOKIE) {
        let conn = db(&state);
        let _ = conn.execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            params![sha256_hex(&raw)],
        );
    }
    (
        [(header::SET_COOKIE, clear_session_cookie())],
        Json(json!({"ok": true})),
    )
        .into_response()
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match session_user(&state, &headers) {
        Some(u) => {
            let conn = db(&state);
            let duels_played: i64 = conn
                .query_row(
                    "SELECT matches_total FROM economy_counters WHERE user_id = ?1",
                    params![u.id],
                    |r| r.get(0),
                )
                .optional()
                .unwrap()
                .unwrap_or(0);
            Json(json!({"user": u, "duels_played": duels_played, "low_friction": {"premade_queues": true, "draft_pick_hints_default": true, "ranked_draft_hints": false}})).into_response()
        }
        None => err(StatusCode::UNAUTHORIZED, "not signed in"),
    }
}

// ---------- friends + challenges (minimal social triangle) ----------

async fn friends_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let conn = db(&state);
    let mut stmt = conn
        .prepare(
            "SELECT u.handle, u.display_name, f.status, (f.requester_id = ?1) AS outgoing
             FROM friendships f JOIN users u ON u.id = CASE WHEN f.requester_id = ?1 THEN f.addressee_id ELSE f.requester_id END
             WHERE f.requester_id = ?1 OR f.addressee_id = ?1 ORDER BY u.handle",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![user.id], |r| {
            Ok(json!({"handle": r.get::<_, String>(0)?, "display_name": r.get::<_, String>(1)?, "status": r.get::<_, String>(2)?, "outgoing": r.get::<_, i64>(3)? != 0}))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Json(json!({"friends": rows})).into_response()
}

#[derive(Deserialize)]
struct HandleBody {
    handle: String,
}

async fn friends_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<HandleBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let handle = body.handle.trim().to_ascii_lowercase();
    let conn = db(&state);
    let target: Option<i64> = conn
        .query_row(
            "SELECT id FROM users WHERE handle = ?1",
            params![handle],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    let Some(target_id) = target else {
        return err(StatusCode::NOT_FOUND, "no such player");
    };
    if target_id == user.id {
        return err(StatusCode::BAD_REQUEST, "you cannot add yourself");
    }
    let now = state.clock.now_ms();
    let reverse: Option<String> = conn
        .query_row(
            "SELECT status FROM friendships WHERE requester_id = ?1 AND addressee_id = ?2",
            params![target_id, user.id],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    if reverse.as_deref() == Some("pending") {
        conn.execute(
            "UPDATE friendships SET status = 'accepted' WHERE requester_id = ?1 AND addressee_id = ?2",
            params![target_id, user.id],
        )
        .ok();
        return Json(json!({"status": "accepted", "handle": handle})).into_response();
    }
    conn.execute(
        "INSERT OR IGNORE INTO friendships (requester_id, addressee_id, status, created_at) VALUES (?1, ?2, 'pending', ?3)",
        params![user.id, target_id, now],
    )
    .ok();
    Json(json!({"status": "pending", "handle": handle})).into_response()
}

async fn friends_accept(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<HandleBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let handle = body.handle.trim().to_ascii_lowercase();
    let conn = db(&state);
    let updated = conn
        .execute(
            "UPDATE friendships SET status = 'accepted'
             WHERE addressee_id = ?1 AND status = 'pending'
               AND requester_id = (SELECT id FROM users WHERE handle = ?2)",
            params![user.id, handle],
        )
        .unwrap_or(0);
    if updated == 0 {
        err(StatusCode::NOT_FOUND, "no pending request from that player")
    } else {
        Json(json!({"status": "accepted", "handle": handle})).into_response()
    }
}

#[derive(Deserialize)]
struct ChallengeCreateBody {
    format_id: String,
}

async fn challenge_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ChallengeCreateBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let Some(fmt) = state.catalog.format(&body.format_id) else {
        return err(StatusCode::BAD_REQUEST, "unknown format");
    };
    if fmt.seats != 2 {
        return err(
            StatusCode::BAD_REQUEST,
            "challenge links are for two-player formats",
        );
    }
    let token = auth::random_hex(12);
    let now = state.clock.now_ms();
    let conn = db(&state);
    conn.execute(
        "INSERT INTO challenges (token, from_user_id, format_id, created_at_ms, expires_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![token, user.id, &body.format_id, now, now + 7 * 86_400_000],
    )
    .ok();
    Json(json!({"token": token, "url": format!("{}/c/{token}", state.cfg.origin.trim_end_matches('/')), "format_id": body.format_id, "expires_in_days": 7})).into_response()
}

async fn challenge_get(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let conn = db(&state);
    let row: Option<(String, String, i64, Option<i64>)> = conn
        .query_row(
            "SELECT c.format_id, u.handle, c.expires_at_ms, c.accepted_by FROM challenges c JOIN users u ON u.id = c.from_user_id WHERE c.token = ?1",
            params![token],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .unwrap();
    match row {
        Some((format_id, from, expires_at, accepted_by)) if expires_at > state.clock.now_ms() => {
            Json(json!({"token": token, "format_id": format_id, "from": from, "accepted": accepted_by.is_some()})).into_response()
        }
        _ => err(StatusCode::NOT_FOUND, "challenge link is invalid or expired"),
    }
}

async fn challenge_accept(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "not signed in");
    };
    let now = state.clock.now_ms();
    let conn = db(&state);
    let row: Option<(i64, String, i64, Option<i64>)> = conn
        .query_row(
            "SELECT from_user_id, format_id, expires_at_ms, accepted_by FROM challenges WHERE token = ?1",
            params![token],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .unwrap();
    let Some((from_user, format_id, expires_at, accepted_by)) = row else {
        return err(StatusCode::NOT_FOUND, "challenge link is invalid");
    };
    if expires_at <= now {
        return err(StatusCode::GONE, "challenge link has expired");
    }
    if from_user == user.id {
        return err(
            StatusCode::BAD_REQUEST,
            "you cannot accept your own challenge",
        );
    }
    if accepted_by.is_some() {
        return err(StatusCode::CONFLICT, "challenge already accepted");
    }
    conn.execute(
        "UPDATE challenges SET accepted_by = ?1 WHERE token = ?2",
        params![user.id, token],
    )
    .ok();
    Json(json!({"accepted": true, "format_id": format_id, "opponent": "challenger"}))
        .into_response()
}

// Re-export for tests.
#[allow(unused_imports)]
pub use auth::AuthError as SiteAuthError;
#[allow(dead_code)]
fn _keep_auth_error(_: AuthError) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const NOW: u64 = 1_798_200_000_000;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
        cookie: Option<&str>,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let req = req
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let val = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
        (status, headers, val)
    }

    fn app() -> Router {
        router(AppState::test_state().with_clock(NOW))
    }

    #[tokio::test]
    async fn health_and_catalog_report_150_gatherling_formats() {
        let app = app();
        let (status, _, health) = call(&app, "GET", "/health", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(health["gatherling_formats"], 150);
        let (status, _, cat) =
            call(&app, "GET", "/api/catalog?source=gatherling", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cat["total"], 150);
        let (_, _, all) = call(&app, "GET", "/api/catalog", None, None).await;
        let total = all["total"].as_u64().unwrap();
        assert!(
            total >= 150 + 10,
            "catalog should include usual + endstep too, got {total}"
        );
        assert_eq!(all["static_queue_ids"].as_array().unwrap().len(), 6);
        // Search finds Heirloom.
        let (_, _, h) = call(&app, "GET", "/api/catalog?q=heirloom", None, None).await;
        assert!(h["total"].as_u64().unwrap() >= 1);
        // Unknown source still returns empty, not error.
        let (status, _, z) = call(&app, "GET", "/api/catalog?source=nope", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(z["total"], 0);
    }

    #[tokio::test]
    async fn catalog_entries_are_well_formed() {
        let app = app();
        let (_, _, all) = call(&app, "GET", "/api/catalog", None, None).await;
        let formats = all["formats"].as_array().unwrap();
        let mut ids = std::collections::BTreeSet::new();
        for f in formats {
            let id = f["id"].as_str().unwrap();
            assert!(ids.insert(id.to_string()), "duplicate {id}");
            assert!(f["name"].as_str().unwrap().len() > 1);
            assert!(f["seats"].as_u64().unwrap() >= 2);
            assert!(!f["description"].as_str().unwrap().is_empty());
            if f["rotatable"].as_bool().unwrap() {
                assert!(
                    f["queueable"].as_bool().unwrap(),
                    "rotatable format {id} must be queueable"
                );
            }
        }
    }

    #[tokio::test]
    async fn rotation_returns_three_slots_with_catalog_details() {
        let app = app();
        let (status, _, rot) = call(&app, "GET", "/api/rotation?weeks=3", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rot["current"]["slots"].as_array().unwrap().len(), 3);
        assert_eq!(rot["upcoming"].as_array().unwrap().len(), 3);
        for slot in rot["current"]["slots"].as_array().unwrap() {
            assert!(
                slot["format"]["name"].is_string(),
                "slot missing format detail: {slot}"
            );
            assert!(slot["reason"].is_string());
        }
        let (_, _, rot1) = call(&app, "GET", "/api/rotation?weeks=1", None, None).await;
        assert_eq!(rot1["upcoming"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn interest_floor_puts_requested_format_on_schedule() {
        let app = app();
        let (_, _, before) = call(&app, "GET", "/api/rotation", None, None).await;
        let base_ids: Vec<String> = before["current"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["format_id"].as_str().unwrap().to_string())
            .collect();
        // Find a rotatable format not currently scheduled.
        let (_, _, cat) = call(&app, "GET", "/api/catalog?queueable=true", None, None).await;
        let target = cat["formats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| {
                f["rotatable"].as_bool() == Some(true)
                    && f["ready"].as_bool() == Some(true)
                    && !base_ids.contains(&f["id"].as_str().unwrap().to_string())
            })
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let mut cookie = String::new();
        for i in 0..4 {
            // Distinct voters via guest ids would share the cookie; use separate cookies instead.
            let c = format!("site_vid=voter{i:04}deadbeef");
            let (status, headers, resp) = call(
                &app,
                "POST",
                "/api/interest",
                Some(json!({"format_id": target})),
                Some(&c),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{resp}");
            assert!(
                headers.get(header::SET_COOKIE).is_none(),
                "existing valid guest cookie should be reused"
            );
            assert_eq!(resp["count"], i + 1);
            cookie = c;
        }
        assert!(!cookie.is_empty());
        let (_, _, after) = call(&app, "GET", "/api/rotation", None, None).await;
        let ids: Vec<String> = after["current"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["format_id"].as_str().unwrap().to_string())
            .collect();
        assert!(
            ids.contains(&target),
            "floor format {target} not scheduled: {ids:?}"
        );
        assert!(after["current"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["floor"] == true));
        // Invalid format rejected; non-rotatable rejected.
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/interest",
            Some(json!({"format_id": "nope"})),
            Some("site_vid=abcdef1234567890"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/interest",
            Some(json!({"format_id": "commander"})),
            Some("site_vid=abcdef1234567890"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn interest_dedupes_same_voter() {
        let app = app();
        let (_, _, cat) = call(&app, "GET", "/api/catalog?queueable=true", None, None).await;
        let target = cat["formats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["rotatable"].as_bool() == Some(true) && f["ready"].as_bool() == Some(true))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let c = "site_vid=dedupevoter1234";
        let (_, _, r1) = call(
            &app,
            "POST",
            "/api/interest",
            Some(json!({"format_id": target})),
            Some(c),
        )
        .await;
        let (_, _, r2) = call(
            &app,
            "POST",
            "/api/interest",
            Some(json!({"format_id": target})),
            Some(c),
        )
        .await;
        assert_eq!(r1["count"], r2["count"]);
    }

    #[tokio::test]
    async fn premades_are_real_60_card_decks_and_ready_formats_have_at_least_four() {
        let app = app();
        let (_, _, cat) = call(&app, "GET", "/api/catalog", None, None).await;
        let ready: Vec<String> = cat["formats"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["ready"].as_bool() == Some(true))
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect();
        assert!(ready.contains(&"heirloom".to_string()));
        assert!(ready.contains(&"pauper".to_string()));
        assert!(ready.contains(&"premodern".to_string()));
        for fid in ["heirloom", "pauper", "premodern"] {
            let (status, _, res) = call(
                &app,
                "GET",
                &format!("/api/premade-decks?format_id={fid}"),
                None,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let decks = res["decks"].as_array().unwrap();
            assert!(
                decks.len() >= 4,
                "{fid} is ready but has only {} curated decks",
                decks.len()
            );
            assert_eq!(res["ready"], true, "{fid}");
            for d in decks {
                assert!(d.get("fallback").is_none(), "no fallback decks allowed");
                let count: u32 = d["main"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| e["count"].as_u64().unwrap() as u32)
                    .sum();
                assert_eq!(count, 60, "premade {} main deck is not 60", d["id"]);
            }
        }
        // A format without curated decks gets no generated basic-land pile.
        let (_, _, res) = call(
            &app,
            "GET",
            "/api/premade-decks?format_id=classic-heirloom",
            None,
            None,
        )
        .await;
        assert_eq!(res["decks"].as_array().unwrap().len(), 0);
        assert_eq!(res["ready"], false);
        assert_eq!(res["fallback_available"], false);
        let (status, _, _) =
            call(&app, "GET", "/api/premade-decks?format_id=nope", None, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn queue_pairs_default_any_and_never_self_matches() {
        let app = app();
        let (status, headers, a) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper"})),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{a}");
        assert_eq!(a["status"], "waiting");
        assert_eq!(
            a["deck_kind"], "premade",
            "joining without a deck must pick the premade loaner"
        );
        let set_cookie = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (_, _, b_out) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper"})),
            None,
        )
        .await;
        assert_eq!(b_out["status"], "matched");
        assert!(b_out["match_token"].is_string());
        // Same guest cookie cannot match with itself.
        let (_, _, c) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "premodern"})),
            Some(&set_cookie),
        )
        .await;
        let (_, _, d) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "premodern"})),
            Some(&set_cookie),
        )
        .await;
        assert_eq!(c["status"], "waiting");
        assert_eq!(d["status"], "waiting");
        // Poll reports matched for the first standard guest.
        let (_, _, poll) = call(
            &app,
            "GET",
            &format!(
                "/api/queue/poll?entry_id={}",
                a["entry_id"].as_str().unwrap()
            ),
            None,
            None,
        )
        .await;
        assert_eq!(poll["status"], "matched");
        assert_eq!(poll["match_token"], b_out["match_token"]);
    }

    fn custom_deck(name: &str) -> serde_json::Value {
        json!({"kind": "custom", "main": [{"name": name, "count": 60}]})
    }

    #[tokio::test]
    async fn queue_default_is_clean_and_ub_is_opt_in() {
        // 1. Omitted preference: clean decks are the default and pair.
        {
            let app = app();
            let (_, _, a) = call(
                &app,
                "POST",
                "/api/queue/join",
                Some(json!({"format_id": "pauper", "deck": custom_deck("Sol Ring"), "guest_id": "guestAAA111"})),
                None,
            )
            .await;
            assert_eq!(a["status"], "waiting");
            assert_eq!(a["only_face_no_ub"], true, "non-UB is the instance default");
            let (_, _, b) = call(
                &app,
                "POST",
                "/api/queue/join",
                Some(json!({"format_id": "pauper", "deck": custom_deck("Sol Ring"), "guest_id": "guestBBB222"})),
                None,
            )
            .await;
            assert_eq!(b["status"], "matched", "two default clean decks pair");
        }

        // 2. Omitted preference with a UB deck is refused; the player must
        // opt in explicitly.
        {
            let app = app();
            let (status, _, a) = call(
                &app,
                "POST",
                "/api/queue/join",
                Some(json!({"format_id": "pauper", "deck": custom_deck("Lara Croft, Tomb Raider"), "guest_id": "guestCCC333"})),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{a}");
            assert!(a["error"]
                .as_str()
                .unwrap_or("")
                .contains("Universes Beyond"));
        }

        // 3. Explicit allow-UB (only_face_no_ub: false): the UB deck waits,
        // a default clean joiner skips it, and another explicit allow deck
        // pairs with it. The clean joiner stays waiting with the default pref.
        let app2 = app();
        let app = app();
        let (_, _, ub) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "only_face_no_ub": false, "deck": custom_deck("Lara Croft, Tomb Raider"), "guest_id": "guestEEE555"})),
            None,
        )
        .await;
        assert_eq!(ub["status"], "waiting");
        assert_eq!(ub["only_face_no_ub"], false);
        assert_eq!(ub["deck_has_ub"], true);
        let (_, _, clean_default) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "deck": custom_deck("Sol Ring"), "guest_id": "guestFFF666"})),
            None,
        )
        .await;
        assert_eq!(
            clean_default["status"], "waiting",
            "default clean skips the UB deck"
        );
        assert_eq!(clean_default["only_face_no_ub"], true);
        let (_, _, poll) = call(
            &app,
            "GET",
            &format!(
                "/api/queue/poll?entry_id={}",
                clean_default["entry_id"].as_str().unwrap()
            ),
            None,
            None,
        )
        .await;
        assert_eq!(poll["status"], "waiting");
        assert_eq!(poll["only_face_no_ub"], true);

        // 4. A fresh queue with only a UB opt-in waiter pairs an allow-UB
        // clean deck with it.
        let (_, _, ub) = call(
            &app2,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "only_face_no_ub": false, "deck": custom_deck("Lara Croft, Tomb Raider"), "guest_id": "guestHHH888"})),
            None,
        )
        .await;
        assert_eq!(ub["status"], "waiting");
        let (_, _, allow_clean) = call(
            &app2,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "only_face_no_ub": false, "deck": custom_deck("Sol Ring"), "guest_id": "guestIII999"})),
            None,
        )
        .await;
        assert_eq!(
            allow_clean["status"], "matched",
            "two allow-UB players pair"
        );
    }

    #[tokio::test]
    async fn queue_leave_cancels_waiting_entry() {
        let app = app();
        let (_, _, a) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "guest_id": "guestLEAVE111"})),
            None,
        )
        .await;
        let (_, _, r) = call(
            &app,
            "POST",
            "/api/queue/leave",
            Some(json!({"entry_id": a["entry_id"]})),
            Some("site_vid=guestLEAVE111"),
        )
        .await;
        assert_eq!(r["cancelled"], true);
        let (_, _, poll) = call(
            &app,
            "GET",
            &format!(
                "/api/queue/poll?entry_id={}",
                a["entry_id"].as_str().unwrap()
            ),
            None,
            None,
        )
        .await;
        assert_eq!(poll["status"], "cancelled");
    }

    #[tokio::test]
    async fn queue_rejects_unknown_and_non_queueable_format() {
        let app = app();
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "nope"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "commander"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // Custom premade mismatch.
        let (s, _, _) = call(&app, "POST", "/api/queue/join", Some(json!({"format_id": "pauper", "deck": {"kind": "premade", "premade_id": "modern-burn"}})), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn signup_creates_starter_and_rejects_duplicates_and_weak_passwords() {
        let app = app();
        let (s, headers, out) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "Alice_1", "password": "correct horse battery staple"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{out}");
        assert_eq!(out["user"]["handle"], "alice_1");
        assert!(headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("HttpOnly"));
        let cookie = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (s, _, me) = call(&app, "GET", "/api/auth/me", None, Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(me["user"]["handle"], "alice_1");
        let (s, _, econ) = call(&app, "GET", "/api/me/economy", None, Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(econ["packs"].as_array().unwrap().len(), 3);
        assert!(econ["wildcards"]["common"].as_u64().unwrap() >= 4);
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "alice_1", "password": "another long password"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "bob", "password": "short"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "AB", "password": "long enough password"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // login
        let (s, headers, out) = call(
            &app,
            "POST",
            "/api/auth/login",
            Some(json!({"handle": "ALICE_1", "password": "correct horse battery staple"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{out}");
        assert!(headers.get(header::SET_COOKIE).is_some());
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/auth/login",
            Some(json!({"handle": "alice_1", "password": "wrong password!!"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // logout kills session
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/auth/logout",
            Some(json!({})),
            Some(&cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = call(&app, "GET", "/api/auth/me", None, Some(&cookie)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn origin_check_refuses_cross_origin_mutations() {
        let app = app();
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/signup")
            .header("content-type", "application/json")
            .header("origin", "https://evil.example")
            .body(Body::from(
                json!({"handle": "eve_1", "password": "long enough password"}).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn ranked_ticket_defaults_to_premade_and_requires_auth() {
        let app = app();
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "standard"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, headers, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "ranker1", "password": "long enough password"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let cookie = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (s, _, t) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "standard"})),
            Some(&cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{t}");
        assert!(t["ticket"].is_string());
        assert_eq!(t["placements_remaining"], 5);
        assert_eq!(t["placements_boost"], true);
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "legacy"})),
            Some(&cookie),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "legacy is not a ranked queue");
    }

    #[tokio::test]
    async fn ranked_report_flow_is_reciprocal_and_updates_elo() {
        let app = app();
        let (_, ha, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "player1", "password": "long enough password"})),
            None,
        )
        .await;
        let (_, hb, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "player2", "password": "long enough password"})),
            None,
        )
        .await;
        let ca = ha
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let cb = hb
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (_, _, ta) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "standard"})),
            Some(&ca),
        )
        .await;
        let (_, _, tb) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "standard"})),
            Some(&cb),
        )
        .await;
        let ta = ta["ticket"].as_str().unwrap().to_string();
        let tb = tb["ticket"].as_str().unwrap().to_string();
        // A reports win; pending until B agrees.
        let (s, _, r1) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": ta, "opponent_ticket": tb, "result": "win"})),
            Some(&ca),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r1}");
        assert_eq!(r1["status"], "pending");
        // B reports loss; matched and both MMR move zero-sum.
        let (s, _, r2) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": tb, "opponent_ticket": ta, "result": "loss"})),
            Some(&cb),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r2}");
        assert_eq!(r2["status"], "matched");
        assert!(r2["delta"].as_i64().unwrap() <= -1);
        let (_, _, me_a) = call(&app, "GET", "/api/rank/me", None, Some(&ca)).await;
        let qa = me_a["queues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["queue_id"] == "standard")
            .unwrap();
        assert!(
            qa["mmr"].as_i64().unwrap() > 1200,
            "winner mmr should rise: {qa}"
        );
        assert_eq!(qa["wins"], 1);
        // Duplicate report idempotent?
        let (s, _, dup) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": ta, "opponent_ticket": tb, "result": "win"})),
            Some(&ca),
        )
        .await;
        // ticket now used => conflict (not a second Elo update).
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(dup["error"].is_string());
        // Leaderboard shows A.
        let (_, _, lb) = call(
            &app,
            "GET",
            "/api/rank/leaderboard?queue_id=standard",
            None,
            None,
        )
        .await;
        assert_eq!(lb["players"][0]["handle"], "player1");
        assert_eq!(lb["players"][0]["wins"], 1);
    }

    #[tokio::test]
    async fn ranked_report_rejects_disagreeing_results_and_own_ticket() {
        let app = app();
        let (_, ha, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "quest1", "password": "long enough password"})),
            None,
        )
        .await;
        let (_, hb, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "quest2", "password": "long enough password"})),
            None,
        )
        .await;
        let ca = ha
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let cb = hb
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (_, _, ta) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "modern"})),
            Some(&ca),
        )
        .await;
        let (_, _, tb) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "modern"})),
            Some(&cb),
        )
        .await;
        let ta = ta["ticket"].as_str().unwrap().to_string();
        let tb = tb["ticket"].as_str().unwrap().to_string();
        let (_, _, _) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": ta, "opponent_ticket": tb, "result": "win"})),
            Some(&ca),
        )
        .await;
        let (s, _, conflict) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": tb, "opponent_ticket": ta, "result": "win"})),
            Some(&cb),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{conflict}");
        // Own ticket pair rejected.
        let (_, _, c) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "pioneer"})),
            Some(&ca),
        )
        .await;
        let (_, _, d) = call(
            &app,
            "POST",
            "/api/ranked/tickets",
            Some(json!({"queue_id": "pioneer"})),
            Some(&ca),
        )
        .await;
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/ranked/report",
            Some(json!({"ticket": c["ticket"], "opponent_ticket": d["ticket"], "result": "draw"})),
            Some(&ca),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn season_claim_outside_window_and_before_end() {
        let state = AppState::test_state().with_clock(NOW);
        let app = router(state);
        let (_, h, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "claimer1", "password": "long enough password"})),
            None,
        )
        .await;
        let c = h
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (_, _, me) = call(&app, "GET", "/api/rank/me", None, Some(&c)).await;
        let season = me["season"].as_u64().unwrap() as u32;
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/rank/claim",
            Some(json!({"season": season, "queue_id": "standard"})),
            Some(&c),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "current season cannot be claimed");
    }

    #[tokio::test]
    async fn share_api_returns_token_and_og_html() {
        let app = app();
        let (s, _, created) = call(
            &app,
            "POST",
            "/api/share/result",
            Some(json!({"format": "standard", "result": "win", "deck": "Mono-Red Prowess", "opponent": "jamie"})),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let token = created["token"].as_str().unwrap();
        assert!(created["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/r/{token}")));
        let (s, headers, body) = call(&app, "GET", &format!("/r/{token}"), None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html"));
        let html = body["raw"].as_str().unwrap();
        assert!(html.contains("og:image"), "{html}");
        assert!(html.contains("og:title"));
        assert!(html.contains("Standard — WIN"), "{html}");
        assert!(html.contains(&format!("/r/{token}/card.png")));
        // PNG endpoint: request raw bytes manually because content isn't JSON.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/r/{token}/card.png"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        // Invalid share => 404 HTML.
        let (s, _, _) = call(&app, "GET", "/r/r1.garbage", None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // Cross-origin share creation refused.
        let req = Request::builder()
            .method("POST")
            .uri("/api/share/result")
            .header("content-type", "application/json")
            .header("origin", "https://evil.example")
            .body(Body::from(
                json!({"format":"standard","result":"win"}).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn tutorial_served_from_docs_and_escapes_html() {
        let mut state = AppState::test_state().with_clock(NOW);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ONBOARDING.md");
        std::fs::write(
            &p,
            "# Hello\n\nPlay now. <script>alert(1)</script>\n\n- item\n",
        )
        .unwrap();
        state.cfg = Arc::new(Config {
            onboarding_doc: p,
            ..Config::default()
        });
        let app = router(state);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/tutorial")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("<h1>Hello</h1>"), "{html}");
        assert!(html.contains("<li>item</li>"));
        assert!(!html.contains("<script>alert(1)</script>"));
    }

    #[tokio::test]
    async fn economy_match_api_requires_auth_and_origin_and_dedupes() {
        let app = app();
        let (s, _, _) = call(&app, "POST", "/api/matches", Some(json!({"match_id": "x1", "format_id": "standard", "mode": "casual", "result": "win"})), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (_, h, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "econ1", "password": "long enough password"})),
            None,
        )
        .await;
        let c = h
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (s, _, a) = call(&app, "POST", "/api/matches", Some(json!({"match_id": "x1", "format_id": "standard", "mode": "casual", "result": "win", "counts": {"matches": 1, "spells_cast": 12, "creatures_attacked": 5, "damage_dealt": 12}})), Some(&c)).await;
        assert_eq!(s, StatusCode::OK, "{a}");
        assert_eq!(a["duplicate"], false);
        assert_eq!(a["pack_points_awarded"], 1);
        let (s, _, b) = call(&app, "POST", "/api/matches", Some(json!({"match_id": "x1", "format_id": "standard", "mode": "casual", "result": "win"})), Some(&c)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["duplicate"], true);
        // unknown format rejected
        let (s, _, _) = call(
            &app,
            "POST",
            "/api/matches",
            Some(
                json!({"match_id": "x2", "format_id": "bogus", "mode": "casual", "result": "win"}),
            ),
            Some(&c),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // pack open + craft endpoints smoke
        let (_, _, econ) = call(&app, "GET", "/api/me/economy", None, Some(&c)).await;
        let set = econ["packs"][0]["set_code"].as_str().unwrap().to_string();
        let (s, _, opened) = call(
            &app,
            "POST",
            &format!("/api/me/packs/{set}/open"),
            Some(json!({})),
            Some(&c),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{opened}");
        assert_eq!(opened["cards"].as_array().unwrap().len(), 10);
        let (_, _, col) = call(&app, "GET", "/api/me/collection", None, Some(&c)).await;
        assert!(col["owned_unique"].as_u64().unwrap() >= 36);
        let (_, _, quests) = call(&app, "GET", "/api/me/quests", None, Some(&c)).await;
        assert_eq!(quests["quests"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn friends_and_challenges_flow() {
        let app = app();
        let (_, ha, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "friend1", "password": "long enough password"})),
            None,
        )
        .await;
        let (_, hb, _) = call(
            &app,
            "POST",
            "/api/auth/signup",
            Some(json!({"handle": "friend2", "password": "long enough password"})),
            None,
        )
        .await;
        let ca = ha
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let cb = hb
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let (s, _, r) = call(
            &app,
            "POST",
            "/api/friends/request",
            Some(json!({"handle": "friend2"})),
            Some(&ca),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(r["status"], "pending");
        let (_, _, list) = call(&app, "GET", "/api/friends", None, Some(&cb)).await;
        assert_eq!(list["friends"][0]["outgoing"], false);
        let (_, _, acc) = call(
            &app,
            "POST",
            "/api/friends/accept",
            Some(json!({"handle": "friend1"})),
            Some(&cb),
        )
        .await;
        assert_eq!(acc["status"], "accepted");
        let (s, _, ch) = call(
            &app,
            "POST",
            "/api/challenges",
            Some(json!({"format_id": "pauper"})),
            Some(&ca),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let token = ch["token"].as_str().unwrap();
        let (_, _, got) = call(&app, "GET", &format!("/api/challenges/{token}"), None, None).await;
        assert_eq!(got["from"], "friend1");
        let (s, _, accepted) = call(
            &app,
            "POST",
            &format!("/api/challenges/{token}/accept"),
            Some(json!({})),
            Some(&cb),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(accepted["accepted"], true);
    }

    #[tokio::test]
    async fn cards_api_is_free_ungated_and_searchable() {
        let app = app();
        let (status, _, cards) = call(&app, "GET", "/api/cards", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cards["free"], true);
        let list = cards["cards"].as_array().unwrap();
        assert!(!list.is_empty());
        assert!(list.iter().all(|c| c["free"] == true));
        let (_, _, h) = call(
            &app,
            "GET",
            "/api/premade-decks?format_id=heirloom",
            None,
            None,
        )
        .await;
        assert!(h["decks"].as_array().unwrap().len() >= 9);
        let (status, _, rules) = call(&app, "GET", "/api/heirloom", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rules["caps"]["usd"], 1.0);
        assert_eq!(rules["engine_price_enforcement"], false);
        assert!(!rules["legal_cards"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn quick_match_prefers_waiting_then_house_and_honours_exclusions() {
        let app = app();
        let (status, _, joined) = call(
            &app,
            "POST",
            "/api/queue/join",
            Some(json!({"format_id": "pauper", "only_face_no_ub": false, "guest_id": "qmwait01"})),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(joined["status"], "waiting");
        let (_, _, quick) = call(&app, "GET", "/api/quick-match", None, None).await;
        assert_eq!(quick["recommended"]["format_id"], "pauper");
        assert!(quick["recommended"]["waiting"].as_i64().unwrap() >= 1);
        let (_, _, house) = call(&app, "GET", "/api/quick-match?exclude=pauper", None, None).await;
        assert_eq!(house["recommended"]["format_id"], "heirloom");
        assert_eq!(house["recommended"]["reason"], "House favourite");
        let (status, _, none) = call(
            &app,
            "GET",
            "/api/quick-match?exclude=heirloom,pauper,premodern,pre-modern,classic-pauper",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(none["error"].as_str().unwrap().contains("no ready formats"));
    }

    #[tokio::test]
    async fn enjoyment_weights_winner_and_loser_equally_and_dedupes() {
        let app = app();
        let (_, _, before) =
            call(&app, "GET", "/api/enjoyment?format_id=heirloom", None, None).await;
        assert_eq!(before["votes"], 0);
        assert!((before["rotation_multiplier"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        // Winner: Yes. Loser: No. Combined should be exactly 0.5 before smoothing.
        for (result, answer, guest) in [
            ("win", "yes", "voter-win-1"),
            ("loss", "no", "voter-loss-1"),
            ("loss", "no", "voter-loss-1"),
        ] {
            let cookie = format!("site_vid={guest}");
            let (s, _, _) = call(
                &app,
                "POST",
                "/api/enjoyment",
                Some(json!({
                    "format_id": "heirloom",
                    "match_id": "match-1",
                    "result": result,
                    "answer": answer,
                })),
                Some(&cookie),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
        }
        let (_, _, after) =
            call(&app, "GET", "/api/enjoyment?format_id=heirloom", None, None).await;
        assert_eq!(after["votes"], 2);
        assert_eq!(after["winner_votes"], 1);
        assert_eq!(after["loser_votes"], 1);
        assert!((after["combined"].as_f64().unwrap() - 0.5).abs() < 1e-9);
        assert!((after["rotation_multiplier"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        let (s, _, bad) = call(
            &app,
            "POST",
            "/api/enjoyment",
            Some(
                json!({"format_id": "heirloom", "match_id": "m", "result": "win", "answer": "10"}),
            ),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(bad["error"].as_str().unwrap().contains("answer"));
    }
}
