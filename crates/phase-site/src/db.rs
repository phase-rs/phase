use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection};

pub type Db = Arc<Mutex<Connection>>;

const MIGRATIONS: &[&str] = &[r#"
    CREATE TABLE IF NOT EXISTS users (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        handle TEXT NOT NULL UNIQUE COLLATE NOCASE,
        display_name TEXT NOT NULL DEFAULT '',
        password_hash TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS sessions (
        token_hash TEXT PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        last_seen_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS interest (
        season INTEGER NOT NULL,
        format_id TEXT NOT NULL,
        voter TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (season, format_id, voter)
    );
    CREATE TABLE IF NOT EXISTS collections (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        card_name TEXT NOT NULL,
        rarity TEXT NOT NULL,
        copies INTEGER NOT NULL CHECK(copies BETWEEN 0 AND 4),
        PRIMARY KEY (user_id, card_name)
    );
    CREATE TABLE IF NOT EXISTS wildcards (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        rarity TEXT NOT NULL,
        count INTEGER NOT NULL DEFAULT 0 CHECK(count >= 0),
        PRIMARY KEY (user_id, rarity)
    );
    CREATE TABLE IF NOT EXISTS packs (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        set_code TEXT NOT NULL,
        count INTEGER NOT NULL DEFAULT 0 CHECK(count >= 0),
        PRIMARY KEY (user_id, set_code)
    );
    CREATE TABLE IF NOT EXISTS pack_openings (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        set_code TEXT NOT NULL,
        opened_at INTEGER NOT NULL,
        cards_json TEXT NOT NULL,
        wildcards_json TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS match_reports (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        match_id TEXT NOT NULL,
        format_id TEXT NOT NULL,
        mode TEXT NOT NULL,
        result TEXT NOT NULL,
        counts_json TEXT NOT NULL DEFAULT '{}',
        reported_at INTEGER NOT NULL,
        pack_points INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (user_id, match_id)
    );
    CREATE TABLE IF NOT EXISTS quest_progress (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        day TEXT NOT NULL,
        slot INTEGER NOT NULL,
        quest_id TEXT NOT NULL,
        progress INTEGER NOT NULL DEFAULT 0,
        claimed INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (user_id, day, slot)
    );
    CREATE TABLE IF NOT EXISTS economy_counters (
        user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        matches_total INTEGER NOT NULL DEFAULT 0,
        pack_points INTEGER NOT NULL DEFAULT 0,
        packs_minted INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ledger (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        detail_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS queue_entries (
        id TEXT PRIMARY KEY,
        user_id INTEGER,
        guest_id TEXT NOT NULL,
        format_id TEXT NOT NULL,
        universes_beyond INTEGER NOT NULL DEFAULT 0,
        deck_json TEXT NOT NULL DEFAULT '{}',
        deck_kind TEXT NOT NULL DEFAULT 'premade',
        premade_id TEXT,
        joined_at_ms INTEGER NOT NULL,
        status TEXT NOT NULL DEFAULT 'waiting',
        match_token TEXT,
        opponent_label TEXT
    );
    CREATE TABLE IF NOT EXISTS ranked_tickets (
        ticket TEXT PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        queue_id TEXT NOT NULL,
        season INTEGER NOT NULL,
        deck_bucket INTEGER NOT NULL DEFAULT 0,
        issued_at_ms INTEGER NOT NULL,
        used INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS ranked_reports (
        ticket TEXT PRIMARY KEY,
        opponent_ticket TEXT NOT NULL,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        result TEXT NOT NULL,
        reported_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ranked_profiles (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        queue_id TEXT NOT NULL,
        season INTEGER NOT NULL,
        mmr INTEGER NOT NULL DEFAULT 1200,
        peak_mmr INTEGER NOT NULL DEFAULT 1200,
        wins INTEGER NOT NULL DEFAULT 0,
        losses INTEGER NOT NULL DEFAULT 0,
        draws INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (user_id, queue_id, season)
    );
    CREATE TABLE IF NOT EXISTS ranked_matches (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        season INTEGER NOT NULL,
        queue_id TEXT NOT NULL,
        pair_key TEXT NOT NULL UNIQUE,
        winner_user_id INTEGER,
        loser_user_id INTEGER,
        draw INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS season_rewards (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        season INTEGER NOT NULL,
        queue_id TEXT NOT NULL,
        tier TEXT NOT NULL,
        packs INTEGER NOT NULL,
        cosmetic TEXT NOT NULL,
        claimable_until_ms INTEGER NOT NULL,
        claimed_at_ms INTEGER,
        PRIMARY KEY (user_id, season, queue_id)
    );
    CREATE TABLE IF NOT EXISTS friendships (
        requester_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        addressee_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        status TEXT NOT NULL DEFAULT 'pending',
        created_at INTEGER NOT NULL,
        PRIMARY KEY (requester_id, addressee_id)
    );
    CREATE TABLE IF NOT EXISTS challenges (
        token TEXT PRIMARY KEY,
        from_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        format_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        accepted_by INTEGER
    );
    CREATE TABLE IF NOT EXISTS enjoyment_votes (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        voter TEXT NOT NULL,
        format_id TEXT NOT NULL,
        match_id TEXT NOT NULL,
        result TEXT NOT NULL,
        answer TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        UNIQUE(format_id, match_id, voter)
    );
    "#];

pub fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init(&conn)?;
    Ok(conn)
}

pub fn open_file(path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    init(&conn)?;
    Ok(conn)
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    for m in MIGRATIONS {
        conn.execute_batch(m)?;
    }
    Ok(())
}

pub fn db(state: &crate::AppState) -> std::sync::MutexGuard<'_, Connection> {
    state.db.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn param_i64(v: Option<i64>) -> rusqlite::types::Value {
    match v {
        Some(n) => rusqlite::types::Value::Integer(n),
        None => rusqlite::types::Value::Null,
    }
}

#[allow(dead_code)]
pub fn table_count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap_or(0)
}

#[allow(dead_code)]
pub fn insert_ledger(
    conn: &Connection,
    user_id: i64,
    kind: &str,
    detail: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO ledger (user_id, kind, detail_json, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![user_id, kind, detail, now_ms],
    )?;
    Ok(())
}
