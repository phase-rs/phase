//! The typed read authority for an object's power, toughness, loyalty, defense,
//! marked damage and counters: every read of a live object's field outside
//! `game_object.rs` names its [`Reader`] through the `GameObject` getters; a
//! recorded value is read through [`SnapshotPt`] / [`SnapshotCounters`].

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::types::counter::{counter_map_serde, CounterType};

/// CR 109.3 + CR 122.1: the kind of code reading an object's characteristics
/// or counters, named by the purpose of the function that contains the read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// Evaluation of a parsed ability: filter, quantity, condition, cost,
    /// effect, trigger matcher, replacement, targeting, casting restriction.
    Ability,
    /// A keyword ability's own rule (CR 702), in code dedicated to that keyword.
    Keyword,
    /// Any other game rule: combat damage, SBA, cleanup, untap, loyalty costs.
    Rule,
    /// Carries or derives the value into other state. A read that sets the
    /// amount of a game action or event, or chooses between game outcomes, is
    /// never `Bookkeeping`: its function takes the kind of the rule or ability
    /// it serves.
    Bookkeeping,
    /// Not a game observer: AI, analysis, display, adapters, scenario builders, tests.
    Outside,
}

/// A recorded power or toughness value. Serializes exactly as `Option<i32>`,
/// including `None` for an absent key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnapshotPt(Option<i32>);

impl From<Option<i32>> for SnapshotPt {
    fn from(value: Option<i32>) -> Self {
        Self(value)
    }
}

impl SnapshotPt {
    #[inline]
    pub fn read(self, _by: Reader) -> Option<i32> {
        self.0
    }

    #[inline]
    pub fn read_mut(&mut self, _by: Reader) -> &mut Option<i32> {
        &mut self.0
    }
}

/// Recorded counters. Serializes exactly as a `counter_map_serde` map.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnapshotCounters {
    #[serde(with = "counter_map_serde")]
    map: HashMap<CounterType, u32>,
}

impl From<HashMap<CounterType, u32>> for SnapshotCounters {
    fn from(map: HashMap<CounterType, u32>) -> Self {
        Self { map }
    }
}

impl SnapshotCounters {
    #[inline]
    pub fn read(&self, _by: Reader) -> &HashMap<CounterType, u32> {
        &self.map
    }

    #[inline]
    pub fn read_mut(&mut self, _by: Reader) -> &mut HashMap<CounterType, u32> {
        &mut self.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct PtHolder {
        power: SnapshotPt,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct RawPtHolder {
        power: Option<i32>,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct CountersHolder {
        #[serde(default)]
        counters: SnapshotCounters,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct RawCountersHolder {
        #[serde(default, with = "counter_map_serde")]
        counters: HashMap<CounterType, u32>,
    }

    #[test]
    fn snapshot_pt_serializes_as_option_i32() {
        for value in [Some(2), Some(-1), None] {
            let wrapped = serde_json::to_string(&PtHolder {
                power: value.into(),
            })
            .unwrap();
            let raw = serde_json::to_string(&RawPtHolder { power: value }).unwrap();
            assert_eq!(wrapped, raw);
            let back: PtHolder = serde_json::from_str(&raw).unwrap();
            assert_eq!(back.power.read(Reader::Outside), value);
        }
    }

    #[test]
    fn snapshot_pt_absent_key_deserializes_as_none() {
        let back: PtHolder = serde_json::from_str("{}").unwrap();
        assert_eq!(back.power.read(Reader::Outside), None);
    }

    #[test]
    fn snapshot_pt_read_mut_writes_through() {
        let mut pt = SnapshotPt::from(Some(1));
        *pt.read_mut(Reader::Outside) = Some(4);
        assert_eq!(pt.read(Reader::Outside), Some(4));
    }

    #[test]
    fn snapshot_counters_serialize_as_counter_map_serde() {
        let map = HashMap::from([
            (CounterType::Plus1Plus1, 2),
            (CounterType::Minus1Minus1, 1),
            (CounterType::Loyalty, 3),
        ]);
        let wrapped = serde_json::to_string(&CountersHolder {
            counters: map.clone().into(),
        })
        .unwrap();
        let raw = serde_json::to_string(&RawCountersHolder {
            counters: map.clone(),
        })
        .unwrap();
        assert_eq!(wrapped, raw);
        let back: CountersHolder = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.counters.read(Reader::Outside), &map);
    }

    #[test]
    fn snapshot_counters_duplicate_keys_sum_like_counter_map_serde() {
        let json = r#"{"counters":{"P1P1":2,"P1P1":3}}"#;
        let raw: RawCountersHolder = serde_json::from_str(json).unwrap();
        let wrapped: CountersHolder = serde_json::from_str(json).unwrap();
        assert_eq!(
            raw.counters.get(&CounterType::Plus1Plus1),
            Some(&5),
            "reach guard: the raw adapter sums duplicate keys"
        );
        assert_eq!(wrapped.counters.read(Reader::Outside), &raw.counters);
    }

    #[test]
    fn snapshot_counters_empty_and_absent() {
        let empty = serde_json::to_string(&CountersHolder {
            counters: SnapshotCounters::default(),
        })
        .unwrap();
        assert_eq!(empty, r#"{"counters":{}}"#);
        let back: CountersHolder = serde_json::from_str("{}").unwrap();
        assert!(back.counters.read(Reader::Outside).is_empty());
    }
}
