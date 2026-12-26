use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::{require_origin, require_session, AuthError};
use crate::config::{EconomyPool, PoolCard};
use crate::db::{db, insert_ledger};
use crate::AppState;

pub const PACK_POINTS_PER_PACK: u32 = 4;
pub const MATCH_PACK_DAILY_CAP: u32 = 2;
pub const QUEST_POINTS_EACH: u32 = 1;
pub const ALL_QUESTS_BONUS: u32 = 1;
pub const PACK_SPEC: (u32, u32, u32) = (6, 3, 1);
pub const MYTHIC_PER_MILLE: u32 = 125;
pub const WILDCARD_PITY: (u32, u32, u32) = (3, 6, 24); // uncommon, rare, mythic
pub const WEEKLY_MATCH_PACKS: &[(u32, u32)] = &[(4, 1), (8, 1), (12, 1)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterKind {
    Matches,
    SpellsCast,
    CreaturesAttacked,
    DamageDealt,
}

#[derive(Debug, Clone, Copy)]
pub struct QuestDef {
    pub id: &'static str,
    pub target: u32,
    pub counter: CounterKind,
}

pub const QUESTS: &[QuestDef] = &[
    QuestDef {
        id: "play_matches_1",
        target: 1,
        counter: CounterKind::Matches,
    },
    QuestDef {
        id: "play_matches_3",
        target: 3,
        counter: CounterKind::Matches,
    },
    QuestDef {
        id: "cast_spells_10",
        target: 10,
        counter: CounterKind::SpellsCast,
    },
    QuestDef {
        id: "attack_creatures_10",
        target: 10,
        counter: CounterKind::CreaturesAttacked,
    },
    QuestDef {
        id: "deal_damage_15",
        target: 15,
        counter: CounterKind::DamageDealt,
    },
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestView {
    pub slot: u32,
    pub quest_id: String,
    pub target: u32,
    pub counter: String,
    pub progress: u32,
    pub claimed: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MatchCounts {
    #[serde(default)]
    pub matches: Option<u32>,
    #[serde(default)]
    pub spells_cast: Option<u32>,
    #[serde(default)]
    pub creatures_attacked: Option<u32>,
    #[serde(default)]
    pub damage_dealt: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PacksMinted {
    pub set_code: String,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Award {
    pub duplicate: bool,
    pub pack_points_awarded: u32,
    pub quest_points: u32,
    pub packs_minted: Vec<PacksMinted>,
    pub quests: Vec<QuestView>,
    pub pack_points_total: u32,
    pub weekly_packs: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenResult {
    pub set_code: String,
    pub cards: Vec<OpenedCard>,
    pub wildcards: Vec<WildcardGrant>,
    pub remaining_packs: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenedCard {
    pub name: String,
    pub rarity: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WildcardGrant {
    pub rarity: String,
    pub count: u32,
}

// ---------- time helpers (UTC, no chrono dependency) ----------

pub fn now_ms(state: &AppState) -> i64 {
    state.clock.now_ms()
}

/// Days since Unix epoch → (year, month, day) using Howard Hinnant's civil algorithm.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

pub fn day_string(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn week_index(ms: i64) -> u64 {
    format_catalog::week_index_from_unix((ms.max(0) as u64) / 1000)
}

pub fn day_start_ms(ms: i64) -> i64 {
    ms.div_euclid(86_400_000) * 86_400_000
}

pub fn week_start_ms(ms: i64) -> i64 {
    let w = week_index(ms) as i64;
    (w * 604_800 - 3 * 86_400) * 1000
}

// ---------- deterministic tiny RNG for pack/quest draws ----------

pub fn hash_parts(parts: &[&str]) -> u64 {
    format_catalog::stable_hash(parts)
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e3779b97f4a7c15 } else { seed })
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

// ---------- welcome grant ----------

pub fn grant_welcome(
    conn: &Connection,
    user_id: i64,
    pool: &EconomyPool,
    now: i64,
) -> rusqlite::Result<()> {
    // Idempotent: the ledger marker is written in the same transaction.
    let already: Option<i64> = conn
        .query_row(
            "SELECT id FROM ledger WHERE user_id = ?1 AND kind = 'welcome' LIMIT 1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?;
    if already.is_some() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO economy_counters (user_id, matches_total, pack_points, packs_minted, created_at) VALUES (?1, 0, 0, 0, ?2)",
        params![user_id, now],
    )?;
    // Starter cards: playsets of 24 commons + 12 uncommons from the pool.
    let mut commons: Vec<&PoolCard> = Vec::new();
    let mut uncommons: Vec<&PoolCard> = Vec::new();
    for set in pool.sets.values() {
        for c in &set.cards {
            if c.rarity == "common" && !commons.iter().any(|x| x.name == c.name) {
                commons.push(c);
            } else if c.rarity == "uncommon" && !uncommons.iter().any(|x| x.name == c.name) {
                uncommons.push(c);
            }
        }
    }
    commons.sort_by(|a, b| a.name.cmp(&b.name));
    uncommons.sort_by(|a, b| a.name.cmp(&b.name));
    for c in commons.iter().take(24).chain(uncommons.iter().take(12)) {
        conn.execute(
            "INSERT OR IGNORE INTO collections (user_id, card_name, rarity, copies) VALUES (?1, ?2, ?3, 4)",
            params![user_id, c.name, c.rarity],
        )?;
    }
    for rarity in ["common", "uncommon", "rare", "mythic"] {
        let n = match rarity {
            "common" => 4,
            "uncommon" => 2,
            "rare" => 1,
            _ => 0,
        };
        if n > 0 {
            conn.execute(
                "INSERT INTO wildcards (user_id, rarity, count) VALUES (?1, ?2, ?3)
                 ON CONFLICT(user_id, rarity) DO UPDATE SET count = count + excluded.count",
                params![user_id, rarity, n],
            )?;
        }
    }
    // Three welcome packs: one per set, round-robin if fewer/more sets.
    for code in pool.set_codes() {
        conn.execute(
            "INSERT INTO packs (user_id, set_code, count) VALUES (?1, ?2, 1)
             ON CONFLICT(user_id, set_code) DO UPDATE SET count = count + 1",
            params![user_id, code],
        )?;
    }
    insert_ledger(
        conn,
        user_id,
        "welcome",
        &json!({"starter_cards": 36, "packs": 3}).to_string(),
        now,
    )?;
    Ok(())
}

// ---------- quests ----------

pub fn choose_quests(user_id: i64, day: &str) -> Vec<QuestDef> {
    let seed = hash_parts(&[&user_id.to_string(), day, "quests"]);
    let mut rng = Rng::new(seed);
    let mut idx: Vec<usize> = (0..QUESTS.len()).collect();
    // Fisher-Yates with our deterministic RNG.
    for i in (1..idx.len()).rev() {
        let j = (rng.next() as usize) % (i + 1);
        idx.swap(i, j);
    }
    idx.into_iter().take(3).map(|i| QUESTS[i]).collect()
}

fn counter_name(kind: CounterKind) -> &'static str {
    match kind {
        CounterKind::Matches => "matches",
        CounterKind::SpellsCast => "spells_cast",
        CounterKind::CreaturesAttacked => "creatures_attacked",
        CounterKind::DamageDealt => "damage_dealt",
    }
}

fn quest_def(id: &str) -> Option<QuestDef> {
    QUESTS.iter().find(|q| q.id == id).copied()
}

pub fn ensure_quests(
    conn: &Connection,
    user_id: i64,
    day: &str,
) -> rusqlite::Result<Vec<QuestView>> {
    let picked = choose_quests(user_id, day);
    for (slot, q) in picked.iter().enumerate() {
        conn.execute(
            "INSERT OR IGNORE INTO quest_progress (user_id, day, slot, quest_id, progress, claimed) VALUES (?1, ?2, ?3, ?4, 0, 0)",
            params![user_id, day, slot as i64, q.id],
        )?;
    }
    let mut stmt = conn.prepare(
        "SELECT slot, quest_id, progress, claimed FROM quest_progress WHERE user_id = ?1 AND day = ?2 ORDER BY slot",
    )?;
    let rows = stmt.query_map(params![user_id, day], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (slot, quest_id, progress, claimed) = row?;
        let Some(def) = quest_def(&quest_id) else {
            continue;
        };
        out.push(QuestView {
            slot: slot as u32,
            quest_id,
            target: def.target,
            counter: counter_name(def.counter).to_string(),
            progress: progress.clamp(0, def.target as i64) as u32,
            claimed: claimed != 0,
        });
    }
    Ok(out)
}

// ---------- packs ----------

fn get_copies(conn: &Connection, user_id: i64, name: &str) -> rusqlite::Result<u32> {
    let copies: Option<i64> = conn
        .query_row(
            "SELECT copies FROM collections WHERE user_id = ?1 AND card_name = ?2",
            params![user_id, name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(copies.unwrap_or(0).clamp(0, 4) as u32)
}

fn add_copy(conn: &Connection, user_id: i64, name: &str, rarity: &str) -> rusqlite::Result<u32> {
    let cur = get_copies(conn, user_id, name)?;
    if cur >= 4 {
        return Ok(cur);
    }
    conn.execute(
        "INSERT INTO collections (user_id, card_name, rarity, copies) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id, card_name) DO UPDATE SET copies = excluded.copies",
        params![user_id, name, rarity, (cur + 1) as i64],
    )?;
    Ok(cur + 1)
}

fn add_wildcard(conn: &Connection, user_id: i64, rarity: &str, count: u32) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO wildcards (user_id, rarity, count) VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id, rarity) DO UPDATE SET count = count + excluded.count",
        params![user_id, rarity, count as i64],
    )?;
    Ok(())
}

fn roll_slot(
    conn: &Connection,
    user_id: i64,
    candidates: &[&PoolCard],
    rarity: &str,
    rng: &mut Rng,
) -> rusqlite::Result<(Option<OpenedCard>, Option<WildcardGrant>)> {
    let mut missing: Vec<&PoolCard> = Vec::new();
    for c in candidates {
        if get_copies(conn, user_id, &c.name)? < 4 {
            missing.push(c);
        }
    }
    if missing.is_empty() {
        add_wildcard(conn, user_id, rarity, 1)?;
        return Ok((
            None,
            Some(WildcardGrant {
                rarity: rarity.to_string(),
                count: 1,
            }),
        ));
    }
    let pick = missing[(rng.next() as usize) % missing.len()];
    add_copy(conn, user_id, &pick.name, &pick.rarity)?;
    Ok((
        Some(OpenedCard {
            name: pick.name.clone(),
            rarity: pick.rarity.clone(),
        }),
        None,
    ))
}

pub fn open_pack_with_seed(
    conn: &Connection,
    pool: &EconomyPool,
    user_id: i64,
    set_code: &str,
    seed_hex: &str,
    now: i64,
) -> Result<OpenResult, String> {
    let by_rarity = pool
        .pool_for(set_code)
        .ok_or_else(|| "unknown pack set".to_string())?;
    let count: Option<i64> = conn
        .query_row(
            "SELECT count FROM packs WHERE user_id = ?1 AND set_code = ?2",
            params![user_id, set_code],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if count.unwrap_or(0) <= 0 {
        return Err("no packs of that set to open".into());
    }
    let seed = u64::from_str_radix(seed_hex.get(0..16).unwrap_or(seed_hex), 16)
        .unwrap_or(0x1234_5678_9abc_def0);
    let mut rng = Rng::new(seed);
    let empty: Vec<&PoolCard> = Vec::new();
    let commons = by_rarity.get("common").unwrap_or(&empty);
    let uncommons = by_rarity.get("uncommon").unwrap_or(&empty);
    let rares = by_rarity.get("rare").unwrap_or(&empty);
    let mythics = by_rarity.get("mythic").unwrap_or(&empty);

    let mut cards = Vec::new();
    let mut wildcards: BTreeMap<String, u32> = BTreeMap::new();
    let mut record_wild = |w: Option<WildcardGrant>| {
        if let Some(w) = w {
            *wildcards.entry(w.rarity).or_default() += w.count;
        }
    };
    for _ in 0..PACK_SPEC.0 {
        let (c, w) =
            roll_slot(conn, user_id, commons, "common", &mut rng).map_err(|e| e.to_string())?;
        cards.extend(c);
        record_wild(w);
    }
    for _ in 0..PACK_SPEC.1 {
        let (c, w) =
            roll_slot(conn, user_id, uncommons, "uncommon", &mut rng).map_err(|e| e.to_string())?;
        cards.extend(c);
        record_wild(w);
    }
    for _ in 0..PACK_SPEC.2 {
        let roll = rng.next() % 1000;
        let (rarity, pool_slice) = if (roll as u32) < MYTHIC_PER_MILLE && !mythics.is_empty() {
            ("mythic", mythics)
        } else {
            ("rare", rares)
        };
        let (c, w) =
            roll_slot(conn, user_id, pool_slice, rarity, &mut rng).map_err(|e| e.to_string())?;
        cards.extend(c);
        record_wild(w);
    }

    // Pity wildcards on pack count n (1-based).
    let prior: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pack_openings WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let n = prior + 1;
    let mut pity: Vec<WildcardGrant> = Vec::new();
    if n as u32 % WILDCARD_PITY.0 == 0 {
        pity.push(WildcardGrant {
            rarity: "uncommon".into(),
            count: 1,
        });
    }
    if n as u32 % WILDCARD_PITY.1 == 0 {
        pity.push(WildcardGrant {
            rarity: "rare".into(),
            count: 1,
        });
    }
    if n as u32 % WILDCARD_PITY.2 == 0 {
        pity.push(WildcardGrant {
            rarity: "mythic".into(),
            count: 1,
        });
    }
    for w in &pity {
        add_wildcard(conn, user_id, &w.rarity, w.count).map_err(|e| e.to_string())?;
        *wildcards.entry(w.rarity.clone()).or_default() += w.count;
    }
    let wildcards_vec: Vec<WildcardGrant> = wildcards
        .into_iter()
        .map(|(rarity, count)| WildcardGrant { rarity, count })
        .collect();

    conn.execute(
        "UPDATE packs SET count = count - 1 WHERE user_id = ?1 AND set_code = ?2",
        params![user_id, set_code],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO pack_openings (user_id, set_code, opened_at, cards_json, wildcards_json) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            user_id,
            set_code,
            now,
            serde_json::to_string(&cards).map_err(|e| e.to_string())?,
            serde_json::to_string(&wildcards_vec).map_err(|e| e.to_string())?
        ],
    )
    .map_err(|e| e.to_string())?;
    insert_ledger(
        conn,
        user_id,
        "pack_open",
        &json!({"set_code": set_code, "cards": cards.len()}).to_string(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let remaining: i64 = conn
        .query_row(
            "SELECT count FROM packs WHERE user_id = ?1 AND set_code = ?2",
            params![user_id, set_code],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(OpenResult {
        set_code: set_code.to_string(),
        cards,
        wildcards: wildcards_vec,
        remaining_packs: remaining.max(0) as u32,
    })
}

// ---------- match reports / rewards ----------

fn quests_completed_points(
    conn: &Connection,
    user_id: i64,
    day: &str,
    quests: &mut [QuestView],
    now: i64,
) -> rusqlite::Result<u32> {
    let mut points = 0u32;
    for q in quests.iter_mut() {
        if !q.claimed && q.progress >= q.target {
            q.claimed = true;
            conn.execute(
                "UPDATE quest_progress SET claimed = 1 WHERE user_id = ?1 AND day = ?2 AND slot = ?3",
                params![user_id, day, q.slot as i64],
            )?;
            points += QUEST_POINTS_EACH;
            conn.execute(
                "INSERT INTO ledger (user_id, kind, detail_json, created_at) VALUES (?1, 'quest_complete', ?2, ?3)",
                params![user_id, json!({"quest_id": q.quest_id, "day": day}).to_string(), now],
            )?;
        }
    }
    if quests.iter().all(|q| q.claimed) {
        let bonus_marker = format!("quest_bonus_{day}");
        let exists: Option<i64> = conn
            .query_row(
                "SELECT id FROM ledger WHERE user_id = ?1 AND kind = ?2 LIMIT 1",
                params![user_id, bonus_marker],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            points += ALL_QUESTS_BONUS;
            conn.execute(
                "INSERT INTO ledger (user_id, kind, detail_json, created_at) VALUES (?1, ?2, '{}', ?3)",
                params![user_id, bonus_marker, now],
            )?;
        }
    }
    Ok(points)
}

pub fn apply_match_report(
    conn: &Connection,
    pool: &EconomyPool,
    user_id: i64,
    match_id: &str,
    format_id: &str,
    mode: &str,
    result: &str,
    counts: &MatchCounts,
    now: i64,
) -> Result<Award, String> {
    let match_id = match_id.trim();
    if match_id.is_empty() || match_id.len() > 64 || match_id.chars().any(|c| c.is_control()) {
        return Err("match_id must be 1–64 visible characters".into());
    }
    if !matches!(mode, "ranked" | "casual" | "ai") {
        return Err("mode must be ranked, casual or ai".into());
    }
    if !matches!(result, "win" | "loss" | "draw" | "complete") {
        return Err("result must be win, loss, draw or complete".into());
    }
    let day = day_string(now);
    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO match_reports (user_id, match_id, format_id, mode, result, counts_json, reported_at, pack_points)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![user_id, match_id, format_id, mode, result, serde_json::to_string(counts).unwrap_or_else(|_| "{}".into()), now],
        )
        .map_err(|e| e.to_string())?;
    let mut quests = ensure_quests(conn, user_id, &day).map_err(|e| e.to_string())?;
    if inserted == 0 {
        let pts: i64 = conn
            .query_row(
                "SELECT pack_points FROM economy_counters WHERE user_id = ?1",
                params![user_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        return Ok(Award {
            duplicate: true,
            pack_points_awarded: 0,
            quest_points: 0,
            packs_minted: Vec::new(),
            quests,
            pack_points_total: pts.max(0) as u32,
            weekly_packs: 0,
        });
    }

    let is_ai = mode == "ai";
    let inc_matches = counts.matches.unwrap_or(1).min(1) as u32;
    let inc_spells = if is_ai {
        0
    } else {
        counts.spells_cast.unwrap_or(0).min(20)
    };
    let inc_creatures = if is_ai {
        0
    } else {
        counts.creatures_attacked.unwrap_or(0).min(20)
    };
    let inc_damage = if is_ai {
        0
    } else {
        counts.damage_dealt.unwrap_or(0).min(30)
    };

    for q in quests.iter_mut() {
        let inc = match quest_def(&q.quest_id).map(|d| d.counter) {
            Some(CounterKind::Matches) => inc_matches,
            Some(CounterKind::SpellsCast) => inc_spells,
            Some(CounterKind::CreaturesAttacked) => inc_creatures,
            Some(CounterKind::DamageDealt) => inc_damage,
            None => 0,
        };
        if inc > 0 && !q.claimed {
            let new_progress = (q.progress + inc).min(q.target);
            q.progress = new_progress;
            conn.execute(
                "UPDATE quest_progress SET progress = ?1 WHERE user_id = ?2 AND day = ?3 AND slot = ?4",
                params![new_progress as i64, user_id, &day, q.slot as i64],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    let quest_points = quests_completed_points(conn, user_id, &day, &mut quests, now)
        .map_err(|e| e.to_string())?;

    conn.execute(
        "INSERT INTO economy_counters (user_id, matches_total, pack_points, packs_minted, created_at) VALUES (?1, 1, 0, 0, ?2)
         ON CONFLICT(user_id) DO UPDATE SET matches_total = matches_total + 1",
        params![user_id, now],
    )
    .map_err(|e| e.to_string())?;

    // Daily cap on match-earned pack points (AI earns none).
    let cap_points = MATCH_PACK_DAILY_CAP * PACK_POINTS_PER_PACK;
    let day_start = day_start_ms(now);
    let already_points: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(pack_points), 0) FROM match_reports
             WHERE user_id = ?1 AND reported_at >= ?2 AND mode != 'ai' AND match_id != ?3",
            params![user_id, day_start, match_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let match_points = if is_ai {
        0
    } else {
        (cap_points as i64 - already_points).clamp(0, 1) as u32
    };
    if match_points > 0 {
        conn.execute(
            "UPDATE match_reports SET pack_points = ?1 WHERE user_id = ?2 AND match_id = ?3",
            params![match_points as i64, user_id, match_id],
        )
        .map_err(|e| e.to_string())?;
    }

    let mut total_points: i64 = conn
        .query_row(
            "SELECT pack_points FROM economy_counters WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);
    total_points += quest_points as i64 + match_points as i64;
    let minted_before: i64 = conn
        .query_row(
            "SELECT packs_minted FROM economy_counters WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);
    let sets = pool.set_codes();
    let mut packs_minted: Vec<PacksMinted> = Vec::new();
    let mut minted_now: i64 = 0;
    while total_points >= PACK_POINTS_PER_PACK as i64 && !sets.is_empty() {
        total_points -= PACK_POINTS_PER_PACK as i64;
        let idx = (minted_before + minted_now) as usize % sets.len();
        let set = &sets[idx];
        conn.execute(
            "INSERT INTO packs (user_id, set_code, count) VALUES (?1, ?2, 1)
             ON CONFLICT(user_id, set_code) DO UPDATE SET count = count + 1",
            params![user_id, set],
        )
        .map_err(|e| e.to_string())?;
        minted_now += 1;
        if let Some(last) = packs_minted.last_mut().filter(|p| &p.set_code == set) {
            last.count += 1;
        } else {
            packs_minted.push(PacksMinted {
                set_code: set.clone(),
                count: 1,
            });
        }
    }
    conn.execute(
        "UPDATE economy_counters SET pack_points = ?1, packs_minted = packs_minted + ?2 WHERE user_id = ?3",
        params![total_points, minted_now, user_id],
    )
    .map_err(|e| e.to_string())?;
    for m in &packs_minted {
        insert_ledger(
            conn,
            user_id,
            "pack_minted",
            &json!({"set_code": m.set_code, "count": m.count, "source": "matches_quests"})
                .to_string(),
            now,
        )
        .map_err(|e| e.to_string())?;
    }

    // Weekly human-match packs with idempotent ledger markers.
    let wstart = week_start_ms(now);
    let weekly_matches: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM match_reports WHERE user_id = ?1 AND reported_at >= ?2 AND mode != 'ai'",
            params![user_id, wstart],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let mut weekly_packs = 0u32;
    let week_marker = format_catalog::week_index_from_unix((now.max(0) as u64) / 1000);
    for (threshold, packs) in WEEKLY_MATCH_PACKS {
        if weekly_matches >= *threshold as i64 {
            let kind = format!("weekly_matches_{week_marker}_{threshold}");
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT id FROM ledger WHERE user_id = ?1 AND kind = ?2 LIMIT 1",
                    params![user_id, kind],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if exists.is_none() && !sets.is_empty() {
                let set = &sets[(weekly_packs as usize) % sets.len()];
                for _ in 0..*packs {
                    conn.execute(
                        "INSERT INTO packs (user_id, set_code, count) VALUES (?1, ?2, 1)
                         ON CONFLICT(user_id, set_code) DO UPDATE SET count = count + 1",
                        params![user_id, set],
                    )
                    .map_err(|e| e.to_string())?;
                    weekly_packs += 1;
                }
                insert_ledger(
                    conn,
                    user_id,
                    &kind,
                    &json!({"threshold": threshold, "packs": packs}).to_string(),
                    now,
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }

    insert_ledger(
        conn,
        user_id,
        "match_report",
        &json!({"match_id": match_id, "format_id": format_id, "mode": mode, "result": result, "pack_points": match_points, "quest_points": quest_points}).to_string(),
        now,
    )
    .map_err(|e| e.to_string())?;

    Ok(Award {
        duplicate: false,
        pack_points_awarded: match_points,
        quest_points,
        packs_minted,
        quests,
        pack_points_total: total_points.max(0) as u32,
        weekly_packs,
    })
}

pub fn craft_card(
    conn: &Connection,
    pool: &EconomyPool,
    user_id: i64,
    card_name: &str,
    now: i64,
) -> Result<(String, u32), String> {
    let Some((_set, card)) = pool.card_by_name(card_name) else {
        return Err("card is not in the site card pool".into());
    };
    if get_copies(conn, user_id, &card.name).map_err(|e| e.to_string())? >= 4 {
        return Err("you already own four copies".into());
    }
    let wc: i64 = conn
        .query_row(
            "SELECT count FROM wildcards WHERE user_id = ?1 AND rarity = ?2",
            params![user_id, &card.rarity],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);
    if wc <= 0 {
        return Err(format!("not enough {} wildcards", card.rarity));
    }
    conn.execute(
        "UPDATE wildcards SET count = count - 1 WHERE user_id = ?1 AND rarity = ?2",
        params![user_id, &card.rarity],
    )
    .map_err(|e| e.to_string())?;
    let copies = add_copy(conn, user_id, &card.name, &card.rarity).map_err(|e| e.to_string())?;
    insert_ledger(
        conn,
        user_id,
        "craft",
        &json!({"card": card.name, "rarity": card.rarity}).to_string(),
        now,
    )
    .map_err(|e| e.to_string())?;
    Ok((card.name.clone(), copies))
}

// ---------- handlers ----------

fn err(status: axum::http::StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

pub async fn economy_summary(State(state): State<AppState>) -> Response {
    let pool = &state.pool;
    let mut rarities: BTreeMap<String, u32> = BTreeMap::new();
    for c in pool.all_cards() {
        *rarities.entry(c.rarity.clone()).or_default() += 1;
    }
    Json(json!({
        "sets": pool.sets.iter().map(|(code, s)| json!({"code": code, "name": s.name, "cards": s.cards.len()})).collect::<Vec<_>>(),
        "cards_by_rarity": rarities,
        "total_cards": pool.all_cards().len(),
        "pack_spec": {"commons": PACK_SPEC.0, "uncommons": PACK_SPEC.1, "rare_or_mythic": PACK_SPEC.2, "mythic_per_mille": MYTHIC_PER_MILLE},
        "pity": {"uncommon_every": WILDCARD_PITY.0, "rare_every": WILDCARD_PITY.1, "mythic_every": WILDCARD_PITY.2},
        "points_per_pack": PACK_POINTS_PER_PACK,
        "match_packs_daily_cap": MATCH_PACK_DAILY_CAP,
        "quest_points_each": QUEST_POINTS_EACH,
        "all_quests_bonus": ALL_QUESTS_BONUS,
        "weekly_match_packs": WEEKLY_MATCH_PACKS,
        "quests": QUESTS.iter().map(|q| json!({"id": q.id, "target": q.target, "counter": counter_name(q.counter)})).collect::<Vec<_>>(),
        "no_real_money": true,
    }))
    .into_response()
}

pub async fn economy_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    let conn = db(&state);
    let now = now_ms(&state);
    let day = day_string(now);
    let packs: Vec<Value> = conn
        .prepare(
            "SELECT set_code, count FROM packs WHERE user_id = ?1 AND count > 0 ORDER BY set_code",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map(params![user.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map(|v| {
            v.into_iter()
                .map(|(code, count)| json!({"set_code": code, "count": count}))
                .collect()
        })
        .unwrap_or_default();
    let mut wildcards = serde_json::Map::new();
    if let Ok(mut stmt) = conn.prepare("SELECT rarity, count FROM wildcards WHERE user_id = ?1") {
        if let Ok(rows) = stmt.query_map(params![user.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        }) {
            for row in rows.flatten() {
                wildcards.insert(row.0, json!(row.1));
            }
        }
    }
    let pack_points: i64 = conn
        .query_row(
            "SELECT pack_points FROM economy_counters WHERE user_id = ?1",
            params![user.id],
            |r| r.get(0),
        )
        .optional()
        .unwrap_or(None)
        .unwrap_or(0);
    let used_today: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(pack_points), 0) FROM match_reports WHERE user_id = ?1 AND reported_at >= ?2 AND mode != 'ai'",
            params![user.id, day_start_ms(now)],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let matches_today: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM match_reports WHERE user_id = ?1 AND reported_at >= ?2",
            params![user.id, day_start_ms(now)],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Json(json!({
        "packs": packs,
        "wildcards": wildcards,
        "pack_points": pack_points,
        "packs_to_next": PACK_POINTS_PER_PACK - (pack_points as u32 % PACK_POINTS_PER_PACK),
        "today": {"match_pack_points_used": used_today, "match_pack_points_cap": MATCH_PACK_DAILY_CAP * PACK_POINTS_PER_PACK, "matches_played": matches_today},
        "day": day,
    }))
    .into_response()
}

pub async fn collection_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    let conn = db(&state);
    let cards: Vec<Value> = conn
        .prepare("SELECT card_name, rarity, copies FROM collections WHERE user_id = ?1 ORDER BY rarity, card_name")
        .and_then(|mut stmt| {
            let rows = stmt.query_map(params![user.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map(|v| v.into_iter().map(|(name, rarity, copies)| json!({"name": name, "rarity": rarity, "copies": copies})).collect())
        .unwrap_or_default();
    let total = state.pool.all_cards().len();
    let owned = cards.len();
    Json(json!({"cards": cards, "owned_unique": owned, "pool_unique": total, "basics_unlimited": true})).into_response()
}

pub async fn quests_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    let now = now_ms(&state);
    let day = day_string(now);
    let conn = db(&state);
    let quests = ensure_quests(&conn, user.id, &day).unwrap_or_default();
    Json(json!({"day": day, "quests": quests})).into_response()
}

pub async fn open_pack(
    State(state): State<AppState>,
    Path(set_code): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    let now = now_ms(&state);
    let mut seed = [0u8; 16];
    rand::rng().fill_bytes(&mut seed);
    let seed_hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    let conn = db(&state);
    match open_pack_with_seed(&conn, &state.pool, user.id, &set_code, &seed_hex, now) {
        Ok(res) => Json(res).into_response(),
        Err(e) => err(axum::http::StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize)]
pub struct CraftBody {
    pub card_name: String,
}

pub async fn craft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CraftBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    let now = now_ms(&state);
    let conn = db(&state);
    match craft_card(&conn, &state.pool, user.id, &body.card_name, now) {
        Ok((name, copies)) => Json(json!({"card_name": name, "copies": copies})).into_response(),
        Err(e) => err(axum::http::StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize)]
pub struct MatchReportBody {
    pub match_id: String,
    pub format_id: String,
    pub mode: String,
    pub result: String,
    #[serde(default)]
    pub counts: MatchCounts,
}

pub async fn report_match(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MatchReportBody>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let Ok(user) = require_session(&state, &headers) else {
        return err(axum::http::StatusCode::UNAUTHORIZED, "not signed in");
    };
    if state.catalog.format(&body.format_id).is_none() {
        return err(axum::http::StatusCode::BAD_REQUEST, "unknown format");
    }
    let now = now_ms(&state);
    let conn = db(&state);
    match apply_match_report(
        &conn,
        &state.pool,
        user.id,
        &body.match_id,
        &body.format_id,
        &body.mode,
        &body.result,
        &body.counts,
        now,
    ) {
        Ok(award) => Json(award).into_response(),
        Err(e) => err(axum::http::StatusCode::BAD_REQUEST, &e),
    }
}

// Compile check that AuthError stays constructible if handlers grow a guard.
#[allow(dead_code)]
fn _auth_err() -> AuthError {
    AuthError(axum::http::StatusCode::FORBIDDEN, "refused")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Connection, EconomyPool) {
        let conn = crate::db::open_memory().unwrap();
        conn.execute("INSERT INTO users (id, handle, display_name, password_hash, created_at) VALUES (1, 'alice', 'Alice', 'x', 0)", []).unwrap();
        let pool = EconomyPool::load().unwrap();
        (conn, pool)
    }

    #[test]
    fn civil_dates_and_days_are_stable() {
        // 2026-12-25 12:00 UTC
        assert_eq!(day_string(1_798_200_000_000), "2026-12-25");
        assert_eq!(day_string(0), "1970-01-01");
        assert_eq!(day_start_ms(1_798_200_000_000), 1_798_156_800_000);
    }

    #[test]
    fn welcome_grant_is_idempotent() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        let c1: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM collections WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let p1: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(count),0) FROM packs WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        grant_welcome(&conn, 1, &pool, now).unwrap();
        let c2: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM collections WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let p2: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(count),0) FROM packs WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c1, 36);
        assert_eq!(c2, 36);
        assert_eq!(p1, p2);
        assert_eq!(p1, 3);
    }

    #[test]
    fn pack_opening_respects_duplicate_protection_and_pity() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        // Give the user plenty of packs.
        conn.execute(
            "UPDATE packs SET count = 30 WHERE user_id = 1 AND set_code = 'FRA'",
            [],
        )
        .unwrap();
        let mut total_cards = 0;
        let mut wildcards_seen = 0;
        for i in 0..3 {
            let seed = format!("{:032x}", 0xabcdu64 + i);
            let res =
                open_pack_with_seed(&conn, &pool, 1, "FRA", &seed, now + i as i64 * 1000).unwrap();
            total_cards += res.cards.len();
            for w in &res.wildcards {
                wildcards_seen += w.count;
            }
            for c in &res.cards {
                let copies: i64 = conn
                    .query_row(
                        "SELECT copies FROM collections WHERE user_id = 1 AND card_name = ?1",
                        params![c.name],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(copies <= 4, "opened a fifth copy of {}", c.name);
            }
        }
        assert!(total_cards <= 30 && total_cards >= 18);
        // 3rd pack opened triggers the uncommon pity wildcard.
        assert!(
            wildcards_seen >= 1,
            "expected at least one wildcard from pity or fallback"
        );
        let wild_after: i64 = conn
            .query_row(
                "SELECT count FROM wildcards WHERE user_id = 1 AND rarity = 'uncommon'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            wild_after >= 3,
            "uncommon wildcard started at 2, pity adds at pack 3 (got {wild_after})"
        );
    }

    #[test]
    fn pack_open_rolls_back_nothing_when_no_packs() {
        let (conn, pool) = setup();
        grant_welcome(&conn, 1, &pool, 0).unwrap();
        conn.execute("DELETE FROM packs WHERE user_id = 1", [])
            .unwrap();
        assert!(open_pack_with_seed(
            &conn,
            &pool,
            1,
            "FRA",
            "00000000000000000000000000000001",
            0
        )
        .is_err());
    }

    #[test]
    fn quests_are_three_distinct_and_deterministic() {
        let (conn, _pool) = setup();
        let day = "2026-12-25";
        let a = ensure_quests(&conn, 1, day).unwrap();
        let b = ensure_quests(&conn, 1, day).unwrap();
        assert_eq!(a.len(), 3);
        assert_eq!(a, b);
        let ids: std::collections::BTreeSet<_> = a.iter().map(|q| q.quest_id.clone()).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn match_rewards_are_play_based_and_duplicate_safe() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        let before_packs: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(count),0) FROM packs WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // Four human losses -> 4 points -> 1 pack, independent of result.
        let mut last = None;
        for i in 0..4 {
            let award = apply_match_report(
                &conn,
                &pool,
                1,
                &format!("m{i}"),
                "standard",
                "casual",
                "loss",
                &MatchCounts {
                    matches: Some(1),
                    spells_cast: Some(12),
                    creatures_attacked: Some(6),
                    damage_dealt: Some(10),
                },
                now + i * 1000,
            )
            .unwrap();
            last = Some(award);
        }
        let award = last.unwrap();
        assert!(!award.duplicate);
        let after_packs: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(count),0) FROM packs WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            after_packs >= before_packs + 1,
            "4 match points should mint a pack (quests may add more)"
        );
        assert!(award.quests.iter().any(|q| q.claimed || q.progress > 0));
        // Duplicate match_id changes nothing.
        let packs_before_dup = after_packs;
        let dup = apply_match_report(
            &conn,
            &pool,
            1,
            "m0",
            "standard",
            "casual",
            "win",
            &MatchCounts::default(),
            now + 9000,
        )
        .unwrap();
        assert!(dup.duplicate);
        assert_eq!(dup.pack_points_awarded, 0);
        let packs_after_dup: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(count),0) FROM packs WHERE user_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(packs_before_dup, packs_after_dup);
    }

    #[test]
    fn ai_matches_progress_only_match_quests_and_give_no_pack_points() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        let award = apply_match_report(
            &conn,
            &pool,
            1,
            "ai1",
            "standard",
            "ai",
            "win",
            &MatchCounts {
                matches: Some(1),
                spells_cast: Some(20),
                creatures_attacked: Some(20),
                damage_dealt: Some(30),
            },
            now,
        )
        .unwrap();
        assert_eq!(award.pack_points_awarded, 0);
        for q in &award.quests {
            if q.counter != "matches" {
                assert_eq!(q.progress, 0, "AI must not progress {}", q.counter);
            }
        }
    }

    #[test]
    fn daily_cap_limits_match_pack_points() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        // 20 human reports => capped at 8 points (2 packs worth) from matches.
        let mut sum_points = 0;
        for i in 0..20 {
            let a = apply_match_report(
                &conn,
                &pool,
                1,
                &format!("cap{i}"),
                "standard",
                "casual",
                "win",
                &MatchCounts::default(),
                now + i * 100,
            )
            .unwrap();
            sum_points += a.pack_points_awarded;
        }
        assert_eq!(sum_points, MATCH_PACK_DAILY_CAP * PACK_POINTS_PER_PACK);
    }

    #[test]
    fn craft_uses_wildcards_and_caps_at_four() {
        let (conn, pool) = setup();
        let now = 1_798_200_000_000;
        grant_welcome(&conn, 1, &pool, now).unwrap();
        let card = pool
            .all_cards()
            .into_iter()
            .find(|c| c.rarity == "rare")
            .unwrap()
            .name
            .clone();
        // Starter grant already has 1 rare wildcard; craft until capped or out of wildcards.
        let mut crafted = 0;
        for _ in 0..4 {
            match craft_card(&conn, &pool, 1, &card, now) {
                Ok((_, copies)) => {
                    assert!(copies <= 4);
                    crafted += 1;
                }
                Err(e) => {
                    assert!(e.contains("wildcards") || e.contains("four copies"), "{e}");
                    break;
                }
            }
        }
        assert!(crafted >= 1);
    }
}
