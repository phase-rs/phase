use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use engine::types::player::PlayerId;
use rusqlite::{params, Connection, OptionalExtension};
use server_core::{
    CurrentTerminalDelivery, FullPersistDisposition, FullPersistSnapshot, FullSessionKey,
    PersistedSession, TerminalBootstrapRequest, TerminalCredential, TerminalDeliveryId,
    TerminalMatchDisplay,
};
use sha2::{Digest, Sha256};
use tracing::{error, info};

/// How the game-session store bounds retention of `game_sessions` rows.
///
/// This is a property of the deployment, not of any individual save call, so it
/// lives on the store and governs both save-time pruning and stale cleanup.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionRetention {
    /// Online server: every `game_code` persists independently. Many games run
    /// concurrently across distinct seats, so a save only upserts its own row.
    Multiplayer,
    /// Single-user desktop instance: at most one solo game exists at a time.
    /// The client tracks a single active-game pointer, so starting a new game
    /// orphans the previous session server-side. Saving a new `game_code`
    /// prunes every other game session, keeping the store bounded to one row
    /// without relying on stale-age pruning of gameplay sessions (which
    /// single-user disables so a suspended game never expires). Terminal
    /// delivery payloads still expire after the shared retention window.
    SingleUser,
}

/// Gameplay session and terminal delivery payload retention window.
pub const PERSISTED_SESSION_MAX_AGE_SECS: u64 = 24 * 60 * 60;

/// SQLite-backed persistence for active game sessions.
///
/// Uses `std::sync::Mutex` to make `Connection` `Send`, since
/// `rusqlite::Connection` is `!Send` (internal `RefCell`).
/// All operations acquire the lock briefly for a single SQL statement.
pub struct GameDb {
    conn: Mutex<Connection>,
    retention: SessionRetention,
    pub(crate) full_saves: crate::full_persistence::Scheduler,
    #[cfg(test)]
    full_save_hook: Mutex<Option<FullSaveHook>>,
    #[cfg(test)]
    full_save_io_hook: Mutex<Option<FullSaveIoHook>>,
    #[cfg(test)]
    terminal_prepare_hook: Mutex<Option<TerminalPrepareHook>>,
    /// How many of the next terminal delivery reads fail, as transient I/O
    /// errors.
    #[cfg(test)]
    failing_delivery_reads: Mutex<usize>,
    /// How many of the next active-session loads fail.
    #[cfg(test)]
    failing_active_loads: Mutex<usize>,
    #[cfg(test)]
    full_currency_entry: Mutex<Option<std::sync::Arc<tokio::sync::Notify>>>,
    /// Run once, by the next active-key read, before it takes the connection.
    #[cfg(test)]
    active_key_read_pause: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// CPU-prepared SQL inputs. The full game snapshot is released before I/O.
pub(crate) struct PreparedFullSave {
    pub(crate) key: FullSessionKey,
    mutation_revision: u64,
    activation_epoch: Option<u64>,
    deck_pools_json: std::sync::Arc<str>,
    json: String,
}

#[cfg(test)]
type FullSaveHook = std::sync::Arc<dyn Fn(&FullPersistSnapshot) + Send + Sync>;

#[cfg(test)]
type FullSaveIoHook = std::sync::Arc<dyn Fn(&FullSessionKey, u64) + Send + Sync>;

/// Runs as a terminal commit begins, before it takes the connection.
#[cfg(test)]
type TerminalPrepareHook = std::sync::Arc<dyn Fn(&FullSessionKey) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatingDelta {
    pub player_key: String,
    pub game_code: String,
    pub opponent_key: String,
    pub won: bool,
    pub rating_before: i32,
    pub rating_after: i32,
    pub rating_delta: i32,
}

/// The tournament pairing a hosted table's Full generation was created for,
/// written with its key: see [`GameDb::create_hosted_full_session_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostedTableOrigin {
    pub tournament_code: String,
    pub pairing_id: lobby_broker::tournament::PairingId,
}

/// One active Full session as startup reads it: the snapshot, and the hosted
/// table origin read in the same statement.
#[derive(Debug)]
pub struct RestorableFullSession {
    pub snapshot: FullPersistSnapshot,
    pub hosted: Option<HostedTableOrigin>,
}

/// Server-private terminal artifact supplied by the future Full finalizer.
/// The pre-terminal tokens are used only during preparation to derive stable
/// recipient credentials; neither raw token nor raw credential reaches SQLite.
#[derive(Debug, Clone)]
pub struct FullTerminalArtifact {
    pub key: FullSessionKey,
    pub terminal_revision: u64,
    pub display: TerminalMatchDisplay,
    pub recipients: Vec<TerminalRecipient>,
}

#[derive(Debug, Clone)]
pub struct TerminalRecipient {
    pub player_id: PlayerId,
    pub pre_terminal_player_token: String,
    pub final_view_json: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareFullTerminalDisposition {
    Prepared,
    AlreadyPrepared,
}

/// Every payload column a retire must null, as one SQL fragment. `session_json`
/// stays in the list because a row an earlier build wrote carries its payload
/// there, and a retire must clear whatever the row actually holds. A future
/// payload column joins them in one edit rather than one per statement.
const CLEAR_PAYLOAD_COLUMNS: &str =
    "session_json = NULL, session_state_json = NULL, deck_pools_json = NULL";

impl GameDb {
    pub fn is_single_user(&self) -> bool {
        self.retention == SessionRetention::SingleUser
    }

    /// Open (or create) the game database at the given path.
    /// Enables WAL mode and creates the schema if needed.
    pub fn open(path: &Path, retention: SessionRetention) -> rusqlite::Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        migrate_game_sessions(&mut conn)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS draft_sessions (
                draft_code TEXT PRIMARY KEY,
                session_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS p2p_draft_backups (
                draft_code TEXT PRIMARY KEY,
                host_peer_id TEXT NOT NULL,
                snapshot_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS player_ratings (
                player_key TEXT PRIMARY KEY,
                rating INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ranked_match_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                player_key TEXT NOT NULL,
                game_code TEXT NOT NULL,
                opponent_key TEXT NOT NULL,
                won INTEGER NOT NULL,
                rating_before INTEGER NOT NULL,
                rating_after INTEGER NOT NULL,
                rating_delta INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_ranked_match_history_player_key
                ON ranked_match_history (player_key);",
        )?;
        info!("Game database opened at {}", path.display());
        Ok(Self {
            conn: Mutex::new(conn),
            retention,
            full_saves: crate::full_persistence::Scheduler::default(),
            #[cfg(test)]
            full_save_hook: Mutex::new(None),
            #[cfg(test)]
            full_save_io_hook: Mutex::new(None),
            #[cfg(test)]
            terminal_prepare_hook: Mutex::new(None),
            #[cfg(test)]
            failing_delivery_reads: Mutex::new(0),
            #[cfg(test)]
            failing_active_loads: Mutex::new(0),
            #[cfg(test)]
            full_currency_entry: Mutex::new(None),
            #[cfg(test)]
            active_key_read_pause: Mutex::new(None),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_full_save_hook(&self, hook: FullSaveHook) {
        *self.full_save_hook.lock().unwrap() = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_full_save_io_hook(&self, hook: FullSaveIoHook) {
        *self.full_save_io_hook.lock().unwrap() = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_terminal_prepare_hook(&self, hook: TerminalPrepareHook) {
        *self.terminal_prepare_hook.lock().unwrap() = Some(hook);
    }

    /// Test pause: the next active-key read runs `pause` before it reads.
    #[cfg(test)]
    pub(crate) fn pause_next_active_key_read(&self, pause: Box<dyn FnOnce() + Send>) {
        *self.active_key_read_pause.lock().unwrap() = Some(pause);
    }

    /// Test fault: the next `count` active-session loads fail.
    #[cfg(test)]
    pub(crate) fn fail_next_active_loads(&self, count: usize) {
        *self.failing_active_loads.lock().unwrap() = count;
    }

    /// Test fault: the next `count` recipient delivery reads fail. Zero
    /// clears the fault.
    #[cfg(test)]
    pub(crate) fn fail_next_delivery_reads(&self, count: usize) {
        *self.failing_delivery_reads.lock().unwrap() = count;
    }

    #[cfg(test)]
    pub(crate) fn set_full_currency_entry(&self, entered: std::sync::Arc<tokio::sync::Notify>) {
        *self.full_currency_entry.lock().unwrap() = Some(entered);
    }

    #[cfg(test)]
    pub(crate) fn hold_connection_for_test(
        &self,
        entered: std::sync::Arc<tokio::sync::Notify>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let _connection = self.conn.lock().unwrap();
        entered.notify_one();
        // Sender teardown unblocks the worker even if the test assertion fails.
        let _ = release.recv();
    }

    /// Test fault: a terminal result already recorded for this Full key with different
    /// content, so every honest `prepare_full_terminal` fails while the key stays
    /// active (the transient shape of a commit failure).
    #[cfg(test)]
    pub(crate) fn plant_terminal_conflict(&self, key: &FullSessionKey) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO terminal_match_results
                (game_code, generation, terminal_revision, artifact_digest, display_json, created_at)
             VALUES (?1, ?2, 0, 'conflicting-digest', '{}', ?3)",
            params![key.game_code, key.generation, now_epoch()],
        )?;
        Ok(())
    }

    /// Undo [`Self::plant_terminal_conflict`]: the fault clears.
    #[cfg(test)]
    pub(crate) fn clear_terminal_conflict(&self, key: &FullSessionKey) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM terminal_match_results WHERE game_code = ?1 AND generation = ?2",
            params![key.game_code, key.generation],
        )?;
        Ok(())
    }

    /// Test fault: the Full key is retired out from under the running game.
    #[cfg(test)]
    pub(crate) fn retire_full_key_for_test(&self, key: &FullSessionKey) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE game_sessions SET retired = 1 WHERE game_code = ?1 AND generation = ?2",
            params![key.game_code, key.generation],
        )?;
        Ok(())
    }

    /// Legacy persistence path retained while Full runtime callers migrate to
    /// generation-fenced snapshots. New lifecycle code must use
    /// [`Self::save_full_session`] instead.
    #[cfg(test)]
    pub(crate) fn save_session(&self, game_code: &str, json: &str) -> rusqlite::Result<()> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO game_sessions
                (game_code, generation, mutation_revision, activation_epoch, retired, session_json, updated_at)
             VALUES (?1, 0, 0, NULL, 0, ?2, ?3)
             ON CONFLICT(game_code) DO UPDATE SET
                session_json = ?2, updated_at = ?3
             WHERE game_sessions.generation = 0 AND game_sessions.retired = 0",
            params![game_code, json, now],
        )?;
        Ok(())
    }

    /// Load all persisted sessions. Returns (game_code, json) pairs.
    #[cfg(test)]
    pub(crate) fn load_all(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT game_code, session_json FROM game_sessions
             WHERE retired = 0 AND session_json IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut results = Vec::new();
        for row in rows {
            match row {
                Ok(pair) => results.push(pair),
                Err(e) => error!("Failed to read persisted session row: {}", e),
            }
        }
        Ok(results)
    }

    /// Legacy destructive removal retained until Full terminal finalization is
    /// routed through retirement tombstones.
    #[cfg(test)]
    pub(crate) fn delete_session(&self, game_code: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM game_sessions WHERE game_code = ?1",
            params![game_code],
        )?;
        Ok(())
    }

    /// Restart the retention window of live sessions that may have gone a long
    /// time without a save. A retired or replaced lifetime is left alone.
    pub fn renew_full_sessions<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a FullSessionKey>,
    ) -> rusqlite::Result<()> {
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for key in keys {
            tx.execute(
                "UPDATE game_sessions SET updated_at = ?1
                 WHERE game_code = ?2 AND generation = ?3 AND retired = 0",
                params![now, key.game_code, key.generation],
            )?;
        }
        tx.commit()
    }

    /// Delete Multiplayer session rows older than `max_age_secs` seconds and
    /// expire recipient final-view payloads for older terminal results in both
    /// retention modes. SingleUser gameplay sessions remain resumable.
    ///
    /// The returned count includes only deleted session rows, not expired
    /// terminal payloads. Terminal result metadata, credentials, delivery IDs,
    /// and acknowledgement state are retained.
    ///
    /// A draft row named in `spared_drafts` is kept however old it is: its
    /// pod's refresh or restore is still being retried, so the row is its
    /// only durable copy.
    pub fn delete_stale(
        &self,
        max_age_secs: u64,
        spared_drafts: &[&str],
    ) -> rusqlite::Result<usize> {
        self.delete_stale_at(now_epoch(), max_age_secs, spared_drafts)
    }

    fn delete_stale_at(
        &self,
        now: u64,
        max_age_secs: u64,
        spared_drafts: &[&str],
    ) -> rusqlite::Result<usize> {
        let spared = serde_json::to_string(spared_drafts)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let cutoff = now.saturating_sub(max_age_secs);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut deleted = 0;
        if self.retention == SessionRetention::Multiplayer {
            deleted += tx.execute(
                "DELETE FROM game_sessions WHERE retired = 0 AND updated_at < ?1",
                params![cutoff],
            )?;
            // A hosted table's origin goes with its generation.
            tx.execute(
                "DELETE FROM hosted_tables WHERE NOT EXISTS (
                     SELECT 1 FROM game_sessions
                     WHERE game_sessions.game_code = hosted_tables.game_code
                       AND game_sessions.generation = hosted_tables.generation
                       AND game_sessions.retired = 0
                 )",
                [],
            )?;
            deleted += tx.execute(
                "DELETE FROM draft_sessions
                 WHERE updated_at < ?1
                   AND draft_code NOT IN (SELECT value FROM json_each(?2))",
                params![cutoff, spared],
            )?;
            deleted += tx.execute(
                "DELETE FROM p2p_draft_backups WHERE updated_at < ?1",
                params![cutoff],
            )?;
        }
        tx.execute(
            "UPDATE terminal_match_delivery
             SET final_view_json = NULL
             WHERE final_view_json IS NOT NULL
               AND EXISTS (
                   SELECT 1 FROM terminal_match_results AS result
                   WHERE result.game_code = terminal_match_delivery.game_code
                     AND result.generation = terminal_match_delivery.generation
                     AND result.created_at < ?1
               )",
            params![cutoff],
        )?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Allocates and durably binds a new Full key to `game_code` before any
    /// caller can publish credentials for that session. The placeholder row is
    /// intentionally snapshot-less; the first mutation save supplies its
    /// authoritative state and revision.
    pub fn create_full_session_key(&self, game_code: &str) -> rusqlite::Result<FullSessionKey> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let key = allocate_full_session_key(&tx, game_code)?;
        tx.commit()?;
        Ok(key)
    }

    /// [`Self::create_full_session_key`] for a hosted tournament table: the
    /// table's origin is written in the same transaction, so every active
    /// generation created for a tournament says so for as long as it is
    /// active. Tournaments live in memory, so after a restart this is what
    /// tells startup the generation must end with no result. The terminal
    /// commit removes it.
    pub fn create_hosted_full_session_key(
        &self,
        game_code: &str,
        origin: &HostedTableOrigin,
    ) -> rusqlite::Result<FullSessionKey> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let key = allocate_full_session_key(&tx, game_code)?;
        tx.execute(
            "INSERT OR REPLACE INTO hosted_tables
                (game_code, generation, tournament_code, pairing_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                key.game_code,
                key.generation,
                origin.tournament_code,
                origin.pairing_id,
                now_epoch()
            ],
        )?;
        tx.commit()?;
        Ok(key)
    }

    /// The durable terminal result of one Full lifetime of `game_code`: the
    /// lifetime `generation` names, or the code's latest terminal when it
    /// names none. Reads no recipient credential: the result's display is the
    /// same for every recipient.
    pub fn full_terminal_display(
        &self,
        game_code: &str,
        generation: Option<u64>,
    ) -> rusqlite::Result<Option<(FullSessionKey, TerminalMatchDisplay)>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT generation, display_json FROM terminal_match_results
                 WHERE game_code = ?1 AND (?2 IS NULL OR generation = ?2)
                 ORDER BY generation DESC LIMIT 1",
                params![game_code, generation],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((generation, display_json)) = row else {
            return Ok(None);
        };
        let display = serde_json::from_str(&display_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        Ok(Some((
            FullSessionKey {
                game_code: game_code.to_string(),
                generation,
            },
            display,
        )))
    }

    /// Returns the exact live key for a game code, never reconstructing a
    /// generation from the code string or from a client payload.
    pub fn load_active_full_key(
        &self,
        game_code: &str,
    ) -> rusqlite::Result<Option<FullSessionKey>> {
        #[cfg(test)]
        {
            let pause = self.active_key_read_pause.lock().unwrap().take();
            if let Some(pause) = pause {
                pause();
            }
        }
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT generation FROM game_sessions WHERE game_code = ?1 AND retired = 0",
            params![game_code],
            |row| {
                Ok(FullSessionKey {
                    game_code: game_code.to_string(),
                    generation: row.get(0)?,
                })
            },
        )
        .optional()
    }

    /// Cheap preflight before capture/serialization. The transactional upsert
    /// remains authoritative if a retirement or newer save races this read.
    pub(crate) fn full_save_currency(
        &self,
        key: &FullSessionKey,
        revision: u64,
        activation_epoch: Option<u64>,
    ) -> rusqlite::Result<FullPersistDisposition> {
        #[cfg(test)]
        if let Some(entered) = self.full_currency_entry.lock().unwrap().clone() {
            entered.notify_one();
        }
        let conn = self.conn.lock().unwrap();
        if !Self::current_activation(&conn, key, activation_epoch)? {
            return Ok(FullPersistDisposition::NotCurrentActivation);
        }
        let retained = conn
            .query_row(
                "SELECT generation, mutation_revision, retired, session_state_json IS NULL
             FROM game_sessions WHERE game_code = ?1",
                params![key.game_code],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, bool>(2)?,
                        row.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        if retained.is_some_and(|(generation, saved, retired, empty)| {
            generation > key.generation
                || (generation == key.generation && (retired || (saved >= revision && !empty)))
        }) {
            Ok(FullPersistDisposition::SupersededOrRetired)
        } else {
            Ok(FullPersistDisposition::Applied)
        }
    }

    fn current_activation(
        conn: &Connection,
        key: &FullSessionKey,
        activation_epoch: Option<u64>,
    ) -> rusqlite::Result<bool> {
        let Some(epoch) = activation_epoch else {
            return Ok(true);
        };
        let active = conn.query_row(
            "SELECT game_code, generation, activation_epoch FROM full_active_session WHERE slot = 1",
            [],
            |row| Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u64>(1)?,
                row.get::<_, u64>(2)?,
            )),
        ).optional()?;
        Ok(active.is_some_and(|(code, generation, active_epoch)| {
            code == key.game_code && generation == key.generation && active_epoch == epoch
        }))
    }

    /// Saves a Full authoritative snapshot only when it is newer than the
    /// retained lifetime. Equal revisions are intentionally no-ops.
    pub fn save_full_session(
        &self,
        snapshot: &FullPersistSnapshot,
    ) -> rusqlite::Result<FullPersistDisposition> {
        let json = self.serialize_full_session(snapshot)?;
        self.save_full_session_parts(
            &snapshot.key,
            snapshot.mutation_revision,
            snapshot.activation_epoch,
            snapshot.deck_pools_json.as_ref(),
            &json,
        )
    }

    pub(crate) fn prepare_full_session_save(
        &self,
        snapshot: FullPersistSnapshot,
    ) -> Result<PreparedFullSave, (FullSessionKey, rusqlite::Error)> {
        let json = match self.serialize_full_session(&snapshot) {
            Ok(json) => json,
            Err(error) => return Err((snapshot.key, error)),
        };
        let FullPersistSnapshot {
            key,
            mutation_revision,
            activation_epoch,
            deck_pools_json,
            ..
        } = snapshot;
        Ok(PreparedFullSave {
            key,
            mutation_revision,
            activation_epoch,
            deck_pools_json,
            json,
        })
    }

    fn serialize_full_session(&self, snapshot: &FullPersistSnapshot) -> rusqlite::Result<String> {
        #[cfg(test)]
        {
            let hook = self.full_save_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(snapshot);
            }
        }
        serde_json::to_string(&snapshot.persisted)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
    }

    /// Performs only the fenced SQL write; callers need no game CPU admission.
    pub(crate) fn save_prepared_full_session(
        &self,
        prepared: &PreparedFullSave,
    ) -> rusqlite::Result<FullPersistDisposition> {
        self.save_full_session_parts(
            &prepared.key,
            prepared.mutation_revision,
            prepared.activation_epoch,
            prepared.deck_pools_json.as_ref(),
            &prepared.json,
        )
    }

    fn save_full_session_parts(
        &self,
        key: &FullSessionKey,
        mutation_revision: u64,
        activation_epoch: Option<u64>,
        deck_pools_json: &str,
        json: &str,
    ) -> rusqlite::Result<FullPersistDisposition> {
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        #[cfg(test)]
        {
            let hook = self.full_save_io_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(key, mutation_revision);
            }
        }
        let tx = conn.transaction()?;

        if !Self::current_activation(&tx, key, activation_epoch)? {
            return Ok(FullPersistDisposition::NotCurrentActivation);
        }

        // The dynamic payload and the pools are two columns of one upsert in
        // one transaction, so they cannot diverge on a production write.
        // `session_json` is not bound *and* is nulled on conflict, so the
        // statement itself — not an argument about its callers — is what makes
        // every row this build writes carry it NULL. That is what moves the
        // payload out from under an older reader; a row an earlier build wrote
        // arrives here still carrying one, and is exactly the row that reader
        // would otherwise restore subtly wrong.
        let changed = tx.execute(
            "INSERT INTO game_sessions
                (game_code, generation, mutation_revision, activation_epoch, retired,
                 session_state_json, deck_pools_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)
             ON CONFLICT(game_code) DO UPDATE SET
                generation = excluded.generation,
                mutation_revision = excluded.mutation_revision,
                activation_epoch = excluded.activation_epoch,
                retired = 0,
                session_json = NULL,
                session_state_json = excluded.session_state_json,
                deck_pools_json = excluded.deck_pools_json,
                updated_at = excluded.updated_at
             WHERE excluded.generation > game_sessions.generation
                OR (excluded.generation = game_sessions.generation
                    AND game_sessions.retired = 0
                    AND (excluded.mutation_revision > game_sessions.mutation_revision
                        OR game_sessions.session_state_json IS NULL))",
            params![
                key.game_code,
                key.generation,
                mutation_revision,
                activation_epoch,
                json,
                deck_pools_json,
                now,
            ],
        )?;
        if changed == 1 {
            tx.execute(
                "INSERT INTO full_generation_high_water (game_code, generation)
                 VALUES (?1, ?2)
                 ON CONFLICT(game_code) DO UPDATE SET generation = MAX(generation, excluded.generation)",
                params![key.game_code, key.generation],
            )?;
            tx.commit()?;
            Ok(FullPersistDisposition::Applied)
        } else {
            tx.commit()?;
            Ok(FullPersistDisposition::SupersededOrRetired)
        }
    }

    /// Activates a newly-created Full session in the desktop singleton. The
    /// pointer transition and retirement of the previous active row are one
    /// SQLite transaction, so a delayed save from the prior activation cannot
    /// become current again.
    pub fn activate_single_user_session(
        &self,
        snapshot: &FullPersistSnapshot,
    ) -> rusqlite::Result<(u64, FullPersistDisposition)> {
        if self.retention != SessionRetention::SingleUser {
            return Err(rusqlite::Error::InvalidQuery);
        }

        let json = serde_json::to_string(&snapshot.persisted)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let next_epoch = tx
            .query_row(
                "SELECT activation_epoch FROM full_active_session WHERE slot = 1",
                [],
                |row| row.get::<_, u64>(0),
            )
            .optional()?
            .unwrap_or(0)
            .saturating_add(1);

        let current_generation = tx
            .query_row(
                "SELECT generation FROM game_sessions WHERE game_code = ?1",
                params![snapshot.key.game_code],
                |row| row.get::<_, u64>(0),
            )
            .optional()?;
        if current_generation.is_some_and(|generation| generation > snapshot.key.generation) {
            return Ok((next_epoch, FullPersistDisposition::SupersededOrRetired));
        }

        tx.execute(
            &format!(
                "UPDATE game_sessions
                 SET retired = 1, {CLEAR_PAYLOAD_COLUMNS}, updated_at = ?1
                 WHERE (game_code, generation) IN (
                     SELECT game_code, generation FROM full_active_session WHERE slot = 1
                 ) AND retired = 0"
            ),
            params![now],
        )?;
        // Same structural clear as `save_full_session`: this build never leaves
        // a payload where an older reader looks for one.
        tx.execute(
            "INSERT INTO game_sessions
                (game_code, generation, mutation_revision, activation_epoch, retired,
                 session_state_json, deck_pools_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)
             ON CONFLICT(game_code) DO UPDATE SET
                generation = excluded.generation,
                mutation_revision = excluded.mutation_revision,
                activation_epoch = excluded.activation_epoch,
                retired = 0,
                session_json = NULL,
                session_state_json = excluded.session_state_json,
                deck_pools_json = excluded.deck_pools_json,
                updated_at = excluded.updated_at
             WHERE excluded.generation >= game_sessions.generation",
            params![
                snapshot.key.game_code,
                snapshot.key.generation,
                snapshot.mutation_revision,
                next_epoch,
                json,
                snapshot.deck_pools_json.as_ref(),
                now,
            ],
        )?;
        tx.execute(
            "INSERT INTO full_active_session (slot, game_code, generation, activation_epoch)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(slot) DO UPDATE SET
                game_code = excluded.game_code,
                generation = excluded.generation,
                activation_epoch = excluded.activation_epoch",
            params![snapshot.key.game_code, snapshot.key.generation, next_epoch],
        )?;
        tx.execute(
            "INSERT INTO full_generation_high_water (game_code, generation)
             VALUES (?1, ?2)
             ON CONFLICT(game_code) DO UPDATE SET generation = MAX(generation, excluded.generation)",
            params![snapshot.key.game_code, snapshot.key.generation],
        )?;
        tx.commit()?;
        self.full_saves.cancel_all();
        Ok((next_epoch, FullPersistDisposition::Applied))
    }

    /// Retires a never-started Full session while retaining its generation
    /// tombstone. A started game must use the terminal finalizer instead.
    pub fn retire_unstarted_full_session(
        &self,
        key: &FullSessionKey,
        activation_epoch: Option<u64>,
    ) -> rusqlite::Result<FullPersistDisposition> {
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        if let Some(epoch) = activation_epoch {
            let active = tx
                .query_row(
                    "SELECT game_code, generation, activation_epoch FROM full_active_session WHERE slot = 1",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, u64>(2)?,
                        ))
                    },
                )
                .optional()?;
            if active != Some((key.game_code.clone(), key.generation, epoch)) {
                return Ok(FullPersistDisposition::NotCurrentActivation);
            }
        }

        let row = tx
            .query_row(
                "SELECT retired, session_state_json FROM game_sessions
                 WHERE game_code = ?1 AND generation = ?2",
                params![key.game_code, key.generation],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        let Some((retired, json)) = row else {
            return Ok(FullPersistDisposition::SupersededOrRetired);
        };
        if retired {
            return Ok(FullPersistDisposition::SupersededOrRetired);
        }
        if let Some(json) = json {
            let persisted: PersistedSession = serde_json::from_str(&json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            if persisted.game_started {
                return Err(rusqlite::Error::InvalidQuery);
            }
        }

        tx.execute(
            &format!(
                "UPDATE game_sessions
                 SET retired = 1, {CLEAR_PAYLOAD_COLUMNS}, updated_at = ?1
                 WHERE game_code = ?2 AND generation = ?3 AND retired = 0"
            ),
            params![now, key.game_code, key.generation],
        )?;
        if activation_epoch.is_some() {
            tx.execute("DELETE FROM full_active_session WHERE slot = 1", [])?;
        }
        tx.commit()?;
        self.full_saves.cancel(key);
        Ok(FullPersistDisposition::Applied)
    }

    /// The snapshots of [`Self::load_restorable_full_sessions`].
    #[cfg(test)]
    pub fn load_active_full_sessions(&self) -> rusqlite::Result<Vec<FullPersistSnapshot>> {
        Ok(self
            .load_restorable_full_sessions()?
            .into_iter()
            .map(|row| row.snapshot)
            .collect())
    }

    /// Loads only non-retired Full session rows, each with the hosted table
    /// origin of its exact generation, read in the same statement: a snapshot
    /// is never returned without knowing whether it is a hosted table.
    /// Terminal tombstones remain in SQLite to fence stale writers but are
    /// never reconstructed at startup.
    pub fn load_restorable_full_sessions(&self) -> rusqlite::Result<Vec<RestorableFullSession>> {
        #[cfg(test)]
        {
            let mut remaining = self.failing_active_loads.lock().unwrap();
            if let Some(left) = remaining.checked_sub(1) {
                *remaining = left;
                return Err(rusqlite::Error::InvalidQuery);
            }
        }
        let conn = self.conn.lock().unwrap();
        // One read shape. The `WHERE` drops the rows an earlier build wrote
        // before they are decoded; `count_legacy_full_sessions` reports how
        // many it dropped, so "restored nothing" stays distinguishable from
        // "there was nothing to restore". Both payload columns are
        // written by one statement, so a row carrying one without the other has
        // no production producer; it is read as absent and skipped per row,
        // like the decode failure below, rather than failing the whole restore.
        let mut stmt = conn.prepare(
            "SELECT s.game_code, s.generation, s.mutation_revision, s.activation_epoch,
                    s.session_state_json, s.deck_pools_json,
                    h.tournament_code, h.pairing_id
             FROM game_sessions s
             LEFT JOIN hosted_tables h
                ON h.game_code = s.game_code AND h.generation = s.generation
             WHERE s.retired = 0 AND s.session_state_json IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u64>(1)?,
                row.get::<_, u64>(2)?,
                row.get::<_, Option<u64>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<lobby_broker::tournament::PairingId>>(7)?,
            ))
        })?;
        let mut snapshots = Vec::new();
        for row in rows {
            let (
                game_code,
                generation,
                mutation_revision,
                activation_epoch,
                json,
                pools,
                tournament_code,
                pairing_id,
            ) = row?;
            let hosted = tournament_code
                .zip(pairing_id)
                .map(|(tournament_code, pairing_id)| HostedTableOrigin {
                    tournament_code,
                    pairing_id,
                });
            let Some(pools) = pools else {
                error!("Skipped Full session row {game_code}: deck_pools_json is NULL");
                continue;
            };
            // The pools column passes the engine's onset admission inside
            // `decode_row`; a refused row is skipped like any decode failure.
            match PersistedSession::decode_row(&json, &pools) {
                Ok(persisted) => snapshots.push(RestorableFullSession {
                    hosted,
                    snapshot: FullPersistSnapshot {
                        key: FullSessionKey {
                            game_code,
                            generation,
                        },
                        mutation_revision,
                        activation_epoch,
                        persisted,
                        // The column's own string, carried so the restore owner can
                        // seed the rebuilt session's encoding cache with it
                        // (`GameSession::seed_deck_pools_encoding`) instead of
                        // re-serializing pools it just decoded.
                        deck_pools_json: pools.into(),
                    },
                }),
                Err(error) => error!("Failed to deserialize Full session row {game_code}: {error}"),
            }
        }
        Ok(snapshots)
    }

    /// Counts the live rows an earlier build wrote — payload in `session_json`,
    /// no `session_state_json`. `load_active_full_sessions` drops these in its
    /// `WHERE`, so without this count an upgrade that can restore none of its
    /// games looks exactly like a boot with no games to restore.
    pub fn count_legacy_full_sessions(&self) -> rusqlite::Result<u64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM game_sessions
             WHERE retired = 0 AND session_state_json IS NULL AND session_json IS NOT NULL",
            [],
            |row| row.get(0),
        )
    }

    /// Atomically records one immutable Full terminal artifact, creates one
    /// delivery row per occupied seat, and retires the matching active row.
    /// Replaying byte-identical artifact content is idempotent; any changed
    /// replay is rejected rather than replacing a result already shown to a
    /// recipient.
    pub fn prepare_full_terminal(
        &self,
        artifact: &FullTerminalArtifact,
    ) -> rusqlite::Result<PrepareFullTerminalDisposition> {
        let display_json = serde_json::to_string(&artifact.display)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        for recipient in &artifact.recipients {
            if !recipient.final_view_json.trim_start().starts_with('{') {
                return Err(rusqlite::Error::InvalidQuery);
            }
            serde_json::value::RawValue::from_string(recipient.final_view_json.clone())
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        }
        let digest = terminal_artifact_digest(artifact, &display_json);
        #[cfg(test)]
        {
            let hook = self.terminal_prepare_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(&artifact.key);
            }
        }
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        if let Some(existing_digest) = tx
            .query_row(
                "SELECT artifact_digest FROM terminal_match_results
                 WHERE game_code = ?1 AND generation = ?2",
                params![artifact.key.game_code, artifact.key.generation],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            if existing_digest == digest {
                tx.commit()?;
                self.full_saves.cancel(&artifact.key);
                return Ok(PrepareFullTerminalDisposition::AlreadyPrepared);
            }
            return Err(rusqlite::Error::InvalidQuery);
        }

        let active = tx
            .query_row(
                "SELECT retired FROM game_sessions WHERE game_code = ?1 AND generation = ?2",
                params![artifact.key.game_code, artifact.key.generation],
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        if active != Some(false) || artifact.recipients.is_empty() {
            return Err(rusqlite::Error::InvalidQuery);
        }

        let mut seen_players = std::collections::HashSet::new();
        for recipient in &artifact.recipients {
            if recipient.pre_terminal_player_token.is_empty()
                || !seen_players.insert(recipient.player_id)
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
        }

        tx.execute(
            "INSERT INTO terminal_match_results
                (game_code, generation, terminal_revision, artifact_digest, display_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                artifact.key.game_code,
                artifact.key.generation,
                artifact.terminal_revision,
                digest,
                display_json,
                now,
            ],
        )?;
        for recipient in &artifact.recipients {
            let credential = terminal_credential(
                &artifact.key,
                artifact.terminal_revision,
                recipient.player_id,
                &recipient.pre_terminal_player_token,
            );
            tx.execute(
                "INSERT INTO terminal_match_delivery
                    (game_code, generation, player_id, terminal_revision, delivery_id,
                     pre_terminal_token_verifier, credential_verifier, acknowledged_at,
                     final_view_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
                params![
                    artifact.key.game_code,
                    artifact.key.generation,
                    recipient.player_id.0,
                    artifact.terminal_revision,
                    terminal_delivery_id(
                        &artifact.key,
                        artifact.terminal_revision,
                        recipient.player_id
                    )
                    .0,
                    verifier(&recipient.pre_terminal_player_token),
                    verifier(&credential.0),
                    recipient.final_view_json,
                ],
            )?;
        }
        tx.execute(
            &format!(
                "UPDATE game_sessions
                 SET retired = 1, {CLEAR_PAYLOAD_COLUMNS}, updated_at = ?1
                 WHERE game_code = ?2 AND generation = ?3 AND retired = 0"
            ),
            params![now, artifact.key.game_code, artifact.key.generation],
        )?;
        tx.execute(
            "DELETE FROM full_active_session WHERE game_code = ?1 AND generation = ?2",
            params![artifact.key.game_code, artifact.key.generation],
        )?;
        // A hosted table's origin lasts exactly as long as its generation.
        tx.execute(
            "DELETE FROM hosted_tables WHERE game_code = ?1 AND generation = ?2",
            params![artifact.key.game_code, artifact.key.generation],
        )?;
        tx.commit()?;
        self.full_saves.cancel(&artifact.key);
        Ok(PrepareFullTerminalDisposition::Prepared)
    }

    /// Returns a recipient's currently prepared terminal delivery after
    /// proving the retained pre-terminal token. This is used by the Full
    /// finalizer before it sends a GameOver in Wave 3.
    pub fn current_terminal_delivery_for_recipient(
        &self,
        key: &FullSessionKey,
        player_id: PlayerId,
        pre_terminal_player_token: &str,
    ) -> rusqlite::Result<Option<CurrentTerminalDelivery>> {
        #[cfg(test)]
        {
            let mut remaining = self.failing_delivery_reads.lock().unwrap();
            if let Some(left) = remaining.checked_sub(1) {
                *remaining = left;
                return Err(rusqlite::Error::InvalidQuery);
            }
        }
        let conn = self.conn.lock().unwrap();
        current_terminal_delivery(&conn, key, player_id, pre_terminal_player_token)
    }

    /// Terminal-only bootstrap. A repeated request id must belong to exactly
    /// the same key and recipient; it returns the same deterministic delivery
    /// tuple and never attaches a normal game session.
    pub fn bootstrap_terminal_delivery(
        &self,
        request: &TerminalBootstrapRequest,
    ) -> rusqlite::Result<Option<CurrentTerminalDelivery>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let recipient = tx
            .query_row(
                "SELECT player_id FROM terminal_match_delivery
                 WHERE game_code = ?1 AND generation = ?2
                   AND pre_terminal_token_verifier = ?3",
                params![
                    request.key.game_code,
                    request.key.generation,
                    verifier(&request.player_token),
                ],
                |row| row.get::<_, u8>(0).map(PlayerId),
            )
            .optional()?;
        let Some(player_id) = recipient else {
            tx.commit()?;
            return Ok(None);
        };

        if let Some(existing) = tx
            .query_row(
                "SELECT game_code, generation, player_id FROM terminal_bootstrap_requests
                 WHERE request_id = ?1",
                params![request.request_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, u8>(2)?,
                    ))
                },
            )
            .optional()?
        {
            if existing
                != (
                    request.key.game_code.clone(),
                    request.key.generation,
                    player_id.0,
                )
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
        } else {
            tx.execute(
                "INSERT INTO terminal_bootstrap_requests
                    (request_id, game_code, generation, player_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    request.request_id,
                    request.key.game_code,
                    request.key.generation,
                    player_id.0,
                    now_epoch(),
                ],
            )?;
        }
        let delivery =
            current_terminal_delivery(&tx, &request.key, player_id, &request.player_token)?;
        tx.commit()?;
        Ok(delivery)
    }

    /// Looks up a terminal delivery by its recipient-only credential.
    pub fn read_terminal_result(
        &self,
        credential: &TerminalCredential,
    ) -> rusqlite::Result<Option<CurrentTerminalDelivery>> {
        let conn = self.conn.lock().unwrap();
        terminal_delivery_by_credential(&conn, credential)
    }

    /// Idempotently marks a terminal delivery acknowledged. An invalid
    /// delivery-id/credential pair has no effect and reports `false`.
    pub fn ack_terminal_delivery(
        &self,
        delivery_id: &TerminalDeliveryId,
        credential: &TerminalCredential,
    ) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE terminal_match_delivery
             SET acknowledged_at = COALESCE(acknowledged_at, ?1), final_view_json = NULL
             WHERE delivery_id = ?2 AND credential_verifier = ?3",
            params![now_epoch(), delivery_id.0, verifier(&credential.0)],
        )?;
        Ok(changed == 1)
    }

    // ── Draft session persistence ──────────────────────────────────────────

    /// Persist a draft session (upsert).
    pub fn save_draft_session(&self, draft_code: &str, json: &str) -> rusqlite::Result<()> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO draft_sessions (draft_code, session_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(draft_code) DO UPDATE SET session_json = ?2, updated_at = ?3",
            params![draft_code, json, now],
        )?;
        Ok(())
    }

    /// Load all persisted draft sessions. Returns (draft_code, json) pairs.
    pub fn load_all_drafts(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT draft_code, session_json FROM draft_sessions")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut results = Vec::new();
        for row in rows {
            match row {
                Ok(pair) => results.push(pair),
                Err(e) => error!("Failed to read persisted draft session row: {}", e),
            }
        }
        Ok(results)
    }

    /// Delete a draft session by code.
    pub fn delete_draft_session(&self, draft_code: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM draft_sessions WHERE draft_code = ?1",
            params![draft_code],
        )?;
        Ok(())
    }

    // ── P2P draft backup persistence ───────────────────────────────────────

    /// Store a P2P draft backup snapshot (upsert).
    pub fn save_p2p_backup(
        &self,
        draft_code: &str,
        host_peer_id: &str,
        snapshot_json: &str,
    ) -> rusqlite::Result<()> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(draft_code) DO UPDATE SET host_peer_id = ?2, snapshot_json = ?3, updated_at = ?4",
            params![draft_code, host_peer_id, snapshot_json, now],
        )?;
        Ok(())
    }

    /// Load a P2P draft backup by code. Returns (host_peer_id, snapshot_json, updated_at).
    pub fn load_p2p_backup(
        &self,
        draft_code: &str,
    ) -> rusqlite::Result<Option<(String, String, u64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT host_peer_id, snapshot_json, updated_at FROM p2p_draft_backups WHERE draft_code = ?1",
        )?;
        let result = stmt.query_row(params![draft_code], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
            ))
        });
        match result {
            Ok(r) => Ok(Some(r)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Delete a P2P draft backup by code.
    pub fn delete_p2p_backup(&self, draft_code: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM p2p_draft_backups WHERE draft_code = ?1",
            params![draft_code],
        )?;
        Ok(())
    }

    pub fn load_rating(&self, player_key: &str) -> rusqlite::Result<Option<i32>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT rating FROM player_ratings WHERE player_key = ?1 LIMIT 1")?;
        let result = stmt.query_row(params![player_key], |row| row.get::<_, i32>(0));
        match result {
            Ok(rating) => Ok(Some(rating)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether any ranked result is recorded under `game_code`.
    ///
    /// [`Self::save_ranked_result_idempotent`] treats existing rows under a code
    /// as a retry of the same game, so a ranked game must not be created under a
    /// code that has them: its result would be refused or replayed, never rated.
    pub fn ranked_history_exists(&self, game_code: &str) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM ranked_match_history WHERE game_code = ?1)",
            params![game_code],
            |row| row.get(0),
        )
    }

    /// Records one ranked result exactly once per game. A retry returns the
    /// original receipt instead of applying a second rating change.
    pub fn save_ranked_result_idempotent(
        &self,
        deltas: &[RatingDelta],
    ) -> rusqlite::Result<Vec<RatingDelta>> {
        if deltas.is_empty() {
            return Ok(Vec::new());
        }
        let now = now_epoch();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let game_code = &deltas[0].game_code;
        if deltas.iter().any(|delta| delta.game_code != *game_code) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let mut existing_statement = tx.prepare(
            "SELECT player_key, game_code, opponent_key, won, rating_before, rating_after, rating_delta
             FROM ranked_match_history WHERE game_code = ?1 ORDER BY id",
        )?;
        let existing = existing_statement
            .query_map(params![game_code], |row| {
                Ok(RatingDelta {
                    player_key: row.get(0)?,
                    game_code: row.get(1)?,
                    opponent_key: row.get(2)?,
                    won: row.get::<_, i64>(3)? != 0,
                    rating_before: row.get(4)?,
                    rating_after: row.get(5)?,
                    rating_delta: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(existing_statement);
        if !existing.is_empty() {
            if existing.len() != deltas.len()
                || existing.iter().zip(deltas).any(|(saved, requested)| {
                    saved.player_key != requested.player_key
                        || saved.opponent_key != requested.opponent_key
                        || saved.won != requested.won
                })
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
            tx.commit()?;
            return Ok(existing);
        }
        for delta in deltas {
            tx.execute(
                "INSERT INTO player_ratings (player_key, rating, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(player_key) DO UPDATE SET rating = ?2, updated_at = ?3",
                params![delta.player_key, delta.rating_after, now],
            )?;
            tx.execute(
                "INSERT INTO ranked_match_history
                 (player_key, game_code, opponent_key, won, rating_before, rating_after, rating_delta, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    delta.player_key,
                    delta.game_code,
                    delta.opponent_key,
                    if delta.won { 1 } else { 0 },
                    delta.rating_before,
                    delta.rating_after,
                    delta.rating_delta,
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(deltas.to_vec())
    }
}

fn migrate_game_sessions(conn: &mut Connection) -> rusqlite::Result<()> {
    let game_sessions_exists = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'game_sessions'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    if !game_sessions_exists {
        return create_full_game_session_schema(conn);
    }

    let mut statement = conn.prepare("PRAGMA table_info(game_sessions)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    if columns.iter().any(|column| column == "generation") {
        return create_full_game_session_schema(conn);
    }

    let transaction = conn.transaction()?;
    transaction.execute_batch(
        "ALTER TABLE game_sessions RENAME TO game_sessions_legacy;
         CREATE TABLE game_sessions (
             game_code TEXT PRIMARY KEY,
             generation INTEGER NOT NULL DEFAULT 0,
             mutation_revision INTEGER NOT NULL DEFAULT 0,
             activation_epoch INTEGER,
             retired INTEGER NOT NULL DEFAULT 0,
             session_json TEXT,
             updated_at INTEGER NOT NULL
         );
         INSERT INTO game_sessions
             (game_code, generation, mutation_revision, activation_epoch, retired, session_json, updated_at)
         SELECT game_code, 0, 0, NULL, 0, session_json, updated_at
         FROM game_sessions_legacy;
         DROP TABLE game_sessions_legacy;",
    )?;
    transaction.commit()?;
    create_full_game_session_schema(conn)
}

fn create_full_game_session_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS game_sessions (
             game_code TEXT PRIMARY KEY,
             generation INTEGER NOT NULL DEFAULT 0,
             mutation_revision INTEGER NOT NULL DEFAULT 0,
             activation_epoch INTEGER,
             retired INTEGER NOT NULL DEFAULT 0,
             session_json TEXT,
             session_state_json TEXT,
             deck_pools_json TEXT,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS full_generation_high_water (
             game_code TEXT PRIMARY KEY,
             generation INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS full_active_session (
             slot INTEGER PRIMARY KEY CHECK (slot = 1),
             game_code TEXT NOT NULL,
             generation INTEGER NOT NULL,
             activation_epoch INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS terminal_match_results (
             game_code TEXT NOT NULL,
             generation INTEGER NOT NULL,
             terminal_revision INTEGER NOT NULL,
             artifact_digest TEXT NOT NULL,
             display_json TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             PRIMARY KEY (game_code, generation)
         );
         CREATE TABLE IF NOT EXISTS terminal_match_delivery (
             game_code TEXT NOT NULL,
             generation INTEGER NOT NULL,
             player_id INTEGER NOT NULL,
             terminal_revision INTEGER NOT NULL,
             delivery_id TEXT NOT NULL UNIQUE,
             pre_terminal_token_verifier TEXT NOT NULL,
             credential_verifier TEXT NOT NULL,
             acknowledged_at INTEGER,
             final_view_json TEXT,
             PRIMARY KEY (game_code, generation, player_id)
         );
         CREATE TABLE IF NOT EXISTS terminal_bootstrap_requests (
             request_id TEXT PRIMARY KEY,
             game_code TEXT NOT NULL,
             generation INTEGER NOT NULL,
             player_id INTEGER NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS hosted_tables (
             game_code TEXT NOT NULL,
             generation INTEGER NOT NULL,
             tournament_code TEXT NOT NULL,
             pairing_id INTEGER NOT NULL,
             created_at INTEGER NOT NULL,
             PRIMARY KEY (game_code, generation)
         );",
    )?;
    // Every `migrate_game_sessions` exit converges here, so a fresh database
    // gets the split payload columns through the `CREATE` above and an
    // already-migrated one gets them here — by construction, not by
    // inspecting which exit ran.
    let mut statement = conn.prepare("PRAGMA table_info(game_sessions)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    for column in ["session_state_json", "deck_pools_json"] {
        if !columns.iter().any(|existing| existing == column) {
            conn.execute_batch(&format!(
                "ALTER TABLE game_sessions ADD COLUMN {column} TEXT;"
            ))?;
        }
    }
    let mut statement = conn.prepare("PRAGMA table_info(terminal_match_delivery)")?;
    let terminal_columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    if !terminal_columns
        .iter()
        .any(|existing| existing == "final_view_json")
    {
        conn.execute_batch("ALTER TABLE terminal_match_delivery ADD COLUMN final_view_json TEXT;")?;
    }
    Ok(())
}

fn current_terminal_delivery(
    conn: &Connection,
    key: &FullSessionKey,
    player_id: PlayerId,
    pre_terminal_player_token: &str,
) -> rusqlite::Result<Option<CurrentTerminalDelivery>> {
    let row = conn
        .query_row(
            "SELECT d.terminal_revision, d.delivery_id, r.display_json, d.final_view_json
             FROM terminal_match_delivery d
             JOIN terminal_match_results r
               ON r.game_code = d.game_code AND r.generation = d.generation
             WHERE d.game_code = ?1 AND d.generation = ?2 AND d.player_id = ?3
               AND d.pre_terminal_token_verifier = ?4",
            params![
                key.game_code,
                key.generation,
                player_id.0,
                verifier(pre_terminal_player_token),
            ],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((terminal_revision, delivery_id, display_json, final_view_json)) = row else {
        return Ok(None);
    };
    let display = serde_json::from_str(&display_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Some(CurrentTerminalDelivery {
        key: key.clone(),
        terminal_revision,
        delivery_id: TerminalDeliveryId(delivery_id),
        credential: terminal_credential(
            key,
            terminal_revision,
            player_id,
            pre_terminal_player_token,
        ),
        display,
        final_view: terminal_final_view(final_view_json)?,
    }))
}

fn terminal_delivery_by_credential(
    conn: &Connection,
    credential: &TerminalCredential,
) -> rusqlite::Result<Option<CurrentTerminalDelivery>> {
    let row = conn
        .query_row(
            "SELECT d.game_code, d.generation, d.player_id, d.terminal_revision,
                    d.delivery_id, r.display_json, d.final_view_json
             FROM terminal_match_delivery d
             JOIN terminal_match_results r
               ON r.game_code = d.game_code AND r.generation = d.generation
             WHERE d.credential_verifier = ?1",
            params![verifier(&credential.0)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, u8>(2)?,
                    row.get::<_, u64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((
        game_code,
        generation,
        _player_id,
        terminal_revision,
        delivery_id,
        display_json,
        final_view_json,
    )) = row
    else {
        return Ok(None);
    };
    let display = serde_json::from_str(&display_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Some(CurrentTerminalDelivery {
        key: FullSessionKey {
            game_code,
            generation,
        },
        terminal_revision,
        delivery_id: TerminalDeliveryId(delivery_id),
        credential: credential.clone(),
        display,
        final_view: terminal_final_view(final_view_json)?,
    }))
}

fn terminal_final_view(
    final_view_json: Option<String>,
) -> rusqlite::Result<Option<Box<serde_json::value::RawValue>>> {
    final_view_json
        .map(serde_json::value::RawValue::from_string)
        .transpose()
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn terminal_artifact_digest(artifact: &FullTerminalArtifact, display_json: &str) -> String {
    let mut material = format!(
        "{}:{}:{}:{}",
        artifact.key.game_code, artifact.key.generation, artifact.terminal_revision, display_json
    );
    let mut recipients = artifact
        .recipients
        .iter()
        .map(|recipient| {
            (
                recipient.player_id.0,
                verifier(&recipient.pre_terminal_player_token),
                recipient.final_view_json.as_str(),
            )
        })
        .collect::<Vec<_>>();
    recipients.sort_unstable();
    for (player_id, token_verifier, final_view_json) in recipients {
        material.push_str(&format!(
            ":{player_id}:{token_verifier}:{}:{final_view_json}",
            final_view_json.len()
        ));
    }
    verifier(&material)
}

fn terminal_delivery_id(
    key: &FullSessionKey,
    terminal_revision: u64,
    player_id: PlayerId,
) -> TerminalDeliveryId {
    TerminalDeliveryId(verifier(&format!(
        "terminal-delivery:{}:{}:{terminal_revision}:{}",
        key.game_code, key.generation, player_id.0
    )))
}

fn terminal_credential(
    key: &FullSessionKey,
    terminal_revision: u64,
    player_id: PlayerId,
    pre_terminal_player_token: &str,
) -> TerminalCredential {
    TerminalCredential(verifier(&format!(
        "terminal-credential:{}:{}:{terminal_revision}:{}:{pre_terminal_player_token}",
        key.game_code, key.generation, player_id.0
    )))
}

fn verifier(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    format!("{digest:x}")
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Allocate the next Full generation for `game_code` inside `tx`: refused
/// while the code has an active generation.
fn allocate_full_session_key(
    tx: &rusqlite::Transaction<'_>,
    game_code: &str,
) -> rusqlite::Result<FullSessionKey> {
    let now = now_epoch();
    let existing_active = tx
        .query_row(
            "SELECT retired FROM game_sessions WHERE game_code = ?1",
            params![game_code],
            |row| row.get::<_, bool>(0),
        )
        .optional()?;
    if existing_active == Some(false) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let previous = tx
        .query_row(
            "SELECT generation FROM full_generation_high_water WHERE game_code = ?1",
            params![game_code],
            |row| row.get::<_, u64>(0),
        )
        .optional()?
        .unwrap_or(0);
    let generation = previous.saturating_add(1);
    tx.execute(
        "INSERT INTO full_generation_high_water (game_code, generation)
         VALUES (?1, ?2)
         ON CONFLICT(game_code) DO UPDATE SET generation = excluded.generation",
        params![game_code, generation],
    )?;
    tx.execute(
        &format!(
            "INSERT INTO game_sessions
                (game_code, generation, mutation_revision, activation_epoch, retired, updated_at)
             VALUES (?1, ?2, 0, NULL, 0, ?3)
             ON CONFLICT(game_code) DO UPDATE SET
                generation = excluded.generation,
                mutation_revision = 0,
                activation_epoch = NULL,
                retired = 0,
                {CLEAR_PAYLOAD_COLUMNS},
                updated_at = excluded.updated_at
             WHERE game_sessions.retired = 1"
        ),
        params![game_code, generation, now],
    )?;
    Ok(FullSessionKey {
        game_code: game_code.to_string(),
        generation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::types::game_state::{AbilityOnsetRecord, GameState, PersistedGameState};
    use tempfile::NamedTempFile;

    fn test_db() -> GameDb {
        let file = NamedTempFile::new().unwrap();
        GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap()
    }

    fn insert_terminal_fixture(
        db: &GameDb,
        game_code: &str,
        generation: u64,
        created_at: u64,
        deliveries: &[(u8, Option<&str>, Option<u64>)],
    ) {
        let display_json = serde_json::to_string(&TerminalMatchDisplay {
            winner: None,
            reason: "retained metadata".to_string(),
            ranked_result: None,
        })
        .unwrap();
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO terminal_match_results
             (game_code, generation, terminal_revision, artifact_digest, display_json, created_at)
             VALUES (?1, ?2, 9, ?3, ?4, ?5)",
            params![
                game_code,
                generation,
                format!("digest-{game_code}-{generation}"),
                display_json,
                created_at
            ],
        )
        .unwrap();
        for (player_id, final_view_json, acknowledged_at) in deliveries {
            let delivery_id = format!("delivery-{game_code}-{generation}-{player_id}");
            let pre_terminal_verifier = format!("pre-{game_code}-{generation}-{player_id}");
            let credential_verifier = format!("credential-{game_code}-{generation}-{player_id}");
            conn.execute(
                "INSERT INTO terminal_match_delivery
                 (game_code, generation, player_id, terminal_revision, delivery_id,
                  pre_terminal_token_verifier, credential_verifier, acknowledged_at, final_view_json)
                 VALUES (?1, ?2, ?3, 9, ?4, ?5, ?6, ?7, ?8)",
                params![
                    game_code,
                    generation,
                    *player_id,
                    delivery_id,
                    pre_terminal_verifier,
                    credential_verifier,
                    *acknowledged_at,
                    final_view_json
                ],
            )
            .unwrap();
        }
    }

    fn test_final_view_json(player_id: u8) -> String {
        serde_json::json!({
            "turn_number": 7,
            "players": [{
                "player_id": player_id,
                "private_hand": [format!("seat-{player_id}")],
            }],
            "objects": {
                "3": { "owner_id": player_id, "counters": { "charge": 2 } },
                "18": { "owner_id": 1 },
            },
            "derived": {
                "unique_authorized_submitter": player_id,
                "keyword_lists": [
                    [{ "keyword": "Flying", "origin": { "kind": "printed" } }],
                    [{
                        "keyword": { "Ward": { "type": "Mana", "data": { "type": "Cost", "shards": [], "generic": 2 } } },
                        "origin": { "kind": "cloaked" },
                    }],
                ],
                "keyword_markers": { "3": 0, "18": 1 },
            },
        })
        .to_string()
    }

    fn full_snapshot(
        game_code: &str,
        generation: u64,
        mutation_revision: u64,
        activation_epoch: Option<u64>,
        game_started: bool,
    ) -> FullPersistSnapshot {
        FullPersistSnapshot {
            key: FullSessionKey {
                game_code: game_code.to_string(),
                generation,
            },
            mutation_revision,
            activation_epoch,
            persisted: PersistedSession {
                game_code: game_code.to_string(),
                state_revision: mutation_revision,
                ai_driver_fault: None,
                next_ai_driver_fault_id: 1,
                state: PersistedGameState::capture(GameState::new_two_player(7)),
                player_tokens: vec!["player-0".to_string(), "player-1".to_string()],
                deck_choices: vec![None, None],
                display_names: vec!["P0".to_string(), "P1".to_string()],
                timer_seconds: None,
                player_count: 2,
                ai_seats: vec![],
                ai_difficulties: Default::default(),
                game_started,
                start_when_full: true,
                ranked: false,
                booster_pack_pool: None,
                lobby_meta: None,
                password_protected: false,
                deck_pools: Vec::new(),
            },
            deck_pools_json: "[]".into(),
        }
    }

    /// A session with a live Full runtime, so `full_persist_snapshot` produces
    /// the same shape production persists.
    fn seeded_full_session(db: &GameDb) -> (server_core::session::SessionManager, String) {
        use server_core::session::{FullRuntime, SessionManager};

        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(Default::default(), None);
        let key = db.create_full_session_key(&code).expect("full key");
        let session = mgr.session_exclusive(&code).expect("session");
        session.full_runtime = Some(FullRuntime {
            key,
            activation_epoch: None,
        });
        (mgr, code)
    }

    fn save(
        db: &GameDb,
        mgr: &server_core::session::SessionManager,
        code: &str,
    ) -> FullPersistDisposition {
        let snapshot = mgr
            .try_session(code)
            .expect("session")
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot");
        db.save_full_session(&snapshot).expect("save")
    }

    /// One deck pool holding one named entry — the shape
    /// `load_and_hydrate_decks` leaves on a started session.
    fn pool_named(name: &str) -> engine::types::game_state::PlayerDeckPool {
        let card = engine::types::card::CardFace {
            name: name.to_string(),
            ..Default::default()
        };
        let entries = std::sync::Arc::new(vec![engine::game::deck_loading::DeckEntry {
            card,
            count: 1,
        }]);
        engine::types::game_state::PlayerDeckPool {
            player: engine::types::player::PlayerId(0),
            registered_main: std::sync::Arc::clone(&entries),
            current_main: entries,
            ..Default::default()
        }
    }

    fn pool_names(pools: &[engine::types::game_state::PlayerDeckPool]) -> Vec<String> {
        pools
            .iter()
            .flat_map(|pool| pool.current_main.iter())
            .map(|entry| entry.card.name.clone())
            .collect()
    }

    /// Seeds the row shape an earlier build wrote: payload in `session_json`,
    /// both new columns absent. Shape-faithful only — nothing should assert on
    /// the payload's interior.
    fn insert_legacy_row(db: &GameDb, game_code: &str) {
        let legacy = serde_json::to_string(&full_snapshot(game_code, 1, 1, None, false).persisted)
            .expect("a legacy payload serializes");
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO game_sessions
                    (game_code, generation, mutation_revision, activation_epoch, retired,
                     session_json, updated_at)
                 VALUES (?1, 1, 1, NULL, 0, ?2, 0)",
                params![game_code, legacy],
            )
            .expect("seed a pre-change row");
    }

    /// The half-written shape no production writer produces: the mutation
    /// payload bound without its pools column.
    fn insert_pool_less_row(db: &GameDb, game_code: &str) {
        let payload = serde_json::to_string(&full_snapshot(game_code, 1, 1, None, false).persisted)
            .expect("a payload serializes");
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO game_sessions
                    (game_code, generation, mutation_revision, activation_epoch, retired,
                     session_state_json, deck_pools_json, updated_at)
                 VALUES (?1, 1, 1, NULL, 0, ?2, NULL, 0)",
                params![game_code, payload],
            )
            .expect("seed a pools-less row");
    }

    fn column<T: rusqlite::types::FromSql>(db: &GameDb, column: &str, game_code: &str) -> T {
        db.conn
            .lock()
            .unwrap()
            .query_row(
                &format!("SELECT {column} FROM game_sessions WHERE game_code = ?1"),
                params![game_code],
                |row| row.get::<_, T>(0),
            )
            .expect("the row exists")
    }

    /// Row 9 legs (a), (b) and (c): the shape this build writes restores from
    /// its own two columns, the dynamic payload no longer carries the pools,
    /// and the shape an earlier build left behind is not restored at all.
    #[test]
    fn a_row_this_build_writes_restores_from_its_own_two_columns() {
        let db = test_db();
        let (mut mgr, code) = seeded_full_session(&db);
        mgr.session_exclusive(&code)
            .expect("session")
            .state
            .deck_pools = vec![pool_named("Forest")];
        let live = pool_names(&mgr.try_session(&code).expect("session").state.deck_pools);
        assert_eq!(
            live,
            vec!["Forest".to_string()],
            "reach guard: the fixture must carry pools for the split to move"
        );

        let snapshot = mgr
            .try_session(&code)
            .expect("session")
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot");
        assert_eq!(
            db.save_full_session(&snapshot).expect("save"),
            FullPersistDisposition::Applied
        );
        insert_legacy_row(&db, "LEGACY");

        let loaded = db.load_active_full_sessions().expect("read back");

        // (a) the round trip.
        let restored = loaded
            .iter()
            .find(|snapshot| snapshot.key.game_code == code)
            .expect("this build's own row is returned");
        assert_eq!(
            pool_names(&restored.persisted.deck_pools),
            live,
            "the pools must come back name-for-name from their own column"
        );

        // (c) the compatibility break, with (a)'s row as its positive control
        // in the same call.
        assert!(
            !loaded
                .iter()
                .any(|snapshot| snapshot.key.game_code == "LEGACY"),
            "a row carrying only session_json is never restored"
        );
        assert_eq!(
            column::<Option<String>>(&db, "session_json", &code),
            None,
            "this build binds no payload to session_json"
        );

        // (b) the lift: the dynamic payload's own pools are empty.
        let payload: serde_json::Value =
            serde_json::from_str(&column::<String>(&db, "session_state_json", &code))
                .expect("the stored payload decodes");
        assert_eq!(
            payload["state"]["state"]["deck_pools"],
            serde_json::json!([]),
            "the mutation-time payload must not carry the pools"
        );
    }

    /// One deck pool whose sideboard holds a face carrying an ability node of an
    /// onset-admitting kind (CR 611.2e) — the face an outside-game fetch
    /// materializes an object from (`put_outside_game_face_into`).
    fn pool_with_onset_admitting_sideboard_face() -> engine::types::game_state::PlayerDeckPool {
        use engine::types::ability::{AbilityDefinition, AbilityKind, Effect};

        let card = engine::types::card::CardFace {
            name: "Onset Sideboard Card".to_string(),
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GenericEffect {
                    static_abilities: Vec::new(),
                    duration: None,
                    target: None,
                    end_cost: None,
                },
            )],
            ..Default::default()
        };
        let sideboard = std::sync::Arc::new(vec![engine::game::deck_loading::DeckEntry {
            card,
            count: 1,
        }]);
        let mut pool = pool_named("Forest");
        pool.registered_sideboard = std::sync::Arc::clone(&sideboard);
        pool.current_sideboard = sideboard;
        pool
    }

    /// Saves a Full session holding `pools` under the given writer record. For
    /// `Unrecorded` it rewrites the stored payload to what an engine that
    /// predates the onset record wrote: the trusted envelope's state with no
    /// `ability_onset_record`.
    fn save_row_with_pools(
        db: &GameDb,
        pools: Vec<engine::types::game_state::PlayerDeckPool>,
        record: AbilityOnsetRecord,
    ) -> String {
        let (mut mgr, code) = seeded_full_session(db);
        mgr.session_exclusive(&code)
            .expect("session")
            .state
            .deck_pools = pools;
        assert_eq!(save(db, &mgr, &code), FullPersistDisposition::Applied);
        match record {
            AbilityOnsetRecord::Recorded => {}
            AbilityOnsetRecord::Unrecorded => {
                let mut payload: serde_json::Value =
                    serde_json::from_str(&column::<String>(db, "session_state_json", &code))
                        .expect("the stored payload decodes");
                assert_eq!(
                    payload["state"]["state"]
                        .as_object_mut()
                        .expect("the trusted envelope's state is an object")
                        .remove("ability_onset_record"),
                    Some(serde_json::Value::from("Recorded")),
                    "reach guard: this build writes the onset record"
                );
                db.conn
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE game_sessions SET session_state_json = ?1 WHERE game_code = ?2",
                        params![serde_json::to_string(&payload).unwrap(), code],
                    )
                    .expect("rewrite the payload");
            }
        }
        code
    }

    #[test]
    fn legacy_sefris_limit_in_a_detached_sideboard_is_refused_and_retained() {
        use engine::types::ability::TriggerConstraint;

        assert_legacy_sideboard_limit_refused(
            "Sefris of the Hidden Ways",
            0,
            "Creature",
            None,
            Some(TriggerConstraint::MaxTimesPerTurn { max: 1 }),
        );
    }

    #[test]
    fn legacy_sensation_limit_in_a_detached_sideboard_is_refused_and_retained() {
        use engine::types::ability::EventOccurrence;

        assert_legacy_sideboard_limit_refused(
            "Crawling Sensation",
            1,
            "Land",
            Some(EventOccurrence::FirstEachTurn),
            None,
        );
    }

    fn assert_legacy_sideboard_limit_refused(
        name: &str,
        slot: usize,
        noun: &str,
        occurrence: Option<engine::types::ability::EventOccurrence>,
        constraint: Option<engine::types::ability::TriggerConstraint>,
    ) {
        use engine::game::deck_loading::DeckEntry;
        use std::sync::Arc;

        let db = test_db();
        let cards = Arc::new(engine::database::CardDatabase::from_integration_fixture().unwrap());
        let face = cards.get_face_by_name(name).unwrap();
        let trigger = &face.triggers[slot];
        assert_eq!(trigger.event_occurrence, occurrence);
        assert_eq!(trigger.constraint, constraint);
        let mut pool = pool_named("Forest");
        pool.current_sideboard = Arc::new(vec![DeckEntry::from_resolved_face(&cards, face, 1)]);
        pool.registered_sideboard = Arc::clone(&pool.current_sideboard);
        let save_current =
            || save_row_with_pools(&db, vec![pool.clone()], AbilityOnsetRecord::Recorded);
        let current = save_current();
        let mut rejected = Vec::new();
        for section in ["current_sideboard", "registered_sideboard"] {
            for (explicit, without_card) in [(false, false), (true, false), (false, true)] {
                let code = save_current();
                let payload = column::<String>(&db, "session_state_json", &code);
                assert!(!payload.contains(&face.name));
                let envelope: serde_json::Value = serde_json::from_str(&payload).unwrap();
                assert_eq!(
                    envelope["state"]["state"]["deck_pools"],
                    serde_json::json!([])
                );
                let mut pools: serde_json::Value =
                    serde_json::from_str(&column::<String>(&db, "deck_pools_json", &code)).unwrap();
                let definition = &mut pools[0][section][0]["card"]["triggers"][slot];
                assert_eq!(*definition, serde_json::to_value(trigger).unwrap());
                assert_eq!(
                    definition["valid_card"]["type_filters"],
                    serde_json::json!([noun, "Card"])
                );
                let removed = definition
                    .as_object_mut()
                    .unwrap()
                    .remove("zone_change_occurrence");
                assert_eq!(
                    removed,
                    occurrence.map(|value| serde_json::to_value(value).unwrap())
                );
                definition["constraint"] = serde_json::json!({"type":"OncePerTurn"});
                if explicit {
                    definition["constraint"]["spent_by"] = serde_json::json!("Triggering");
                }
                if without_card {
                    definition["valid_card"]["type_filters"] = serde_json::json!([noun]);
                }
                let detached = serde_json::to_string(&pools).unwrap();
                assert_eq!(
                    db.conn
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE game_sessions SET deck_pools_json = ?1 WHERE game_code = ?2",
                            params![detached, code],
                        )
                        .unwrap(),
                    1
                );
                rejected.push((code, payload, detached));
            }
        }
        let loaded = db.load_active_full_sessions().unwrap();
        let snapshot = loaded
            .iter()
            .find(|row| row.key.game_code == current)
            .unwrap();
        let restored = server_core::session::GameSession::from_persisted(
            snapshot.persisted.clone(),
            &cards,
            &engine::database::ComboTable::default(),
        )
        .unwrap();
        let pool = &restored.state.deck_pools[0];
        for section in [&pool.current_sideboard, &pool.registered_sideboard] {
            assert_eq!(section.len(), 1);
            assert_eq!(&section[0].card.triggers[slot], trigger);
            assert_eq!(&section[0].card, face);
        }
        for (code, payload, detached) in rejected {
            assert!(
                !loaded.iter().any(|row| row.key.game_code == code),
                "admitted obsolete {name} from the detached column"
            );
            assert_eq!(
                PersistedSession::decode_row(&payload, &detached).unwrap_err(),
                "RESTORE_INCOMPATIBLE_GRAVEYARD_TRIGGER_LIMIT: incompatible graveyard trigger limit: legacy once-per-turn firing ledger"
            );
            assert_eq!(column::<String>(&db, "session_state_json", &code), payload);
            assert_eq!(column::<String>(&db, "deck_pools_json", &code), detached);
        }
    }

    /// CR 611.2e: the detached `deck_pools_json` column passes the same onset
    /// admission as the payload it was lifted from. An unrecorded row whose
    /// only onset-admitting node sits in a sideboard face is refused; a
    /// recorded row with the same pools restores and keeps the face's node;
    /// an unrecorded row with onset-free pools restores, so the refusal is the
    /// pools' and not the payload's own.
    #[test]
    fn an_unrecorded_row_is_refused_for_an_onset_admitting_node_in_its_pools_column() {
        let db = test_db();
        let refused = save_row_with_pools(
            &db,
            vec![pool_with_onset_admitting_sideboard_face()],
            AbilityOnsetRecord::Unrecorded,
        );
        let recorded = save_row_with_pools(
            &db,
            vec![pool_with_onset_admitting_sideboard_face()],
            AbilityOnsetRecord::Recorded,
        );
        let onset_free = save_row_with_pools(
            &db,
            vec![pool_named("Forest")],
            AbilityOnsetRecord::Unrecorded,
        );

        let loaded = db.load_active_full_sessions().expect("read back");
        let find = |code: &str| {
            loaded
                .iter()
                .find(|snapshot| snapshot.key.game_code == code)
                .cloned()
        };

        assert!(
            find(&refused).is_none(),
            "an unrecorded row whose pools hold an onset-admitting node is not restored"
        );
        let refusal = PersistedSession::decode_row(
            &column::<String>(&db, "session_state_json", &refused),
            &column::<String>(&db, "deck_pools_json", &refused),
        )
        .expect_err("the row decoder refuses the unrecorded row");
        assert!(
            refusal.starts_with("RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET:"),
            "{refusal}"
        );

        let db_cards = std::sync::Arc::new(engine::database::CardDatabase::default());
        let recorded = find(&recorded).expect("a recorded row with the same pools restores");
        let restored = server_core::session::GameSession::from_persisted(
            recorded.persisted,
            &db_cards,
            &engine::database::ComboTable::default(),
        )
        .expect("the recorded row restores");
        let face = &restored.state.deck_pools[0].current_sideboard[0].card;
        assert!(
            matches!(
                *face.abilities[0].effect,
                engine::types::ability::Effect::GenericEffect { .. }
            ),
            "reach guard: the restored sideboard face keeps its onset-admitting node"
        );

        let onset_free =
            find(&onset_free).expect("an unrecorded row with onset-free pools restores");
        let restored = server_core::session::GameSession::from_persisted(
            onset_free.persisted,
            &db_cards,
            &engine::database::ComboTable::default(),
        )
        .expect("the onset-free unrecorded row restores");
        assert_eq!(
            restored.state.ability_onset_record,
            AbilityOnsetRecord::Recorded,
            "the admitted unrecorded payload is recorded"
        );
    }

    /// Saves a Full session, then rewrites its stored game state to a save the
    /// released v0.143.0 engine wrote (`v0_143_0.provenance`).
    fn save_row_with_v143_state(db: &GameDb, fixture: &[u8]) -> String {
        use std::io::Read;

        let (mgr, code) = seeded_full_session(db);
        assert_eq!(save(db, &mgr, &code), FullPersistDisposition::Applied);
        let mut json = String::new();
        flate2::read::GzDecoder::new(fixture)
            .read_to_string(&mut json)
            .expect("the fixture inflates");
        let mut payload: serde_json::Value =
            serde_json::from_str(&column::<String>(db, "session_state_json", &code))
                .expect("the stored payload decodes");
        payload["state"] = serde_json::from_str(&json).expect("the fixture is JSON");
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE game_sessions SET session_state_json = ?1 WHERE game_code = ?2",
                params![serde_json::to_string(&payload).unwrap(), code],
            )
            .expect("rewrite the payload");
        code
    }

    /// CR 733.2c: a row whose save still owes an accepted shortcut's
    /// repetitions is refused at boot; the same game saved after they were
    /// performed restores.
    #[test]
    fn a_row_owing_an_accepted_shortcut_take_is_refused() {
        let db = test_db();
        let refused = save_row_with_v143_state(
            &db,
            include_bytes!(
                "../../engine/tests/fixtures/legacy_saves/v0_143_0/sprout_swarm_take_pending.json.gz"
            ),
        );
        let restored = save_row_with_v143_state(
            &db,
            include_bytes!(
                "../../engine/tests/fixtures/legacy_saves/v0_143_0/sprout_swarm_after_collapse.json.gz"
            ),
        );

        let loaded = db.load_active_full_sessions().expect("read back");
        let found = |code: &str| loaded.iter().any(|snapshot| snapshot.key.game_code == code);
        assert!(!found(&refused), "the row owing the take is not restored");
        assert!(found(&restored), "the row after the collapse restores");

        let refusal = PersistedSession::decode_row(
            &column::<String>(&db, "session_state_json", &refused),
            &column::<String>(&db, "deck_pools_json", &refused),
        )
        .expect_err("the row decoder refuses the row owing the take");
        assert!(
            refusal.starts_with("RESTORE_INCOMPATIBLE_PENDING_SHORTCUT_TAKE:"),
            "{refusal}"
        );
        assert!(
            refusal.contains(engine::types::game_state::LEGACY_PENDING_SHORTCUT_TAKE_RESTORE_ERROR),
            "{refusal}"
        );
        PersistedSession::decode_row(
            &column::<String>(&db, "session_state_json", &restored),
            &column::<String>(&db, "deck_pools_json", &restored),
        )
        .expect("the row decoder admits the row after the collapse");
    }

    /// A row whose pools column is NULL is skipped like a payload that fails
    /// to decode, not propagated out of the reader — one such row must not
    /// cost the boot every other game.
    #[test]
    fn a_row_missing_its_pools_column_is_skipped_not_fatal() {
        let db = test_db();
        let (mgr, code) = seeded_full_session(&db);
        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);
        insert_pool_less_row(&db, "NOPOOLS");

        let loaded = db
            .load_active_full_sessions()
            .expect("one unreadable row must not fail the whole restore");

        assert!(
            loaded.iter().any(|snapshot| snapshot.key.game_code == code),
            "the production-written row is still restored"
        );
        assert!(
            !loaded
                .iter()
                .any(|snapshot| snapshot.key.game_code == "NOPOOLS"),
            "the row with no pools column is not restored"
        );
    }

    /// The count that makes the compatibility break visible in a boot log.
    /// It must be the reader's drop set and nothing else: this build's own
    /// saved row, a key claimed but never saved and a tombstone are all live
    /// in the same table, and a row the reader's `WHERE` lets through is
    /// reported by the reader itself. Counting any of them would announce
    /// healthy, finished or already-reported games as lost.
    #[test]
    fn only_live_rows_an_earlier_build_wrote_are_counted() {
        let db = test_db();
        let (mgr, code) = seeded_full_session(&db);
        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);
        let (_unsaved, placeholder) = seeded_full_session(&db);
        insert_legacy_row(&db, "LEGACY");
        insert_legacy_row(&db, "TOMBSTONE");
        insert_legacy_row(&db, "BOTHCOLS");
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE game_sessions SET retired = 1 WHERE game_code = ?1",
                params!["TOMBSTONE"],
            )
            .expect("retire the legacy row");
            conn.execute(
                "UPDATE game_sessions SET session_state_json = session_json WHERE game_code = ?1",
                params!["BOTHCOLS"],
            )
            .expect("give the legacy row a column this build reads");
        }

        assert_eq!(
            db.count_legacy_full_sessions().expect("count"),
            1,
            "only the live row this build's reader drops counts, not {code}, \
             {placeholder}, the tombstone or the row carrying both columns"
        );

        let restored: Vec<String> = db
            .load_active_full_sessions()
            .expect("read back")
            .into_iter()
            .map(|snapshot| snapshot.key.game_code)
            .collect();
        assert_eq!(
            restored,
            vec![code],
            "reach guard: the reader drops the counted row and keeps its own"
        );
    }

    /// Row 10 leg (a): the same-generation revision-monotonicity guard. Left
    /// keyed on `session_json` the disjunct is vacuously true for every row
    /// this build writes, and an out-of-order persist clobbers a newer one.
    #[test]
    fn an_out_of_order_same_generation_persist_is_refused() {
        let db = test_db();
        let (mgr, code) = seeded_full_session(&db);
        let key = mgr
            .try_session(&code)
            .expect("session")
            .full_runtime
            .as_ref()
            .expect("seeded runtime")
            .key
            .clone();

        let at = |revision: u64| FullPersistSnapshot {
            key: key.clone(),
            mutation_revision: revision,
            activation_epoch: None,
            persisted: full_snapshot(&code, key.generation, revision, None, false).persisted,
            deck_pools_json: "[]".into(),
        };

        assert_eq!(
            db.save_full_session(&at(5)).expect("save"),
            FullPersistDisposition::Applied
        );
        assert_eq!(
            db.save_full_session(&at(3)).expect("save"),
            FullPersistDisposition::SupersededOrRetired,
            "an older revision must not overwrite a newer one"
        );
        // Positive control: a genuinely newer revision still applies.
        assert_eq!(
            db.save_full_session(&at(6)).expect("save"),
            FullPersistDisposition::Applied
        );
    }

    /// Row 10 leg (b): the started-game guard on the unstarted retire path.
    /// Left keyed on `session_json` the `if let Some(json)` arm never enters
    /// and a started game retires as if it had never begun.
    #[test]
    fn retiring_a_started_game_through_the_unstarted_path_is_refused() {
        let db = test_db();
        let (mgr, code) = seeded_full_session(&db);
        let key = mgr
            .try_session(&code)
            .expect("session")
            .full_runtime
            .as_ref()
            .expect("seeded runtime")
            .key
            .clone();

        // Positive control: an unstarted row retires.
        assert_eq!(
            db.save_full_session(&FullPersistSnapshot {
                key: key.clone(),
                mutation_revision: 1,
                activation_epoch: None,
                persisted: full_snapshot(&code, key.generation, 1, None, false).persisted,
                deck_pools_json: "[]".into(),
            })
            .expect("save"),
            FullPersistDisposition::Applied
        );
        assert_eq!(
            db.retire_unstarted_full_session(&key, None)
                .expect("retire"),
            FullPersistDisposition::Applied
        );

        let started_key = db
            .create_full_session_key(&code)
            .expect("a retired row allows a fresh generation");
        assert_eq!(
            db.save_full_session(&FullPersistSnapshot {
                key: started_key.clone(),
                mutation_revision: 1,
                activation_epoch: None,
                persisted: full_snapshot(&code, started_key.generation, 1, None, true).persisted,
                deck_pools_json: "[]".into(),
            })
            .expect("save"),
            FullPersistDisposition::Applied
        );
        assert!(
            db.retire_unstarted_full_session(&started_key, None)
                .is_err(),
            "a started game must not retire through the unstarted path"
        );
    }

    /// The compatibility break's central invariant — every row this build
    /// writes carries `session_json` NULL — held by the statements rather than
    /// by the fact that neither writer binds the column. Each writer's upsert
    /// meets a row an older build wrote, which is the one row shape an older
    /// reader would otherwise restore subtly wrong.
    #[test]
    fn both_writers_null_an_older_builds_payload_on_conflict() {
        let db = test_db();
        insert_legacy_row(&db, "LEGACY");
        assert!(
            column::<Option<String>>(&db, "session_json", "LEGACY").is_some(),
            "reach guard: the seeded row must really carry a legacy payload"
        );
        assert_eq!(
            db.save_full_session(&full_snapshot("LEGACY", 1, 2, None, false))
                .expect("save"),
            FullPersistDisposition::Applied,
            "reach guard: the write must reach the conflict path, not be refused"
        );
        assert_eq!(
            column::<Option<String>>(&db, "session_json", "LEGACY"),
            None,
            "the upsert must null the column an older reader selects on"
        );
        assert!(
            column::<Option<String>>(&db, "session_state_json", "LEGACY").is_some(),
            "positive control: the columns this build does write stay populated"
        );

        // The sibling statement, on its own retention mode.
        let file = NamedTempFile::new().unwrap();
        let solo = GameDb::open(file.path(), SessionRetention::SingleUser).unwrap();
        insert_legacy_row(&solo, "SOLO_L");
        assert!(
            column::<Option<String>>(&solo, "session_json", "SOLO_L").is_some(),
            "reach guard: the seeded row must really carry a legacy payload"
        );
        let (_epoch, result) = solo
            .activate_single_user_session(&full_snapshot("SOLO_L", 1, 2, None, false))
            .expect("activate");
        assert_eq!(
            result,
            FullPersistDisposition::Applied,
            "reach guard: the activation must reach the conflict path"
        );
        assert_eq!(
            column::<Option<String>>(&solo, "session_json", "SOLO_L"),
            None,
            "the activation upsert must null it too"
        );
        assert!(
            column::<Option<String>>(&solo, "session_state_json", "SOLO_L").is_some(),
            "positive control: the activation wrote its own payload column"
        );
    }

    /// Row 11: a retire clears every payload column, whichever one the row
    /// actually carries — and an ordinary save is refused by the same class,
    /// because it must leave the two written columns populated.
    #[test]
    fn every_retire_clears_every_payload_column() {
        let db = test_db();
        let (mut mgr, code) = seeded_full_session(&db);
        mgr.session_exclusive(&code)
            .expect("session")
            .state
            .deck_pools = vec![pool_named("Forest")];
        let key = mgr
            .try_session(&code)
            .expect("session")
            .full_runtime
            .as_ref()
            .expect("seeded runtime")
            .key
            .clone();
        let snapshot = mgr
            .try_session(&code)
            .expect("session")
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot");
        assert_eq!(
            db.save_full_session(&snapshot).expect("save"),
            FullPersistDisposition::Applied
        );

        // The admitted member at the other end of the class: an ordinary save
        // is not a retire and must leave both written columns populated.
        assert!(column::<Option<String>>(&db, "session_state_json", &code).is_some());
        assert!(column::<Option<String>>(&db, "deck_pools_json", &code).is_some());

        assert_eq!(
            db.retire_unstarted_full_session(&key, None)
                .expect("retire"),
            FullPersistDisposition::Applied
        );
        assert_eq!(column::<Option<String>>(&db, "session_json", &code), None);
        assert_eq!(
            column::<Option<String>>(&db, "session_state_json", &code),
            None
        );
        assert_eq!(
            column::<Option<String>>(&db, "deck_pools_json", &code),
            None
        );

        // The other end of the class: `create_full_session_key`'s clear takes
        // the same fragment, and a legacy row's payload lives in the column it
        // is the only statement able to reach.
        insert_legacy_row(&db, "LEGACY");
        assert!(column::<Option<String>>(&db, "session_json", "LEGACY").is_some());
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE game_sessions SET retired = 1 WHERE game_code = 'LEGACY'",
                [],
            )
            .expect("retire the legacy row so the key upsert fires");
        db.create_full_session_key("LEGACY")
            .expect("a retired row allows a fresh generation");
        assert_eq!(
            column::<Option<String>>(&db, "session_json", "LEGACY"),
            None
        );
    }

    /// Row 13: the new columns reach a database an earlier build created.
    /// Every other test here opens a fresh tempfile, which is exactly the
    /// population that cannot see this defect.
    #[test]
    fn the_new_columns_reach_an_already_migrated_database() {
        let file = NamedTempFile::new().unwrap();
        {
            let conn = Connection::open(file.path()).unwrap();
            conn.execute_batch(
                "CREATE TABLE game_sessions (
                     game_code TEXT PRIMARY KEY,
                     generation INTEGER NOT NULL DEFAULT 0,
                     mutation_revision INTEGER NOT NULL DEFAULT 0,
                     activation_epoch INTEGER,
                     retired INTEGER NOT NULL DEFAULT 0,
                     session_json TEXT,
                     updated_at INTEGER NOT NULL
                 );",
            )
            .expect("build the pre-column schema");
            let columns: Vec<String> = conn
                .prepare("PRAGMA table_info(game_sessions)")
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            // Reach guard: a fixture that silently already had them would make
            // the assertions below pass without the migration running.
            assert!(
                !columns.iter().any(|column| column == "session_state_json")
                    && !columns.iter().any(|column| column == "deck_pools_json"),
                "fixture premise: the pre-column schema has neither column, got {columns:?}"
            );
        }

        let db = GameDb::open(file.path(), SessionRetention::Multiplayer)
            .expect("the production open migrates an existing database");
        insert_legacy_row(&db, "LEGACY");
        let columns: Vec<String> = db
            .conn
            .lock()
            .unwrap()
            .prepare("PRAGMA table_info(game_sessions)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            columns.iter().any(|column| column == "session_state_json")
                && columns.iter().any(|column| column == "deck_pools_json"),
            "both columns must reach an already-migrated database, got {columns:?}"
        );

        let (mut mgr, code) = seeded_full_session(&db);
        mgr.session_exclusive(&code)
            .expect("session")
            .state
            .deck_pools = vec![pool_named("Forest")];
        let snapshot = mgr
            .try_session(&code)
            .expect("session")
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot");
        assert_eq!(
            db.save_full_session(&snapshot).expect("save"),
            FullPersistDisposition::Applied
        );

        let loaded = db.load_active_full_sessions().expect("read back");
        assert_eq!(
            pool_names(
                &loaded
                    .iter()
                    .find(|snapshot| snapshot.key.game_code == code)
                    .expect("the migrated database restores this build's row")
                    .persisted
                    .deck_pools
            ),
            vec!["Forest".to_string()]
        );
        assert!(
            !loaded
                .iter()
                .any(|snapshot| snapshot.key.game_code == "LEGACY"),
            "the pre-existing legacy row is still not restored"
        );

        // The admitted member: re-opening a database that already has the
        // columns must not error.
        GameDb::open(file.path(), SessionRetention::Multiplayer).expect("a second open is a no-op");
    }

    /// The production symptom: a seat edit's snapshot must clear the
    /// `mutation_revision` fence, or the write silently never lands.
    #[test]
    fn a_seat_edits_persist_is_accepted() {
        use seat_reducer::types::{SeatDelta, SeatState};

        let db = test_db();
        let (mut mgr, code) = seeded_full_session(&db);
        // Reach guard: a mis-seeded fixture would return
        // `SupersededOrRetired` here for an unrelated reason.
        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);

        let session = mgr.session_exclusive(&code).expect("session");
        let seat_state: SeatState = session.seat_state();
        session.apply_seat_delta(
            seat_state,
            &SeatDelta::empty(),
            &engine::database::CardDatabase::default(),
            &engine::database::ComboTable::default(),
        );

        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);
    }

    #[test]
    fn a_joins_persist_is_accepted() {
        let db = test_db();
        let (mut mgr, code) = seeded_full_session(&db);
        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);

        let (token, _) = mgr
            .session_exclusive(&code)
            .expect("session")
            .join_with_reservation(Default::default(), None, String::new(), None)
            .expect("seat 1 is open");
        mgr.index_token(token, &code);

        assert_eq!(save(&db, &mgr, &code), FullPersistDisposition::Applied);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let db = test_db();
        db.save_session("ABC123", r#"{"game_code":"ABC123"}"#)
            .unwrap();
        let all = db.load_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "ABC123");
        assert!(all[0].1.contains("ABC123"));
    }

    #[test]
    fn upsert_overwrites() {
        let db = test_db();
        db.save_session("ABC123", "v1").unwrap();
        db.save_session("ABC123", "v2").unwrap();
        let all = db.load_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "v2");
    }

    #[test]
    fn legacy_single_user_save_does_not_prune_other_game_sessions() {
        let file = NamedTempFile::new().unwrap();
        let db = GameDb::open(file.path(), SessionRetention::SingleUser).unwrap();

        // Legacy callers cannot safely implement the active-session transition:
        // they must not delete an unrelated row that may be a retained Full
        // tombstone. Wave 3 routes single-user creation through activation.
        db.save_session("GAME_A", "a").unwrap();
        assert_eq!(db.load_all().unwrap().len(), 1);

        // Re-saving the same game (autosave) keeps exactly one row.
        db.save_session("GAME_A", "a2").unwrap();
        let all = db.load_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "a2");

        // A second legacy save keeps both rows until lifecycle code adopts the
        // atomic active pointer API below.
        db.save_session("GAME_B", "b").unwrap();
        let all = db.load_all().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|(code, _)| code == "GAME_A"));
        assert!(all.iter().any(|(code, _)| code == "GAME_B"));
    }

    #[test]
    fn full_save_rejects_equal_and_stale_mutation_revisions() {
        let db = test_db();
        let initial = full_snapshot("FENCE1", 1, 3, None, false);
        assert_eq!(
            db.save_full_session(&initial).unwrap(),
            FullPersistDisposition::Applied
        );
        assert_eq!(
            db.save_full_session(&full_snapshot("FENCE1", 1, 3, None, false))
                .unwrap(),
            FullPersistDisposition::SupersededOrRetired
        );
        assert_eq!(
            db.save_full_session(&full_snapshot("FENCE1", 1, 2, None, false))
                .unwrap(),
            FullPersistDisposition::SupersededOrRetired
        );
        assert_eq!(
            db.load_active_full_sessions().unwrap()[0].mutation_revision,
            3
        );
    }

    #[test]
    fn full_generation_fences_a_delayed_save_from_an_older_lifetime() {
        let db = test_db();
        let first = db.create_full_session_key("REUSE1").unwrap();
        db.retire_unstarted_full_session(&first, None).unwrap();
        let second = db.create_full_session_key("REUSE1").unwrap();
        assert_eq!(first.generation, 1);
        assert_eq!(second.generation, 2);
        assert_eq!(
            db.save_full_session(&full_snapshot("REUSE1", second.generation, 1, None, false))
                .unwrap(),
            FullPersistDisposition::Applied
        );
        assert_eq!(
            db.save_full_session(&full_snapshot("REUSE1", first.generation, 99, None, false))
                .unwrap(),
            FullPersistDisposition::SupersededOrRetired
        );
        assert_eq!(
            db.load_active_full_sessions().unwrap()[0].key.generation,
            second.generation
        );
    }

    #[test]
    fn single_user_activation_retires_previous_row_and_fences_late_save() {
        let file = NamedTempFile::new().unwrap();
        let db = GameDb::open(file.path(), SessionRetention::SingleUser).unwrap();
        let first = full_snapshot("SOLO_A", 1, 1, None, false);
        let (first_epoch, first_result) = db.activate_single_user_session(&first).unwrap();
        assert_eq!(first_result, FullPersistDisposition::Applied);

        let second = full_snapshot("SOLO_B", 1, 1, None, false);
        let (second_epoch, second_result) = db.activate_single_user_session(&second).unwrap();
        assert_eq!(second_result, FullPersistDisposition::Applied);
        assert!(second_epoch > first_epoch);

        assert_eq!(
            db.save_full_session(&full_snapshot("SOLO_A", 1, 2, Some(first_epoch), false))
                .unwrap(),
            FullPersistDisposition::NotCurrentActivation
        );
        let loaded = db.load_active_full_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].key.game_code, "SOLO_B");
        assert_eq!(loaded[0].activation_epoch, Some(second_epoch));
    }

    #[test]
    fn retiring_unstarted_full_session_keeps_tombstone_out_of_restore() {
        let db = test_db();
        let snapshot = full_snapshot("RETIRE1", 1, 1, None, false);
        db.save_full_session(&snapshot).unwrap();
        assert_eq!(
            db.retire_unstarted_full_session(&snapshot.key, None)
                .unwrap(),
            FullPersistDisposition::Applied
        );
        assert!(db.load_active_full_sessions().unwrap().is_empty());
        assert_eq!(
            db.save_full_session(&full_snapshot("RETIRE1", 1, 2, None, false))
                .unwrap(),
            FullPersistDisposition::SupersededOrRetired
        );
    }

    #[test]
    fn full_key_allocation_is_durable_and_never_derived_from_code() {
        let db = test_db();
        let first = db.create_full_session_key("KEY001").unwrap();
        assert_eq!(first.generation, 1);
        assert_eq!(
            db.load_active_full_key("KEY001").unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            db.save_full_session(&FullPersistSnapshot {
                key: first.clone(),
                mutation_revision: 0,
                activation_epoch: None,
                persisted: full_snapshot("KEY001", 1, 0, None, false).persisted,
                deck_pools_json: "[]".into(),
            })
            .unwrap(),
            FullPersistDisposition::Applied
        );
        db.retire_unstarted_full_session(&first, None).unwrap();
        let second = db.create_full_session_key("KEY001").unwrap();
        assert_eq!(second.generation, 2);
        assert_eq!(db.load_active_full_key("KEY001").unwrap(), Some(second));
    }

    #[test]
    fn prepared_terminal_bootstraps_reads_and_acknowledges_idempotently() {
        let db = test_db();
        let snapshot = full_snapshot("TERM01", 1, 1, None, true);
        db.save_full_session(&snapshot).unwrap();
        let artifact = FullTerminalArtifact {
            key: snapshot.key.clone(),
            terminal_revision: 2,
            display: TerminalMatchDisplay {
                winner: Some(PlayerId(1)),
                reason: "Match conceded".to_string(),
                ranked_result: None,
            },
            recipients: vec![
                TerminalRecipient {
                    player_id: PlayerId(0),
                    pre_terminal_player_token: "player-0".to_string(),
                    final_view_json: test_final_view_json(0),
                },
                TerminalRecipient {
                    player_id: PlayerId(1),
                    pre_terminal_player_token: "player-1".to_string(),
                    final_view_json: test_final_view_json(1),
                },
            ],
        };
        assert_eq!(
            db.prepare_full_terminal(&artifact).unwrap(),
            PrepareFullTerminalDisposition::Prepared
        );
        assert_eq!(
            db.prepare_full_terminal(&artifact).unwrap(),
            PrepareFullTerminalDisposition::AlreadyPrepared
        );

        let request = TerminalBootstrapRequest {
            key: snapshot.key.clone(),
            player_token: "player-0".to_string(),
            request_id: "lost-first-frame".to_string(),
        };
        let first = db.bootstrap_terminal_delivery(&request).unwrap().unwrap();
        let retry = db.bootstrap_terminal_delivery(&request).unwrap().unwrap();
        assert_eq!(first.key, snapshot.key);
        assert_eq!(first.terminal_revision, 2);
        assert_eq!(first.delivery_id, retry.delivery_id);
        assert_eq!(first.credential, retry.credential);
        assert_eq!(first.display.reason, "Match conceded");
        assert_eq!(first.terminal_revision, retry.terminal_revision);
        assert_eq!(
            first.final_view.as_ref().unwrap().get(),
            test_final_view_json(0)
        );
        assert!(first.final_view.as_ref().unwrap().get().contains("seat-0"));
        assert!(!first.final_view.as_ref().unwrap().get().contains("seat-1"));
        assert_eq!(
            first.final_view.as_ref().unwrap().get(),
            retry.final_view.as_ref().unwrap().get()
        );
        assert!(db.load_active_full_sessions().unwrap().is_empty());

        let second = db
            .bootstrap_terminal_delivery(&TerminalBootstrapRequest {
                key: snapshot.key.clone(),
                player_token: "player-1".to_string(),
                request_id: "seat-1".to_string(),
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            second.final_view.as_ref().unwrap().get(),
            test_final_view_json(1)
        );
        assert!(second.final_view.as_ref().unwrap().get().contains("seat-1"));
        assert!(!second.final_view.as_ref().unwrap().get().contains("seat-0"));

        let read = db.read_terminal_result(&first.credential).unwrap().unwrap();
        assert_eq!(read.delivery_id, first.delivery_id);
        assert_eq!(
            read.final_view.as_ref().unwrap().get(),
            test_final_view_json(0)
        );
        let wrong_generation = db
            .bootstrap_terminal_delivery(&TerminalBootstrapRequest {
                key: FullSessionKey {
                    game_code: snapshot.key.game_code.clone(),
                    generation: snapshot.key.generation + 1,
                },
                player_token: "player-0".to_string(),
                request_id: "wrong-generation".to_string(),
            })
            .unwrap();
        assert!(wrong_generation.is_none());
        assert!(db
            .read_terminal_result(&TerminalCredential("wrong-credential".to_string()))
            .unwrap()
            .is_none());
        assert!(!db
            .ack_terminal_delivery(
                &TerminalDeliveryId("wrong-delivery".to_string()),
                &first.credential
            )
            .unwrap());
        assert!(db
            .read_terminal_result(&first.credential)
            .unwrap()
            .unwrap()
            .final_view
            .is_some());
        assert!(db
            .ack_terminal_delivery(&first.delivery_id, &first.credential)
            .unwrap());
        // A lost acknowledgement response retries safely against the same row.
        assert!(db
            .ack_terminal_delivery(&first.delivery_id, &first.credential)
            .unwrap());
        let after_ack = db.read_terminal_result(&first.credential).unwrap().unwrap();
        assert_eq!(after_ack.delivery_id, first.delivery_id);
        assert_eq!(after_ack.display.reason, "Match conceded");
        assert!(after_ack.final_view.is_none());
        assert!(db.load_active_full_sessions().unwrap().is_empty());
    }

    #[test]
    fn recipient_final_view_survives_database_reopen_exactly() {
        let file = NamedTempFile::new().unwrap();
        let snapshot = full_snapshot("TERM03", 1, 1, None, true);
        let db = GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap();
        db.save_full_session(&snapshot).unwrap();
        let artifact = FullTerminalArtifact {
            key: snapshot.key.clone(),
            terminal_revision: 2,
            display: TerminalMatchDisplay {
                winner: Some(PlayerId(1)),
                reason: "Match conceded".to_string(),
                ranked_result: None,
            },
            recipients: vec![TerminalRecipient {
                player_id: PlayerId(0),
                pre_terminal_player_token: "player-0".to_string(),
                final_view_json: test_final_view_json(0),
            }],
        };
        db.prepare_full_terminal(&artifact).unwrap();
        assert_eq!(
            db.delete_stale(PERSISTED_SESSION_MAX_AGE_SECS, &[])
                .unwrap(),
            0
        );
        let original = db
            .current_terminal_delivery_for_recipient(&snapshot.key, PlayerId(0), "player-0")
            .unwrap()
            .unwrap();
        let original_view = original.final_view.unwrap();
        let expected_json = original_view.get().to_string();
        let credential = original.credential;
        drop(db);

        let reopened = GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap();
        let recovered = reopened.read_terminal_result(&credential).unwrap().unwrap();
        assert_eq!(recovered.final_view.as_ref().unwrap().get(), expected_json);
        assert_eq!(
            recovered.final_view.as_ref().unwrap().get(),
            test_final_view_json(0)
        );
    }

    #[test]
    fn legacy_terminal_rows_gain_no_fabricated_final_view() {
        let file = NamedTempFile::new().unwrap();
        let key = FullSessionKey {
            game_code: "TERM04".to_string(),
            generation: 2,
        };
        let token = "player-0";
        let credential = terminal_credential(&key, 5, PlayerId(0), token);
        let display_json = serde_json::to_string(&TerminalMatchDisplay {
            winner: Some(PlayerId(1)),
            reason: "Legacy terminal result".to_string(),
            ranked_result: None,
        })
        .unwrap();
        let conn = Connection::open(file.path()).unwrap();
        conn.execute_batch(
            "CREATE TABLE terminal_match_results (
                 game_code TEXT NOT NULL,
                 generation INTEGER NOT NULL,
                 terminal_revision INTEGER NOT NULL,
                 artifact_digest TEXT NOT NULL,
                 display_json TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 PRIMARY KEY (game_code, generation)
             );
             CREATE TABLE terminal_match_delivery (
                 game_code TEXT NOT NULL,
                 generation INTEGER NOT NULL,
                 player_id INTEGER NOT NULL,
                 terminal_revision INTEGER NOT NULL,
                 delivery_id TEXT NOT NULL UNIQUE,
                 pre_terminal_token_verifier TEXT NOT NULL,
                 credential_verifier TEXT NOT NULL,
                 acknowledged_at INTEGER,
                 PRIMARY KEY (game_code, generation, player_id)
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO terminal_match_results
                (game_code, generation, terminal_revision, artifact_digest, display_json, created_at)
             VALUES (?1, ?2, ?3, 'legacy', ?4, 1)",
            rusqlite::params![key.game_code, key.generation, 5, display_json],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO terminal_match_delivery
                (game_code, generation, player_id, terminal_revision, delivery_id,
                 pre_terminal_token_verifier, credential_verifier, acknowledged_at)
             VALUES (?1, ?2, 0, 5, 'legacy-delivery', ?3, ?4, NULL)",
            rusqlite::params![
                key.game_code,
                key.generation,
                verifier(token),
                verifier(&credential.0)
            ],
        )
        .unwrap();
        drop(conn);

        let db = GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap();
        let migrated = db.read_terminal_result(&credential).unwrap().unwrap();
        assert_eq!(migrated.display.reason, "Legacy terminal result");
        assert!(migrated.final_view.is_none());
    }

    #[test]
    fn terminal_bootstrap_rejects_wrong_token_and_changed_artifact() {
        let db = test_db();
        let snapshot = full_snapshot("TERM02", 1, 1, None, true);
        db.save_full_session(&snapshot).unwrap();
        let artifact = FullTerminalArtifact {
            key: snapshot.key.clone(),
            terminal_revision: 2,
            display: TerminalMatchDisplay {
                winner: Some(PlayerId(0)),
                reason: "Game ended".to_string(),
                ranked_result: None,
            },
            recipients: vec![TerminalRecipient {
                player_id: PlayerId(0),
                pre_terminal_player_token: "player-0".to_string(),
                final_view_json: test_final_view_json(0),
            }],
        };
        db.prepare_full_terminal(&artifact).unwrap();
        assert!(db
            .bootstrap_terminal_delivery(&TerminalBootstrapRequest {
                key: snapshot.key.clone(),
                player_token: "wrong-token".to_string(),
                request_id: "wrong".to_string(),
            })
            .unwrap()
            .is_none());

        let mut changed = artifact.clone();
        changed.display.reason = "Changed replay".to_string();
        assert!(matches!(
            db.prepare_full_terminal(&changed),
            Err(rusqlite::Error::InvalidQuery)
        ));
        let mut changed_view = artifact.clone();
        changed_view.recipients[0].final_view_json.push(' ');
        assert!(matches!(
            db.prepare_full_terminal(&changed_view),
            Err(rusqlite::Error::InvalidQuery)
        ));
    }

    #[test]
    fn ranked_result_retry_reuses_the_original_receipt() {
        let db = test_db();
        let initial = vec![
            RatingDelta {
                player_key: "alice".to_string(),
                game_code: "RANK01".to_string(),
                opponent_key: "bob".to_string(),
                won: true,
                rating_before: 1200,
                rating_after: 1212,
                rating_delta: 12,
            },
            RatingDelta {
                player_key: "bob".to_string(),
                game_code: "RANK01".to_string(),
                opponent_key: "alice".to_string(),
                won: false,
                rating_before: 1200,
                rating_after: 1188,
                rating_delta: -12,
            },
        ];
        assert_eq!(
            db.save_ranked_result_idempotent(&initial).unwrap()[0].rating_after,
            1212
        );

        let retry = vec![
            RatingDelta {
                rating_before: 1212,
                rating_after: 1224,
                rating_delta: 12,
                ..initial[0].clone()
            },
            RatingDelta {
                rating_before: 1188,
                rating_after: 1176,
                rating_delta: -12,
                ..initial[1].clone()
            },
        ];
        let receipt = db.save_ranked_result_idempotent(&retry).unwrap();
        assert_eq!(receipt, initial);
        assert_eq!(db.load_rating("alice").unwrap(), Some(1212));
        assert_eq!(db.load_rating("bob").unwrap(), Some(1188));
    }

    #[test]
    fn ranked_history_exists_only_for_a_code_with_saved_results() {
        let db = test_db();
        assert_eq!(db.ranked_history_exists("RANK01"), Ok(false));

        db.save_ranked_result_idempotent(&[
            RatingDelta {
                player_key: "alice".to_string(),
                game_code: "RANK01".to_string(),
                opponent_key: "bob".to_string(),
                won: true,
                rating_before: 1200,
                rating_after: 1212,
                rating_delta: 12,
            },
            RatingDelta {
                player_key: "bob".to_string(),
                game_code: "RANK01".to_string(),
                opponent_key: "alice".to_string(),
                won: false,
                rating_before: 1200,
                rating_after: 1188,
                rating_delta: -12,
            },
        ])
        .unwrap();

        assert_eq!(db.ranked_history_exists("RANK01"), Ok(true));
        assert_eq!(db.ranked_history_exists("RANK02"), Ok(false));
    }

    #[test]
    fn multiplayer_save_retains_every_game_session() {
        let db = test_db(); // SessionRetention::Multiplayer
        db.save_session("GAME_A", "a").unwrap();
        db.save_session("GAME_B", "b").unwrap();
        // Online mode keeps every concurrent game independently.
        assert_eq!(db.load_all().unwrap().len(), 2);
    }

    #[test]
    fn delete_session_removes_row() {
        let db = test_db();
        db.save_session("ABC123", "data").unwrap();
        db.delete_session("ABC123").unwrap();
        let all = db.load_all().unwrap();
        assert!(all.is_empty());
    }

    #[test]
    fn save_and_load_draft_roundtrip() {
        let db = test_db();
        db.save_draft_session("DRAF01", r#"{"draft_code":"DRAF01"}"#)
            .unwrap();
        let all = db.load_all_drafts().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "DRAF01");
        assert!(all[0].1.contains("DRAF01"));

        // `draft_sessions` is a different table and no part of the payload
        // split reaches it. A round trip cannot see a rename that did: this
        // suite always opens a fresh database, so DDL and statements would
        // agree here while a deployed database's `CREATE TABLE IF NOT EXISTS`
        // no-ops and keeps the old column. Assert the column name itself.
        let columns: Vec<String> = db
            .conn
            .lock()
            .unwrap()
            .prepare("PRAGMA table_info(draft_sessions)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            columns.iter().any(|column| column == "session_json"),
            "the draft table keeps its own payload column, got {columns:?}"
        );
    }

    #[test]
    fn draft_upsert_overwrites() {
        let db = test_db();
        db.save_draft_session("DRAF01", "v1").unwrap();
        db.save_draft_session("DRAF01", "v2").unwrap();
        let all = db.load_all_drafts().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "v2");
    }

    #[test]
    fn delete_draft_session_removes_row() {
        let db = test_db();
        db.save_draft_session("DRAF01", "data").unwrap();
        db.delete_draft_session("DRAF01").unwrap();
        let all = db.load_all_drafts().unwrap();
        assert!(all.is_empty());
    }

    #[test]
    fn save_and_load_p2p_backup_roundtrip() {
        let db = test_db();
        db.save_p2p_backup("BACK01", "peer-abc", r#"{"snapshot":"data"}"#)
            .unwrap();
        let result = db.load_p2p_backup("BACK01").unwrap();
        assert!(result.is_some());
        let (peer_id, snapshot, _updated_at) = result.unwrap();
        assert_eq!(peer_id, "peer-abc");
        assert!(snapshot.contains("snapshot"));
    }

    #[test]
    fn p2p_backup_upsert_overwrites() {
        let db = test_db();
        db.save_p2p_backup("BACK01", "peer-1", "v1").unwrap();
        db.save_p2p_backup("BACK01", "peer-2", "v2").unwrap();
        let (peer_id, snapshot, _) = db.load_p2p_backup("BACK01").unwrap().unwrap();
        assert_eq!(peer_id, "peer-2");
        assert_eq!(snapshot, "v2");
    }

    #[test]
    fn delete_p2p_backup_removes_row() {
        let db = test_db();
        db.save_p2p_backup("BACK01", "peer-1", "data").unwrap();
        db.delete_p2p_backup("BACK01").unwrap();
        assert!(db.load_p2p_backup("BACK01").unwrap().is_none());
    }

    #[test]
    fn ranked_match_history_has_player_key_index() {
        let db = test_db();
        let conn = db.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("PRAGMA index_list('ranked_match_history')")
            .unwrap();
        let indexes = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();

        assert!(indexes
            .iter()
            .any(|name| name == "idx_ranked_match_history_player_key"));
    }

    #[test]
    fn load_p2p_backup_not_found() {
        let db = test_db();
        assert!(db.load_p2p_backup("NOPE01").unwrap().is_none());
    }

    #[test]
    fn delete_stale_removes_old_entries() {
        let db = test_db();
        // Insert with a very old timestamp
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["OLD001", "old", 1000u64],
            )
            .unwrap();
        db.save_session("NEW001", "new").unwrap();

        let deleted = db.delete_stale(86400, &[]).unwrap();
        assert_eq!(deleted, 1);

        let all = db.load_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "NEW001");
    }

    /// Renewal keeps exactly the named live lifetime past the next cleanup.
    #[test]
    fn renewed_sessions_survive_stale_cleanup() {
        let db = test_db();
        for (code, generation, retired) in [("KEEP01", 3, 0), ("OTHER1", 1, 0), ("REPL01", 2, 0)] {
            db.conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO game_sessions (game_code, generation, retired, updated_at)
                     VALUES (?1, ?2, ?3, 1000)",
                    params![code, generation, retired],
                )
                .unwrap();
        }
        let key = |game_code: &str, generation: u64| FullSessionKey {
            game_code: game_code.to_string(),
            generation,
        };
        db.renew_full_sessions([&key("KEEP01", 3), &key("REPL01", 1)])
            .unwrap();

        assert_eq!(
            db.delete_stale(PERSISTED_SESSION_MAX_AGE_SECS, &[])
                .unwrap(),
            2
        );
        assert_eq!(
            db.load_active_full_key("KEEP01").unwrap(),
            Some(key("KEEP01", 3))
        );
        assert_eq!(db.load_active_full_key("REPL01").unwrap(), None);
    }

    #[test]
    fn delete_stale_removes_old_draft_sessions() {
        let db = test_db();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO draft_sessions (draft_code, session_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["OLDDRAFT", "old", 1000u64],
            )
            .unwrap();
        db.save_draft_session("NEWDRAFT", "new").unwrap();

        let deleted = db.delete_stale(86400, &[]).unwrap();
        assert_eq!(deleted, 1);

        let all = db.load_all_drafts().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "NEWDRAFT");
    }

    #[test]
    fn stale_cleanup_spares_retried_draft_rows_and_cleans_everything_else() {
        let aged = |db: &GameDb| {
            let conn = db.conn.lock().unwrap();
            for code in ["A", "B"] {
                conn.execute(
                    "INSERT INTO draft_sessions (draft_code, session_json, updated_at) VALUES (?1, 'old', 1000)",
                    params![code],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES ('G', 'old', 1000)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at) \
                 VALUES ('P', 'peer', 'old', 1000)",
                [],
            )
            .unwrap();
        };
        let drafts = |db: &GameDb| -> Vec<String> {
            let mut codes: Vec<String> = db
                .load_all_drafts()
                .unwrap()
                .into_iter()
                .map(|(code, _)| code)
                .collect();
            codes.sort();
            codes
        };

        // Sparing B keeps exactly B; every other aged row goes as before.
        let db = test_db();
        aged(&db);
        assert_eq!(db.delete_stale(86400, &["B"]).unwrap(), 3);
        assert_eq!(drafts(&db), vec!["B".to_string()]);
        assert!(db.load_all().unwrap().is_empty());
        assert!(db.load_p2p_backup("P").unwrap().is_none());
        // The spared row is still aged: a later cleanup sparing nothing deletes it.
        assert_eq!(db.delete_stale(86400, &[]).unwrap(), 1);
        assert!(drafts(&db).is_empty());

        // Sparing nothing deletes both.
        let db = test_db();
        aged(&db);
        assert_eq!(db.delete_stale(86400, &[]).unwrap(), 4);
        assert!(drafts(&db).is_empty());
    }

    #[test]
    fn a_lifetimes_terminal_display_is_read_by_its_own_generation() {
        let db = test_db();
        let terminal =
            |key: &FullSessionKey, winner: Option<PlayerId>, reason: &str| FullTerminalArtifact {
                key: key.clone(),
                terminal_revision: 2,
                display: TerminalMatchDisplay {
                    winner,
                    reason: reason.to_string(),
                    ranked_result: None,
                },
                recipients: vec![TerminalRecipient {
                    player_id: PlayerId(0),
                    pre_terminal_player_token: "player-0".to_string(),
                    final_view_json: test_final_view_json(0),
                }],
            };
        let first = db.create_full_session_key("TWOGEN").unwrap();
        assert_eq!(first.generation, 1);
        db.save_full_session(&full_snapshot("TWOGEN", 1, 1, None, true))
            .unwrap();
        assert!(db
            .full_terminal_display("TWOGEN", Some(1))
            .unwrap()
            .is_none());
        assert!(db.full_terminal_display("TWOGEN", None).unwrap().is_none());
        db.prepare_full_terminal(&terminal(&first, Some(PlayerId(1)), "Match conceded"))
            .unwrap();

        let second = db.create_full_session_key("TWOGEN").unwrap();
        assert_eq!(second.generation, 2);
        db.save_full_session(&full_snapshot("TWOGEN", 2, 1, None, true))
            .unwrap();
        // The second lifetime is active and has no terminal; the first's is
        // read by its own generation, and is the code's latest terminal.
        assert!(db
            .full_terminal_display("TWOGEN", Some(2))
            .unwrap()
            .is_none());
        let (key, display) = db
            .full_terminal_display("TWOGEN", Some(1))
            .unwrap()
            .unwrap();
        assert_eq!(key, first);
        assert_eq!(display.winner, Some(PlayerId(1)));
        assert_eq!(
            db.full_terminal_display("TWOGEN", None).unwrap().unwrap().0,
            first
        );

        db.prepare_full_terminal(&terminal(&second, None, "Game abandoned"))
            .unwrap();
        let (key, display) = db.full_terminal_display("TWOGEN", None).unwrap().unwrap();
        assert_eq!(key, second);
        assert_eq!(display.winner, None);
        assert_eq!(
            db.full_terminal_display("TWOGEN", Some(1))
                .unwrap()
                .unwrap()
                .1
                .winner,
            Some(PlayerId(1))
        );
        assert!(db.full_terminal_display("OTHER", None).unwrap().is_none());
    }

    #[test]
    fn delete_stale_removes_old_p2p_backups() {
        let db = test_db();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at) \
                 VALUES (?1, ?2, ?3, ?4)",
                params!["OLDBACK", "peer", "old", 1000u64],
            )
            .unwrap();
        db.save_p2p_backup("NEWBACK", "peer", "new").unwrap();

        let deleted = db.delete_stale(86400, &[]).unwrap();
        assert_eq!(deleted, 1);

        assert!(db.load_p2p_backup("OLDBACK").unwrap().is_none());
        assert!(db.load_p2p_backup("NEWBACK").unwrap().is_some());
    }

    #[test]
    fn delete_stale_prunes_every_session_table_and_counts_all() {
        let db = test_db();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["G", "old", 1000u64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO draft_sessions (draft_code, session_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["D", "old", 1000u64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at) \
                 VALUES (?1, ?2, ?3, ?4)",
                params!["B", "peer", "old", 1000u64],
            )
            .unwrap();
        }

        // Fresh rows in each table must survive.
        db.save_session("GNEW", "new").unwrap();
        db.save_draft_session("DNEW", "new").unwrap();
        db.save_p2p_backup("BNEW", "peer", "new").unwrap();

        let deleted = db.delete_stale(86400, &[]).unwrap();
        assert_eq!(deleted, 3);

        assert_eq!(db.load_all().unwrap().len(), 1);
        assert_eq!(db.load_all_drafts().unwrap().len(), 1);
        assert!(db.load_p2p_backup("B").unwrap().is_none());
        assert!(db.load_p2p_backup("BNEW").unwrap().is_some());
    }

    #[test]
    fn stale_cutoff_is_strict_and_terminal_expiry_matches_code_and_generation() {
        let db = test_db();
        {
            let conn = db.conn.lock().unwrap();
            for updated_at in [89u64, 90, 91] {
                let suffix = updated_at.to_string();
                conn.execute(
                    "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES (?1, 'game', ?2)",
                    params![format!("G{suffix}"), updated_at],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO draft_sessions (draft_code, session_json, updated_at) VALUES (?1, 'draft', ?2)",
                    params![format!("D{suffix}"), updated_at],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at)
                     VALUES (?1, 'peer', 'backup', ?2)",
                    params![format!("B{suffix}"), updated_at],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES ('STALE-RECENT-TERM', 'game', 89)",
                [],
            )
            .unwrap();
        }

        insert_terminal_fixture(
            &db,
            "MATCH",
            1,
            89,
            &[
                (0, Some("{\"seat\":0}"), None),
                (1, Some("{\"seat\":1}"), None),
            ],
        );
        insert_terminal_fixture(
            &db,
            "MATCH",
            2,
            91,
            &[
                (0, Some("{\"seat\":0}"), None),
                (1, Some("{\"seat\":1}"), None),
            ],
        );
        insert_terminal_fixture(&db, "MATCH", 3, 90, &[(0, Some("{\"seat\":0}"), None)]);
        insert_terminal_fixture(&db, "OTHER", 1, 91, &[(0, Some("{\"seat\":0}"), None)]);
        insert_terminal_fixture(
            &db,
            "STALE-RECENT-TERM",
            1,
            91,
            &[(0, Some("{\"seat\":0}"), None)],
        );

        // With now=100 and max_age=10, 89 is stale, equality at 90 survives,
        // and 91 is fresh. The session's updated_at does not age its separate
        // recent terminal artifact.
        assert_eq!(db.delete_stale_at(100, 10, &[]).unwrap(), 4);
        assert!(db.load_p2p_backup("B89").unwrap().is_none());
        assert!(db.load_p2p_backup("B90").unwrap().is_some());
        assert!(db.load_p2p_backup("B91").unwrap().is_some());
        assert!(db.load_all().unwrap().iter().all(|(code, _)| code != "G89"));
        assert!(db.load_all().unwrap().iter().any(|(code, _)| code == "G90"));
        assert!(db.load_all().unwrap().iter().any(|(code, _)| code == "G91"));
        assert!(db
            .load_all()
            .unwrap()
            .iter()
            .all(|(code, _)| code != "STALE-RECENT-TERM"));

        let conn = db.conn.lock().unwrap();
        let payloads_for = |code: &str, generation: u64| {
            let mut statement = conn
                .prepare(
                    "SELECT final_view_json FROM terminal_match_delivery
                     WHERE game_code = ?1 AND generation = ?2 ORDER BY player_id",
                )
                .unwrap();
            statement
                .query_map(params![code, generation], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(payloads_for("MATCH", 1), vec![None, None]);
        assert_eq!(
            payloads_for("MATCH", 2),
            vec![
                Some("{\"seat\":0}".to_string()),
                Some("{\"seat\":1}".to_string())
            ]
        );
        assert_eq!(
            payloads_for("MATCH", 3),
            vec![Some("{\"seat\":0}".to_string())]
        );
        assert_eq!(
            payloads_for("OTHER", 1),
            vec![Some("{\"seat\":0}".to_string())]
        );
        assert_eq!(
            payloads_for("STALE-RECENT-TERM", 1),
            vec![Some("{\"seat\":0}".to_string())]
        );
    }

    #[test]
    fn stale_cutoff_saturates_at_zero_and_keeps_timestamp_zero_rows() {
        let db = test_db();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES ('ZERO', 'game', 0)",
                [],
            )
            .unwrap();
        insert_terminal_fixture(
            &db,
            "ZERO-TERM",
            1,
            0,
            &[(0, Some("{\"zero\":true}"), None)],
        );

        // now=5 - max_age=10 saturates to zero; the SQL's strict less-than
        // cutoff keeps a row at the floor.
        assert_eq!(db.delete_stale_at(5, 10, &[]).unwrap(), 0);
        assert_eq!(db.load_all().unwrap().len(), 1);
        let payload: Option<String> = db
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT final_view_json FROM terminal_match_delivery
                 WHERE game_code = 'ZERO-TERM' AND generation = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(payload.as_deref(), Some("{\"zero\":true}"));
    }

    #[test]
    fn stale_cleanup_honors_retention_counts_only_sessions_and_is_idempotent() {
        for retention in [SessionRetention::Multiplayer, SessionRetention::SingleUser] {
            let file = NamedTempFile::new().unwrap();
            let db = GameDb::open(file.path(), retention).unwrap();
            {
                let conn = db.conn.lock().unwrap();
                conn.execute(
                    "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES ('OLDGAME', 'game', 1)",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO draft_sessions (draft_code, session_json, updated_at) VALUES ('OLDDRAFT', 'draft', 1)",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO p2p_draft_backups (draft_code, host_peer_id, snapshot_json, updated_at)
                     VALUES ('OLDBACK', 'peer', 'backup', 1)",
                    [],
                )
                .unwrap();
            }
            insert_terminal_fixture(
                &db,
                "OLDTERM",
                1,
                1,
                &[
                    (0, Some("{\"seat\":0}"), None),
                    (1, None, None),
                    (2, None, Some(77)),
                ],
            );

            let expected_deleted = if retention == SessionRetention::Multiplayer {
                3
            } else {
                0
            };
            assert_eq!(
                db.delete_stale_at(100_000, 86_400, &[]).unwrap(),
                expected_deleted
            );
            assert_eq!(db.delete_stale_at(100_000, 86_400, &[]).unwrap(), 0);

            let session_rows: (usize, usize, usize) = {
                let conn = db.conn.lock().unwrap();
                (
                    conn.query_row("SELECT COUNT(*) FROM game_sessions", [], |row| row.get(0))
                        .unwrap(),
                    conn.query_row("SELECT COUNT(*) FROM draft_sessions", [], |row| row.get(0))
                        .unwrap(),
                    conn.query_row("SELECT COUNT(*) FROM p2p_draft_backups", [], |row| {
                        row.get(0)
                    })
                    .unwrap(),
                )
            };
            if retention == SessionRetention::Multiplayer {
                assert_eq!(session_rows, (0, 0, 0));
            } else {
                assert_eq!(session_rows, (1, 1, 1));
            }

            let conn = db.conn.lock().unwrap();
            let deliveries = {
                let mut statement = conn
                    .prepare(
                        "SELECT player_id, acknowledged_at, final_view_json
                         FROM terminal_match_delivery WHERE game_code = 'OLDTERM' ORDER BY player_id",
                    )
                    .unwrap();
                statement
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, u8>(0)?,
                            row.get::<_, Option<u64>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap()
            };
            assert_eq!(
                deliveries,
                vec![(0, None, None), (1, None, None), (2, Some(77), None)]
            );
        }
    }

    #[test]
    fn failed_terminal_expiry_rolls_back_session_deletes_and_retry_succeeds() {
        let db = test_db();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO game_sessions (game_code, session_json, updated_at) VALUES ('ROLLBACK', 'game', 1)",
                [],
            )
            .unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_terminal_expiry
                 BEFORE UPDATE OF final_view_json ON terminal_match_delivery
                 BEGIN SELECT RAISE(ABORT, 'injected terminal expiry failure'); END;",
            )
            .unwrap();
        }
        insert_terminal_fixture(
            &db,
            "ROLLBACK-TERM",
            1,
            1,
            &[(0, Some("{\"rollback\":true}"), None)],
        );

        assert!(db.delete_stale_at(100_000, 86_400, &[]).is_err());
        assert_eq!(
            db.load_all().unwrap().len(),
            1,
            "the preceding DELETE rolled back"
        );
        let payload_after_failure: Option<String> = db
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT final_view_json FROM terminal_match_delivery WHERE game_code = 'ROLLBACK-TERM'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            payload_after_failure.as_deref(),
            Some("{\"rollback\":true}")
        );

        db.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_terminal_expiry;")
            .unwrap();
        assert_eq!(db.delete_stale_at(100_000, 86_400, &[]).unwrap(), 1);
        assert!(db.load_all().unwrap().is_empty());
        let payload_after_retry: Option<String> = db
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT final_view_json FROM terminal_match_delivery WHERE game_code = 'ROLLBACK-TERM'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(payload_after_retry, None);
    }

    #[test]
    fn prepared_terminal_payload_expires_but_authenticated_metadata_survives_reopen() {
        let file = NamedTempFile::new().unwrap();
        let snapshot = full_snapshot("EXPIRE1", 1, 1, None, true);
        let db = GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap();
        db.save_full_session(&snapshot).unwrap();
        let artifact = FullTerminalArtifact {
            key: snapshot.key.clone(),
            terminal_revision: 2,
            display: TerminalMatchDisplay {
                winner: Some(PlayerId(1)),
                reason: "Match ended".to_string(),
                ranked_result: None,
            },
            recipients: vec![
                TerminalRecipient {
                    player_id: PlayerId(0),
                    pre_terminal_player_token: "expiry-player-0".to_string(),
                    final_view_json: test_final_view_json(0),
                },
                TerminalRecipient {
                    player_id: PlayerId(1),
                    pre_terminal_player_token: "expiry-player-1".to_string(),
                    final_view_json: test_final_view_json(1),
                },
            ],
        };
        assert_eq!(
            db.prepare_full_terminal(&artifact).unwrap(),
            PrepareFullTerminalDisposition::Prepared
        );
        let request = TerminalBootstrapRequest {
            key: snapshot.key.clone(),
            player_token: "expiry-player-0".to_string(),
            request_id: "expiry-bootstrap".to_string(),
        };
        let prepared = db.bootstrap_terminal_delivery(&request).unwrap().unwrap();
        assert_eq!(
            prepared.final_view.as_ref().unwrap().get(),
            test_final_view_json(0)
        );
        let credential = prepared.credential.clone();
        let delivery_id = prepared.delivery_id.clone();

        let original_metadata = {
            let conn = db.conn.lock().unwrap();
            conn.query_row(
                "SELECT terminal_revision, artifact_digest, display_json, created_at
                 FROM terminal_match_results WHERE game_code = ?1 AND generation = ?2",
                params![snapshot.key.game_code, snapshot.key.generation],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, u64>(3)?,
                    ))
                },
            )
            .unwrap()
        };
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE terminal_match_results SET created_at = 1 WHERE game_code = ?1 AND generation = ?2",
                params![snapshot.key.game_code, snapshot.key.generation],
            )
            .unwrap();
        assert_eq!(
            db.delete_stale(PERSISTED_SESSION_MAX_AGE_SECS, &[])
                .unwrap(),
            0
        );

        let expired = db.read_terminal_result(&credential).unwrap().unwrap();
        assert_eq!(expired.delivery_id, delivery_id);
        assert_eq!(expired.display.reason, "Match ended");
        assert!(expired.final_view.is_none());
        assert!(db
            .bootstrap_terminal_delivery(&TerminalBootstrapRequest {
                player_token: "wrong-token".to_string(),
                request_id: "wrong-expired-token".to_string(),
                ..request.clone()
            })
            .unwrap()
            .is_none());
        assert!(db
            .read_terminal_result(&TerminalCredential("wrong-credential".to_string()))
            .unwrap()
            .is_none());
        drop(db);

        let reopened = GameDb::open(file.path(), SessionRetention::Multiplayer).unwrap();
        let recovered = reopened.read_terminal_result(&credential).unwrap().unwrap();
        assert_eq!(recovered.key, snapshot.key);
        assert_eq!(recovered.terminal_revision, artifact.terminal_revision);
        assert_eq!(recovered.delivery_id, delivery_id);
        assert_eq!(recovered.credential, credential);
        assert_eq!(recovered.display.reason, "Match ended");
        assert!(recovered.final_view.is_none());
        let late_bootstrap = reopened
            .bootstrap_terminal_delivery(&request)
            .unwrap()
            .unwrap();
        assert_eq!(late_bootstrap.delivery_id, delivery_id);
        assert!(late_bootstrap.final_view.is_none());
        assert!(matches!(
            reopened.bootstrap_terminal_delivery(&TerminalBootstrapRequest {
                key: snapshot.key.clone(),
                player_token: "expiry-player-1".to_string(),
                request_id: "expiry-bootstrap".to_string(),
            }),
            Err(rusqlite::Error::InvalidQuery)
        ));

        assert_eq!(
            reopened.prepare_full_terminal(&artifact).unwrap(),
            PrepareFullTerminalDisposition::AlreadyPrepared
        );
        assert!(reopened
            .read_terminal_result(&credential)
            .unwrap()
            .unwrap()
            .final_view
            .is_none());
        assert!(reopened
            .ack_terminal_delivery(&delivery_id, &credential)
            .unwrap());
        assert!(reopened
            .ack_terminal_delivery(&delivery_id, &credential)
            .unwrap());

        let conn = reopened.conn.lock().unwrap();
        let final_metadata = conn
            .query_row(
                "SELECT terminal_revision, artifact_digest, display_json, created_at
                 FROM terminal_match_results WHERE game_code = ?1 AND generation = ?2",
                params![snapshot.key.game_code, snapshot.key.generation],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, u64>(3)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(final_metadata.0, original_metadata.0);
        assert_eq!(final_metadata.1, original_metadata.1);
        assert_eq!(final_metadata.2, original_metadata.2);
        assert_eq!(
            final_metadata.3, 1,
            "replay did not refresh the expiry clock"
        );
        let delivery_metadata = conn
            .query_row(
                "SELECT delivery_id, pre_terminal_token_verifier, credential_verifier,
                        acknowledged_at, final_view_json
                 FROM terminal_match_delivery WHERE game_code = ?1 AND generation = ?2 AND player_id = 0",
                params![snapshot.key.game_code, snapshot.key.generation],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<u64>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(delivery_metadata.0, delivery_id.0);
        assert_eq!(delivery_metadata.1, verifier("expiry-player-0"));
        assert_eq!(delivery_metadata.2, verifier(&credential.0));
        assert!(
            delivery_metadata.3.is_some(),
            "expiry itself did not acknowledge"
        );
        assert_eq!(delivery_metadata.4, None);
        let bootstrap_count: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM terminal_bootstrap_requests
                 WHERE request_id = 'expiry-bootstrap' AND game_code = ?1 AND generation = ?2 AND player_id = 0",
                params![snapshot.key.game_code, snapshot.key.generation],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            bootstrap_count, 1,
            "the original bootstrap binding survived"
        );
    }
}
