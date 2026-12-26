//! Queue matchmaking state for the lobby broker.
//!
//! Pure and serde-serializable so the Durable Object snapshot carries it.
//! Entries are connection-bound by the broker (`ConnState.queue_id`); this
//! module only owns the waiting list and matched pairs.

use serde::{Deserialize, Serialize};

use crate::broker::{check_build_commit, BuildCommitCheck};
use crate::env::BrokerEnv;
use crate::protocol::{QueueFormatCount, QueueMatchView};
use engine::types::format::GameFormat;

/// A matched pair that never gets a game code is dropped after this long.
pub const QUEUE_PAIR_TTL_MS: u64 = 45_000;
/// Hard cap on queued entries, mirroring the lobby's bounded-growth posture.
pub const MAX_QUEUE_ENTRIES: usize = 256;

/// The formats the v1 queue flow implements: the nine two-player constructed
/// formats the client advertises. `Limited` and every custom/multiplayer format
/// stay out of the bounded queue registry.
pub fn is_supported_queue_format(format: GameFormat) -> bool {
    matches!(
        format,
        GameFormat::Standard
            | GameFormat::Pioneer
            | GameFormat::Modern
            | GameFormat::Premodern
            | GameFormat::Pauper
            | GameFormat::Legacy
            | GameFormat::Vintage
            | GameFormat::Historic
            | GameFormat::Timeless
    )
}

/// Instance default: public queue matches decks without Universes Beyond cards.
/// A player opts in by sending `only_face_no_ub: false`.
fn default_only_face_no_ub() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueEntry {
    pub queue_id: String,
    /// Secret returned only to the owner in `QueueJoined`; the host presents
    /// it in `ClaimQueueMatch` to prove it owns the host role.
    pub claim_token: String,
    pub format: GameFormat,
    pub display_name: String,
    /// The build commit accepted at `ClientHello`; pairing applies the same
    /// room-join compatibility rule before two clients are matched.
    #[serde(default)]
    pub build_commit: String,
    pub joined_at_ms: u64,
    pub state: QueueEntryState,
    /// Matching preference, on by default: only match an opponent whose deck
    /// has no Universes Beyond cards. False is the explicit UB opt-in.
    #[serde(default = "default_only_face_no_ub")]
    pub only_face_no_ub: bool,
    /// Whether this player's deck contains a Universes Beyond card. Sent by
    /// the client because the broker does not validate decks; the room's
    /// engine gate remains the authority on legality.
    #[serde(default)]
    pub deck_has_ub: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum QueueEntryState {
    Waiting,
    Matched { pair_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuePair {
    pub pair_id: String,
    pub format: GameFormat,
    pub host_queue_id: String,
    pub guest_queue_id: String,
    pub host_name: String,
    pub guest_name: String,
    pub host_claim_token: String,
    pub game_code: Option<String>,
    pub created_at_ms: u64,
}

impl QueuePair {
    pub fn view(&self) -> QueueMatchView {
        QueueMatchView {
            pair_id: self.pair_id.clone(),
            format: self.format,
            host_queue_id: self.host_queue_id.clone(),
            guest_queue_id: self.guest_queue_id.clone(),
            host_name: self.host_name.clone(),
            guest_name: self.guest_name.clone(),
            game_code: self.game_code.clone(),
        }
    }
}

/// Usage counters for the public-queue Universes Beyond preference. Clean
/// decks are the default; `allow_ub_joins` counts explicit opt-ins
/// (`only_face_no_ub: false`). Review after ~2 months: if the opt-in is
/// unused, keep the clean default; wait metrics still cover clean seekers.
/// `joins`/`matches`/`abandons` count entries playing under clean mode.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuePrefUsage {
    pub joins: u64,
    pub matches: u64,
    pub abandons: u64,
    pub wait_ms_total: u64,
    pub wait_samples: u64,
    #[serde(default)]
    pub allow_ub_joins: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct QueueManager {
    entries: Vec<QueueEntry>,
    pairs: Vec<QueuePair>,
    #[serde(default)]
    pub pref_usage: QueuePrefUsage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueJoinOutcome {
    pub entry: QueueEntry,
    pub pair: Option<QueuePair>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimHostError {
    NotFound,
    /// The pair was at or past its deadline and has been removed; the broker
    /// still owes subscribers an expiry cancellation for this pair.
    Expired(Box<QueuePair>),
    InvalidToken,
    AlreadyHasCode,
}

impl ClaimHostError {
    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "queue match not found".to_string(),
            Self::Expired(_) => "queue match has expired".to_string(),
            Self::InvalidToken => "queue match claim token is invalid".to_string(),
            Self::AlreadyHasCode => "queue match already has a game code".to_string(),
        }
    }
}

impl std::fmt::Display for ClaimHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

pub enum QueueLeaveOutcome {
    Missing,
    Removed {
        cancelled_pair: Option<Box<QueuePair>>,
        /// A survivor requeued by this removal may immediately pair with an
        /// already-waiting compatible opponent.
        replacement_pair: Option<Box<QueuePair>>,
    },
}

impl QueueManager {
    pub fn join(
        &mut self,
        format: GameFormat,
        display_name: String,
        build_commit: String,
        env: &impl BrokerEnv,
    ) -> Result<QueueJoinOutcome, String> {
        self.join_with_prefs(format, display_name, build_commit, true, false, env)
    }

    pub fn join_with_prefs(
        &mut self,
        format: GameFormat,
        display_name: String,
        build_commit: String,
        only_face_no_ub: bool,
        deck_has_ub: bool,
        env: &impl BrokerEnv,
    ) -> Result<QueueJoinOutcome, String> {
        if !is_supported_queue_format(format) {
            return Err("queue format is not supported".to_string());
        }
        if self.entries.len() >= MAX_QUEUE_ENTRIES {
            return Err("queue is full".to_string());
        }
        if only_face_no_ub && deck_has_ub {
            return Err(
                "deck contains Universes Beyond cards; enable Universes Beyond to use it"
                    .to_string(),
            );
        }
        if only_face_no_ub {
            self.pref_usage.joins += 1;
        } else {
            self.pref_usage.allow_ub_joins += 1;
        }
        let entry = QueueEntry {
            queue_id: env.new_token(),
            claim_token: env.new_token(),
            format,
            display_name,
            build_commit,
            joined_at_ms: env.now_ms(),
            only_face_no_ub,
            deck_has_ub,
            state: QueueEntryState::Waiting,
        };
        self.entries.push(entry.clone());
        let pair = self.try_match(format, env);
        let entry = self
            .entries
            .iter()
            .find(|e| e.queue_id == entry.queue_id)
            .cloned()
            .expect("just pushed");
        Ok(QueueJoinOutcome { entry, pair })
    }

    fn try_match(&mut self, format: GameFormat, env: &impl BrokerEnv) -> Option<QueuePair> {
        let waiting: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.format == format && e.state == QueueEntryState::Waiting)
            .map(|(index, _)| index)
            .collect();
        let mut chosen: Option<(usize, usize)> = None;
        'outer: for a in 0..waiting.len() {
            for b in (a + 1)..waiting.len() {
                let host = &self.entries[waiting[a]];
                let guest = &self.entries[waiting[b]];
                if check_build_commit(&host.build_commit, &guest.build_commit)
                    == BuildCommitCheck::Allow
                    && !(host.only_face_no_ub && guest.deck_has_ub)
                    && !(guest.only_face_no_ub && host.deck_has_ub)
                {
                    chosen = Some((waiting[a], waiting[b]));
                    break 'outer;
                }
            }
        }
        let (host_index, guest_index) = chosen?;
        let host = self.entries[host_index].clone();
        let guest = self.entries[guest_index].clone();
        if host.only_face_no_ub || guest.only_face_no_ub {
            self.pref_usage.matches += 1;
            let waited = env.now_ms().saturating_sub(if host.only_face_no_ub {
                host.joined_at_ms
            } else {
                guest.joined_at_ms
            });
            self.pref_usage.wait_ms_total = self.pref_usage.wait_ms_total.saturating_add(waited);
            self.pref_usage.wait_samples += 1;
        }
        let pair = QueuePair {
            pair_id: env.new_token(),
            format,
            host_queue_id: host.queue_id.clone(),
            guest_queue_id: guest.queue_id.clone(),
            host_name: host.display_name.clone(),
            guest_name: guest.display_name.clone(),
            host_claim_token: host.claim_token.clone(),
            game_code: None,
            created_at_ms: env.now_ms(),
        };
        for entry in &mut self.entries {
            if entry.queue_id == host.queue_id || entry.queue_id == guest.queue_id {
                entry.state = QueueEntryState::Matched {
                    pair_id: pair.pair_id.clone(),
                };
            }
        }
        self.pairs.push(pair.clone());
        Some(pair)
    }

    pub fn leave(&mut self, queue_id: &str, env: &impl BrokerEnv) -> QueueLeaveOutcome {
        let Some(pos) = self.entries.iter().position(|e| e.queue_id == queue_id) else {
            return QueueLeaveOutcome::Missing;
        };
        let entry = self.entries.remove(pos);
        if entry.only_face_no_ub && entry.state == QueueEntryState::Waiting {
            self.pref_usage.abandons += 1;
        }
        let mut cancelled_pair = None;
        if let QueueEntryState::Matched { pair_id } = entry.state {
            if let Some(pair_pos) = self.pairs.iter().position(|p| p.pair_id == pair_id) {
                let pair = self.pairs.remove(pair_pos);
                let other_id = if pair.host_queue_id == queue_id {
                    &pair.guest_queue_id
                } else {
                    &pair.host_queue_id
                };
                if let Some(other) = self.entries.iter_mut().find(|e| e.queue_id == *other_id) {
                    other.state = QueueEntryState::Waiting;
                }
                cancelled_pair = Some(Box::new(pair));
            }
        }
        let replacement_pair = cancelled_pair
            .as_ref()
            .and_then(|pair| self.try_match(pair.format, env))
            .map(Box::new);
        QueueLeaveOutcome::Removed {
            cancelled_pair,
            replacement_pair,
        }
    }

    pub fn pair(&self, pair_id: &str) -> Option<&QueuePair> {
        self.pairs.iter().find(|pair| pair.pair_id == pair_id)
    }

    pub fn claim_host(
        &mut self,
        pair_id: &str,
        claim_token: &str,
        game_code: &str,
        now_ms: u64,
    ) -> Result<QueuePair, ClaimHostError> {
        let Some(pair_pos) = self.pairs.iter().position(|p| p.pair_id == pair_id) else {
            return Err(ClaimHostError::NotFound);
        };
        let pair = &mut self.pairs[pair_pos];
        if pair.host_claim_token != claim_token {
            return Err(ClaimHostError::InvalidToken);
        }
        if let Some(existing) = &pair.game_code {
            if existing == game_code {
                return Ok(pair.clone());
            }
            return Err(ClaimHostError::AlreadyHasCode);
        }
        if now_ms.saturating_sub(pair.created_at_ms) >= QUEUE_PAIR_TTL_MS {
            let pair = self.pairs.remove(pair_pos);
            self.entries
                .retain(|e| e.queue_id != pair.host_queue_id && e.queue_id != pair.guest_queue_id);
            return Err(ClaimHostError::Expired(Box::new(pair)));
        }
        pair.game_code = Some(game_code.to_string());
        let pair = pair.clone();
        self.entries
            .retain(|e| e.queue_id != pair.host_queue_id && e.queue_id != pair.guest_queue_id);
        Ok(pair)
    }

    /// Drop pairs older than [`QUEUE_PAIR_TTL_MS`] and their entries.
    pub fn expire(&mut self, now_ms: u64) -> Vec<QueuePair> {
        let mut expired = Vec::new();
        let mut keep = Vec::new();
        for pair in self.pairs.drain(..) {
            if now_ms.saturating_sub(pair.created_at_ms) >= QUEUE_PAIR_TTL_MS {
                self.entries.retain(|e| {
                    e.queue_id != pair.host_queue_id && e.queue_id != pair.guest_queue_id
                });
                // A claimed pair has already been handed to a live room; the
                // TTL only bounds an unclaimed match, so retire it silently.
                if pair.game_code.is_none() {
                    expired.push(pair);
                }
            } else {
                keep.push(pair);
            }
        }
        self.pairs = keep;
        expired
    }

    pub fn counts(&self) -> Vec<QueueFormatCount> {
        let mut counts: Vec<QueueFormatCount> = Vec::new();
        for entry in &self.entries {
            if entry.state != QueueEntryState::Waiting {
                continue;
            }
            if let Some(row) = counts.iter_mut().find(|c| c.format == entry.format) {
                row.waiting += 1;
            } else {
                counts.push(QueueFormatCount {
                    format: entry.format,
                    waiting: 1,
                });
            }
        }
        counts
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.pairs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::BrokerEnv;

    struct FakeEnv {
        now: std::cell::Cell<u64>,
        next: std::cell::Cell<u64>,
    }
    impl FakeEnv {
        fn new() -> Self {
            Self {
                now: std::cell::Cell::new(1_000),
                next: std::cell::Cell::new(0),
            }
        }
        fn set_now(&self, now: u64) {
            self.now.set(now);
        }
    }
    impl BrokerEnv for FakeEnv {
        fn now_ms(&self) -> u64 {
            self.now.get()
        }
        fn new_token(&self) -> String {
            let n = self.next.get();
            self.next.set(n + 1);
            format!("tok-{n}")
        }
        fn new_game_code(&self) -> String {
            "ABC123".to_string()
        }
    }

    fn join(
        q: &mut QueueManager,
        env: &FakeEnv,
        format: GameFormat,
        name: &str,
        build: &str,
    ) -> QueueJoinOutcome {
        q.join(format, name.into(), build.into(), env).unwrap()
    }

    #[test]
    fn two_same_format_players_match_oldest_as_host() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        assert!(first.pair.is_none());
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.expect("second join matches");
        assert_eq!(pair.host_name, "Alice");
        assert_eq!(pair.guest_name, "Bob");
        assert_eq!(pair.host_queue_id, first.entry.queue_id);
        assert_eq!(pair.guest_queue_id, second.entry.queue_id);
        assert!(q.counts().is_empty(), "matched entries are not waiting");
    }

    #[test]
    fn different_formats_do_not_match() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Modern, "Bob", "");
        assert!(second.pair.is_none());
        assert_eq!(q.counts().len(), 2);
    }

    #[test]
    fn leaving_a_matched_pair_requeues_the_other_player() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.unwrap();
        let out = q.leave(&first.entry.queue_id, &env);
        let QueueLeaveOutcome::Removed {
            cancelled_pair,
            replacement_pair,
        } = out
        else {
            panic!("expected removed");
        };
        assert_eq!(cancelled_pair.unwrap().pair_id, pair.pair_id);
        assert!(replacement_pair.is_none());
        assert_eq!(q.counts().len(), 1);
        assert_eq!(q.counts()[0].waiting, 1);
    }

    #[test]
    fn leaving_a_matched_pair_pairs_the_survivor_with_an_existing_waiter() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.unwrap();
        let third = join(&mut q, &env, GameFormat::Standard, "Carol", "");
        assert!(third.pair.is_none());
        let out = q.leave(&second.entry.queue_id, &env);
        let QueueLeaveOutcome::Removed {
            cancelled_pair,
            replacement_pair,
        } = out
        else {
            panic!("expected removed");
        };
        assert_eq!(cancelled_pair.unwrap().pair_id, pair.pair_id);
        let replacement = replacement_pair.expect("survivor pairs with Carol");
        assert_eq!(replacement.host_name, "Alice");
        assert_eq!(replacement.guest_name, "Carol");
        assert_eq!(replacement.host_queue_id, first.entry.queue_id);
        assert_eq!(replacement.guest_queue_id, third.entry.queue_id);
    }

    #[test]
    fn claim_host_requires_the_private_token_and_sets_game_code() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.unwrap();
        assert!(q
            .claim_host(&pair.pair_id, "wrong", "ABC123", env.now_ms())
            .is_err());
        let claimed = q
            .claim_host(
                &pair.pair_id,
                &first.entry.claim_token,
                "ABC123",
                env.now_ms(),
            )
            .unwrap();
        assert_eq!(claimed.game_code.as_deref(), Some("ABC123"));
        assert!(q
            .claim_host(
                &pair.pair_id,
                &first.entry.claim_token,
                "ABC123",
                env.now_ms()
            )
            .is_ok());
        assert!(q.entries.is_empty(), "claim settles both queue memberships");
    }

    #[test]
    fn claim_host_rejects_a_claim_at_or_after_the_pair_deadline() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.unwrap();
        env.set_now(1_000 + QUEUE_PAIR_TTL_MS);
        assert!(matches!(
            q.claim_host(
                &pair.pair_id,
                &first.entry.claim_token,
                "ABC123",
                env.now_ms()
            ),
            Err(ClaimHostError::Expired(_))
        ));
        assert!(q.pairs.is_empty());
        assert!(q.entries.is_empty());
    }

    #[test]
    fn expire_drops_stale_pairs_and_entries() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        join(&mut q, &env, GameFormat::Standard, "Alice", "");
        join(&mut q, &env, GameFormat::Standard, "Bob", "");
        env.set_now(1_000 + QUEUE_PAIR_TTL_MS);
        let expired = q.expire(env.now_ms());
        assert_eq!(expired.len(), 1);
        assert!(q.counts().is_empty());
        assert!(q.entries.is_empty());
        assert!(q.pairs.is_empty());
    }

    #[test]
    fn claimed_pair_expires_silently_and_duplicate_claim_stays_idempotent_past_ttl() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = join(&mut q, &env, GameFormat::Standard, "Alice", "");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "");
        let pair = second.pair.unwrap();
        let claimed = q
            .claim_host(
                &pair.pair_id,
                &first.entry.claim_token,
                "ABC123",
                env.now_ms(),
            )
            .unwrap();
        assert_eq!(claimed.game_code.as_deref(), Some("ABC123"));
        env.set_now(1_000 + QUEUE_PAIR_TTL_MS);
        assert_eq!(
            q.claim_host(
                &pair.pair_id,
                &first.entry.claim_token,
                "ABC123",
                env.now_ms(),
            )
            .unwrap()
            .game_code
            .as_deref(),
            Some("ABC123")
        );
        assert!(q.expire(env.now_ms()).is_empty());
        assert!(q.pairs.is_empty());
        assert!(q.entries.is_empty());
    }

    #[test]
    fn mismatched_build_waiter_is_skipped_for_a_later_compatible_one() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let old = join(&mut q, &env, GameFormat::Standard, "Alice", "build-a");
        let second = join(&mut q, &env, GameFormat::Standard, "Bob", "build-b");
        assert!(second.pair.is_none());
        let third = join(&mut q, &env, GameFormat::Standard, "Carol", "build-a");
        let pair = third.pair.expect("Carol matches the compatible waiter");
        assert_eq!(pair.host_name, "Alice");
        assert_eq!(pair.guest_name, "Carol");
        assert_eq!(pair.host_queue_id, old.entry.queue_id);
        assert_eq!(pair.guest_queue_id, third.entry.queue_id);
        assert_eq!(q.counts().len(), 1, "Bob remains waiting");
    }

    #[test]
    fn unsupported_formats_are_refused_without_changing_state() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        assert!(q
            .join(GameFormat::Limited, "Alice".into(), String::new(), &env)
            .is_err());
        assert!(q.is_empty());
    }

    #[test]
    fn clean_default_and_ub_opt_in_matches_on_deck_contents() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();

        // Default join is clean (non-UB), and a default clean deck refuses an
        // explicit allow-UB deck.
        let clean_a = q
            .join(GameFormat::Pauper, "CleanA".into(), "build".into(), &env)
            .unwrap();
        assert!(
            clean_a.entry.only_face_no_ub,
            "non-UB is the broker default"
        );
        let ub = q
            .join_with_prefs(
                GameFormat::Pauper,
                "UB".into(),
                "build".into(),
                false,
                true,
                &env,
            )
            .unwrap();
        assert!(ub.pair.is_none(), "clean default skips the UB deck");
        assert_eq!(q.pref_usage.allow_ub_joins, 1);

        // A second default clean deck pairs with the first, not the UB deck.
        let clean_b = q
            .join(GameFormat::Pauper, "CleanB".into(), "build".into(), &env)
            .unwrap();
        let pair = clean_b.pair.expect("clean defaults pair");
        assert_eq!(pair.host_name, "CleanA");
        assert_eq!(pair.guest_name, "CleanB");

        // Two explicit allow-UB players pair.
        let allow_clean = q
            .join_with_prefs(
                GameFormat::Pauper,
                "AllowClean".into(),
                "build".into(),
                false,
                false,
                &env,
            )
            .unwrap();
        let pair = allow_clean
            .pair
            .expect("allow-UB opt-in pairs with the UB deck");
        assert_eq!(pair.host_name, "UB");
        assert_eq!(pair.guest_name, "AllowClean");
        assert_eq!(q.pref_usage.allow_ub_joins, 2);

        // A clean-seeking player (now the default) matches a clean deck even
        // when that owner never touched the setting (join() supplies default true).
        let seeker = q
            .join_with_prefs(
                GameFormat::Pauper,
                "Seeker".into(),
                "build".into(),
                true,
                false,
                &env,
            )
            .unwrap();
        assert!(seeker.pair.is_none());
        let clean_default = q
            .join(
                GameFormat::Pauper,
                "CleanDefault".into(),
                "build".into(),
                &env,
            )
            .unwrap();
        let pair = clean_default.pair.expect("clean deck is compatible");
        assert_eq!(pair.host_name, "Seeker");
        assert_eq!(pair.guest_name, "CleanDefault");

        // A contradictory default-clean + UB-deck join is refused by name.
        let bad = q.join_with_prefs(
            GameFormat::Pauper,
            "Bad".into(),
            "build".into(),
            true,
            true,
            &env,
        );
        assert!(
            bad.as_ref().is_err_and(|e| e.contains("Universes Beyond")),
            "{bad:?}"
        );
        assert!(q
            .join_with_prefs(
                GameFormat::Pauper,
                "Bad2".into(),
                "build".into(),
                true,
                true,
                &env
            )
            .is_err());
    }

    #[test]
    fn snapshot_roundtrip_preserves_entries_and_pairs() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        join(&mut q, &env, GameFormat::Standard, "Alice", "build-a");
        join(&mut q, &env, GameFormat::Standard, "Bob", "build-a");
        let json = serde_json::to_string(&q).unwrap();
        let back: QueueManager = serde_json::from_str(&json).unwrap();
        assert_eq!(q, back);
    }
}
