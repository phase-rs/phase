//! One admission follows a command from its raw frame through handler completion.
//! Both bounded queues share these limits; decoding does not replenish capacity.
//! Frames the retained budget cannot hold are refused, never retained.

use std::sync::Arc;

use parking_lot::Mutex;

pub(crate) const MAX_COMMANDS: usize = 64;
pub(crate) const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
/// Over-budget frames in flight to the decoder for refusal; each is at most
/// `MAX_WS_MESSAGE_BYTES`, so the count also bounds their bytes.
pub(crate) const MAX_REFUSAL_TRANSIT: usize = 8;
pub(crate) const MAX_INGRESS_FRAMES: usize = MAX_COMMANDS + MAX_REFUSAL_TRANSIT;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub(crate) commands: usize,
    pub(crate) payload_bytes: usize,
    pub(crate) refusal_transit: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Limit {
    Commands,
    PayloadBytes,
    RefusalTransit,
}

/// Which counter an admission holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pool {
    /// Retained through handler completion.
    Retained,
    /// Held only until the decoder refuses or discards the frame.
    RefusalTransit,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct IngressBudget(Arc<Mutex<Usage>>);

impl IngressBudget {
    pub(crate) fn admit(&self, payload_bytes: usize) -> Result<Admission, Limit> {
        let mut usage = self.0.lock();
        if usage.commands >= MAX_COMMANDS {
            return Err(Limit::Commands);
        }
        if payload_bytes > MAX_PAYLOAD_BYTES - usage.payload_bytes {
            return Err(Limit::PayloadBytes);
        }
        usage.commands += 1;
        usage.payload_bytes += payload_bytes;
        Ok(Admission {
            budget: self.clone(),
            payload_bytes,
            pool: Pool::Retained,
        })
    }

    /// Admit a frame the retained budget refused, for refusal or discard only.
    pub(crate) fn admit_for_refusal(&self) -> Result<Admission, Limit> {
        let mut usage = self.0.lock();
        if usage.refusal_transit >= MAX_REFUSAL_TRANSIT {
            return Err(Limit::RefusalTransit);
        }
        usage.refusal_transit += 1;
        Ok(Admission {
            budget: self.clone(),
            payload_bytes: 0,
            pool: Pool::RefusalTransit,
        })
    }

    pub(crate) fn usage(&self) -> Usage {
        *self.0.lock()
    }
}

#[derive(Debug)]
pub(crate) struct Admission {
    budget: IngressBudget,
    payload_bytes: usize,
    pool: Pool,
}

impl Admission {
    pub(crate) fn pool(&self) -> Pool {
        self.pool
    }

    pub(crate) fn synthetic() -> Self {
        IngressBudget::default()
            .admit_for_refusal()
            .expect("default budget admits")
    }

    /// Charge the uncompressed JSON retained by a decoded command, not just
    /// its smaller gzip envelope. The command keeps its original count slot.
    pub(crate) fn resize(&mut self, payload_bytes: usize) -> Result<(), Limit> {
        match self.pool {
            Pool::Retained => {}
            // Transit frames are count-bounded and dropped after refusal.
            Pool::RefusalTransit => return Ok(()),
        }
        let mut usage = self.budget.0.lock();
        let retained_elsewhere = usage.payload_bytes - self.payload_bytes;
        if payload_bytes > MAX_PAYLOAD_BYTES - retained_elsewhere {
            return Err(Limit::PayloadBytes);
        }
        usage.payload_bytes = retained_elsewhere + payload_bytes;
        self.payload_bytes = payload_bytes;
        Ok(())
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut usage = self.budget.0.lock();
        match self.pool {
            Pool::Retained => {
                usage.commands -= 1;
                usage.payload_bytes -= self.payload_bytes;
            }
            Pool::RefusalTransit => usage.refusal_transit -= 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_capacity_is_not_replenished_by_moving_a_command_between_queues() {
        let budget = IngressBudget::default();
        let mut raw = Vec::with_capacity(MAX_COMMANDS);
        for _ in 0..MAX_COMMANDS {
            raw.push(budget.admit(32).unwrap());
        }
        let mut decoded = Vec::with_capacity(MAX_COMMANDS);
        while let Some(command) = raw.pop() {
            decoded.push(command);
        }
        assert_eq!(budget.admit(1).unwrap_err(), Limit::Commands);
        drop(decoded.pop());
        let replacement = budget.admit(32).unwrap();
        assert_eq!(
            budget.usage(),
            Usage {
                commands: MAX_COMMANDS,
                payload_bytes: MAX_COMMANDS * 32,
                refusal_transit: 0,
            }
        );
        drop(replacement);
        drop(decoded);
        assert_eq!(budget.usage(), Usage::default());
    }

    /// F4 (review round 2): a full-cap mandatory sector response must fit the
    /// native inbound frame ceiling. The engine chunks `SectorAssignment`
    /// offers at `MAX_SECTOR_PROMPT_CREATURES`; this pins the wire size of
    /// the largest submission the engine can ever emit — worst-case storage
    /// ids with the longest designation — under `MAX_WS_MESSAGE_BYTES`.
    #[test]
    fn full_cap_sector_response_fits_the_native_inbound_ceiling() {
        use engine::game::sba::MAX_SECTOR_PROMPT_CREATURES;
        use engine::types::actions::{GameAction, SectorAssignment};
        use engine::types::identifiers::ObjectId;
        use engine::types::sector::Sector;
        use server_core::protocol::ClientMessage;

        let assignments: Vec<SectorAssignment> = (0..MAX_SECTOR_PROMPT_CREATURES)
            .map(|i| SectorAssignment {
                creature: ObjectId(u64::MAX - i as u64),
                sector: Sector::Alpha,
            })
            .collect();
        assert_eq!(assignments.len(), MAX_SECTOR_PROMPT_CREATURES);
        let wire = serde_json::to_vec(&ClientMessage::Action {
            action: GameAction::AssignSectors { assignments },
        })
        .expect("the sector submission serializes");
        assert!(
            wire.len() < crate::MAX_WS_MESSAGE_BYTES,
            "full-cap sector response ({} bytes) must fit the {} byte native ceiling",
            wire.len(),
            crate::MAX_WS_MESSAGE_BYTES,
        );
        // Bug-class pin: the unchunked 4,096-creature submission the engine
        // used to emit does NOT fit — chunking is load-bearing, not cosmetic.
        let unchunked: Vec<SectorAssignment> = (0..4096)
            .map(|i| SectorAssignment {
                creature: ObjectId(i),
                sector: Sector::Beta,
            })
            .collect();
        let oversize = serde_json::to_vec(&ClientMessage::Action {
            action: GameAction::AssignSectors {
                assignments: unchunked,
            },
        })
        .expect("the unchunked submission serializes");
        assert!(
            oversize.len() > crate::MAX_WS_MESSAGE_BYTES,
            "unchunked 4,096-creature response ({} bytes) must exceed the ceiling, or the cap is unjustified",
            oversize.len(),
        );
    }

    #[test]
    fn compressed_expansion_cannot_exceed_the_shared_retained_payload_budget() {
        let budget = IngressBudget::default();
        let mut queued = Vec::with_capacity(16);
        for _ in 0..15 {
            queued.push(budget.admit(64 * 1024).unwrap());
        }
        let mut compressed = budget.admit(1).unwrap();
        compressed.resize(64 * 1024).unwrap();
        assert_eq!(budget.admit(1).unwrap_err(), Limit::PayloadBytes);
        assert_eq!(compressed.resize(64 * 1024 + 1), Err(Limit::PayloadBytes));
        assert_eq!(budget.usage().payload_bytes, MAX_PAYLOAD_BYTES);
        drop(queued.pop());
        compressed.resize(64 * 1024 + 1).unwrap();
        assert_eq!(budget.usage().payload_bytes, 15 * 64 * 1024 + 1);
    }
}
