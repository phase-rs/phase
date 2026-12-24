//! Queue matchmaking state for the lobby broker.
//!
//! Pure and serde-serializable so the Durable Object snapshot carries it.
//! Entries are connection-bound by the broker (`ConnState.queue_id`); this
//! module only owns the waiting list and matched pairs.

use serde::{Deserialize, Serialize};

use crate::env::BrokerEnv;
use crate::protocol::{QueueFormatCount, QueueMatchView};
use engine::types::format::GameFormat;

/// A matched pair that never gets a game code is dropped after this long.
pub const QUEUE_PAIR_TTL_MS: u64 = 45_000;
/// Hard cap on queued entries, mirroring the lobby's bounded-growth posture.
pub const MAX_QUEUE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueEntry {
    pub queue_id: String,
    /// Secret returned only to the owner in `QueueJoined`; the host presents
    /// it in `ClaimQueueMatch` to prove it owns the host role.
    pub claim_token: String,
    pub format: GameFormat,
    pub display_name: String,
    pub joined_at_ms: u64,
    pub state: QueueEntryState,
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

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct QueueManager {
    entries: Vec<QueueEntry>,
    pairs: Vec<QueuePair>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueJoinOutcome {
    pub entry: QueueEntry,
    pub pair: Option<QueuePair>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueLeaveOutcome {
    pub removed: bool,
    pub cancelled_pair: Option<QueuePair>,
}

impl QueueManager {
    pub fn join(
        &mut self,
        format: GameFormat,
        display_name: String,
        env: &impl BrokerEnv,
    ) -> Result<QueueJoinOutcome, String> {
        if self.entries.len() >= MAX_QUEUE_ENTRIES {
            return Err("queue is full".to_string());
        }
        let entry = QueueEntry {
            queue_id: env.new_token(),
            claim_token: env.new_token(),
            format,
            display_name,
            joined_at_ms: env.now_ms(),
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
        let waiting: Vec<QueueEntry> = self
            .entries
            .iter()
            .filter(|e| e.format == format && e.state == QueueEntryState::Waiting)
            .cloned()
            .collect();
        if waiting.len() < 2 {
            return None;
        }
        let host = &waiting[0];
        let guest = &waiting[1];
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

    pub fn leave(&mut self, queue_id: &str) -> QueueLeaveOutcome {
        let Some(pos) = self.entries.iter().position(|e| e.queue_id == queue_id) else {
            return QueueLeaveOutcome {
                removed: false,
                cancelled_pair: None,
            };
        };
        let entry = self.entries.remove(pos);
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
                cancelled_pair = Some(pair);
            }
        }
        QueueLeaveOutcome {
            removed: true,
            cancelled_pair,
        }
    }

    pub fn claim_host(
        &mut self,
        pair_id: &str,
        claim_token: &str,
        game_code: &str,
    ) -> Result<QueuePair, String> {
        let Some(pair) = self.pairs.iter_mut().find(|p| p.pair_id == pair_id) else {
            return Err("queue match not found".to_string());
        };
        if pair.host_claim_token != claim_token {
            return Err("queue match claim token is invalid".to_string());
        }
        if let Some(existing) = &pair.game_code {
            if existing == game_code {
                return Ok(pair.clone());
            }
            return Err("queue match already has a game code".to_string());
        }
        pair.game_code = Some(game_code.to_string());
        let pair = pair.clone();
        self.entries.retain(|e| e.queue_id != pair.host_queue_id);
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
                expired.push(pair);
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

    #[test]
    fn two_same_format_players_match_oldest_as_host() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        assert!(first.pair.is_none());
        let second = q.join(GameFormat::Standard, "Bob".into(), &env).unwrap();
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
        q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        let second = q.join(GameFormat::Modern, "Bob".into(), &env).unwrap();
        assert!(second.pair.is_none());
        assert_eq!(q.counts().len(), 2);
    }

    #[test]
    fn leaving_a_matched_pair_requeues_the_other_player() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        let second = q.join(GameFormat::Standard, "Bob".into(), &env).unwrap();
        let pair = second.pair.unwrap();
        let out = q.leave(&first.entry.queue_id);
        assert!(out.removed);
        assert_eq!(out.cancelled_pair.unwrap().pair_id, pair.pair_id);
        assert_eq!(q.counts().len(), 1);
        assert_eq!(q.counts()[0].waiting, 1);
    }

    #[test]
    fn claim_host_requires_the_private_token_and_sets_game_code() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        let first = q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        let second = q.join(GameFormat::Standard, "Bob".into(), &env).unwrap();
        let pair = second.pair.unwrap();
        assert!(q.claim_host(&pair.pair_id, "wrong", "ABC123").is_err());
        let claimed = q
            .claim_host(&pair.pair_id, &first.entry.claim_token, "ABC123")
            .unwrap();
        assert_eq!(claimed.game_code.as_deref(), Some("ABC123"));
        assert!(q
            .claim_host(&pair.pair_id, &first.entry.claim_token, "ABC123")
            .is_ok());
    }

    #[test]
    fn expire_drops_stale_pairs_and_entries() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        q.join(GameFormat::Standard, "Bob".into(), &env).unwrap();
        env.set_now(1_000 + QUEUE_PAIR_TTL_MS);
        let expired = q.expire(env.now_ms());
        assert_eq!(expired.len(), 1);
        assert!(q.counts().is_empty());
    }

    #[test]
    fn snapshot_roundtrip_preserves_entries_and_pairs() {
        let env = FakeEnv::new();
        let mut q = QueueManager::default();
        q.join(GameFormat::Standard, "Alice".into(), &env).unwrap();
        q.join(GameFormat::Standard, "Bob".into(), &env).unwrap();
        let json = serde_json::to_string(&q).unwrap();
        let back: QueueManager = serde_json::from_str(&json).unwrap();
        assert_eq!(q, back);
    }
}
