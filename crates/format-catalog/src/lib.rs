//! Single source of truth for playable formats on the site.
//!
//! The catalog is data (`data/format-catalog.json`): 150 Gatherling community
//! formats, the usual constructed stalwarts and the Endstep-style originals.
//! Format legality is still owned by the engine; this crate only describes
//! what can be queued, scheduled and browsed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub const CATALOG_JSON: &str = include_str!("../../../data/format-catalog.json");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FormatCatalog {
    pub version: u32,
    pub slots_per_week: usize,
    pub season_weeks: u64,
    pub rotation_cycle_weeks: u64,
    pub floor_opt_ins: u32,
    #[serde(default)]
    pub static_queue_ids: Vec<String>,
    /// Featured rotation pool. Empty means every rotatable format is eligible
    /// (the old behavior); a non-empty list shrinks the weekly rotation while
    /// keeping the rest of the catalog available for private games and votes.
    #[serde(default)]
    pub rotation_pool_ids: Vec<String>,
    /// House format that gets a guaranteed slot every `house_interval_weeks`
    /// weeks (default every other week).
    #[serde(default)]
    pub house_format_id: Option<String>,
    #[serde(default = "default_house_interval_weeks")]
    pub house_interval_weeks: u64,
    pub gatherling_count: usize,
    pub formats: Vec<CatalogFormat>,
}

fn default_house_interval_weeks() -> u64 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogFormat {
    pub id: String,
    pub name: String,
    /// Primary grouping: usual | gatherling | endstep.
    pub source: String,
    /// Every grouping this format belongs to.
    #[serde(default)]
    pub sources: Vec<String>,
    /// constructed | limited | commander | casual
    pub category: String,
    pub seats: u8,
    pub queueable: bool,
    pub rotatable: bool,
    pub status: String,
    pub description: String,
}

impl FormatCatalog {
    pub fn load() -> Result<Self, serde_json::Error> {
        serde_json::from_str(CATALOG_JSON)
    }

    pub fn format(&self, id: &str) -> Option<&CatalogFormat> {
        self.formats.iter().find(|f| f.id == id)
    }

    pub fn is_gatherling(&self, f: &CatalogFormat) -> bool {
        f.source == "gatherling" || f.sources.iter().any(|s| s == "gatherling")
    }

    pub fn is_endstep(&self, f: &CatalogFormat) -> bool {
        f.source == "endstep" || f.sources.iter().any(|s| s == "endstep")
    }

    pub fn queueable(&self) -> impl Iterator<Item = &CatalogFormat> {
        self.formats.iter().filter(|f| f.queueable)
    }

    pub fn rotatable_pool(&self) -> Vec<&CatalogFormat> {
        self.formats
            .iter()
            .filter(|f| {
                f.rotatable
                    && f.queueable
                    && (self.rotation_pool_ids.is_empty()
                        || self.rotation_pool_ids.iter().any(|id| id == &f.id))
            })
            .collect()
    }

    pub fn static_queues(&self) -> Vec<&CatalogFormat> {
        self.static_queue_ids
            .iter()
            .filter_map(|id| self.format(id))
            .collect()
    }
}

/// Weeks since the Monday-anchored Unix epoch week (Thursday 1970-01-01 is
/// in week 0, Monday 1970-01-05 starts week 1).
pub fn week_index_from_unix(secs: u64) -> u64 {
    secs.saturating_add(3 * 86_400) / 604_800
}

pub fn week_start_unix(week_index: u64) -> u64 {
    week_index
        .saturating_mul(604_800)
        .saturating_sub(3 * 86_400)
}

pub fn season_index_for_week(catalog: &FormatCatalog, week_index: u64) -> u64 {
    week_index / catalog.season_weeks.max(1)
}

/// A stable 64-bit hash (FNV-1a + finaliser is plenty for scheduling order).
pub fn stable_hash(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ (h >> 33)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotationSlot {
    pub format_id: String,
    pub format_name: String,
    pub reason: String,
    pub interest: u32,
    pub floor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekSchedule {
    pub week_index: u64,
    pub week_start_unix: u64,
    pub season_index: u64,
    pub week_in_season: u64,
    pub cycle_index: u64,
    pub week_in_cycle: u64,
    pub slots: Vec<RotationSlot>,
}

/// Deterministic weekly Spotlight schedule.
///
/// Coverage: the rotatable pool is permuted afresh each cycle and consumed in
/// order, so every rotatable format gets a turn within one cycle (60 weeks ×
/// 3 slots = 180 ≥ the ~129-format pool). Interest floor: any format with at
/// least `floor_opt_ins` opt-ins is guaranteed a slot; when more than
/// `slots_per_week` formats clear the floor, the highest counts win.
pub fn schedule_week(
    catalog: &FormatCatalog,
    week_index: u64,
    interest: &BTreeMap<String, u32>,
) -> WeekSchedule {
    let pool: Vec<&CatalogFormat> = catalog.rotatable_pool();
    let cycle_weeks = catalog.rotation_cycle_weeks.max(1);
    let cycle_index = week_index / cycle_weeks;
    let week_in_cycle = week_index % cycle_weeks;
    let slots_n = catalog.slots_per_week.max(1);

    let mut ordered: Vec<&CatalogFormat> = pool.clone();
    ordered.sort_by(|a, b| {
        stable_hash(&[&cycle_index.to_string(), &a.id])
            .cmp(&stable_hash(&[&cycle_index.to_string(), &b.id]))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut floor_formats: Vec<(&CatalogFormat, u32)> = ordered
        .iter()
        .copied()
        .filter_map(|f| {
            let count = interest.get(&f.id).copied().unwrap_or(0);
            (count >= catalog.floor_opt_ins.max(1)).then_some((f, count))
        })
        .collect();
    floor_formats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));

    let mut slots: Vec<RotationSlot> = Vec::with_capacity(slots_n);
    let mut used: BTreeSet<String> = BTreeSet::new();

    // House format: guaranteed a slot every `house_interval_weeks` weeks
    // (default: every other week), independent of the cycle position.
    if let Some(house_id) = &catalog.house_format_id {
        let interval = catalog.house_interval_weeks.max(1);
        if week_index % interval == 0 {
            if let Some(f) = ordered.iter().find(|f| &f.id == house_id) {
                let count = interest.get(&f.id).copied().unwrap_or(0);
                if used.insert(f.id.clone()) {
                    slots.push(RotationSlot {
                        format_id: f.id.clone(),
                        format_name: f.name.clone(),
                        reason: "House favourite — featured every other week".to_string(),
                        interest: count,
                        floor: false,
                    });
                }
            }
        }
    }

    for (f, count) in floor_formats.into_iter().take(slots_n) {
        if slots.len() >= slots_n {
            break;
        }
        if used.insert(f.id.clone()) {
            slots.push(RotationSlot {
                format_id: f.id.clone(),
                format_name: f.name.clone(),
                reason: format!("interest floor ({count} opt-ins)"),
                interest: count,
                floor: true,
            });
        }
    }

    if !ordered.is_empty() {
        // The cycle position is cumulative, not modulo: 60 weeks × 3 slots =
        // 180 consecutive positions, which sweeps the whole pool at least once.
        let start_pos = week_in_cycle.saturating_mul(slots_n as u64) as usize;
        let mut k = 0usize;
        while slots.len() < slots_n && k < ordered.len() {
            let f = ordered[(start_pos + k) % ordered.len()];
            k += 1;
            if !used.insert(f.id.clone()) {
                continue;
            }
            let is_house = catalog.house_format_id.as_deref() == Some(f.id.as_str());
            slots.push(RotationSlot {
                format_id: f.id.clone(),
                format_name: f.name.clone(),
                reason: if is_house {
                    "House favourite — featured every other week".to_string()
                } else {
                    "rotation cycle".to_string()
                },
                interest: interest.get(&f.id).copied().unwrap_or(0),
                floor: false,
            });
        }
    }

    WeekSchedule {
        week_index,
        week_start_unix: week_start_unix(week_index),
        season_index: season_index_for_week(catalog, week_index),
        week_in_season: week_index % catalog.season_weeks.max(1),
        cycle_index,
        week_in_cycle,
        slots,
    }
}

/// Parse the `f:id usd<=1 tix<=0.10 ...` authoring shorthand into a structured
/// cap map `(qualifier -> (usd_cents, tix_cents))`, where qualifier is "default",
/// a rarity name or "deck". This is display/authoring sugar only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PriceCapDraft {
    pub slug: Option<String>,
    pub usd: BTreeMap<String, u32>,
    pub tix: BTreeMap<String, u32>,
}

fn parse_decimal_cents(raw: &str) -> Result<u32, String> {
    if raw.is_empty() || raw.starts_with('-') || raw.starts_with('+') {
        return Err(format!("invalid price amount: {raw}"));
    }
    let (whole, frac) = match raw.split_once('.') {
        Some((w, f)) => (w, f),
        None => (raw, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 2
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid price amount: {raw}"));
    }
    let whole: u64 = whole
        .parse()
        .map_err(|_| format!("invalid price amount: {raw}"))?;
    let frac_val: u64 = match frac.len() {
        0 => 0,
        1 => {
            frac.parse::<u64>()
                .map_err(|_| format!("invalid price amount: {raw}"))?
                * 10
        }
        _ => frac
            .parse::<u64>()
            .map_err(|_| format!("invalid price amount: {raw}"))?,
    };
    let cents = whole.saturating_mul(100).saturating_add(frac_val);
    if cents > 10_000_000 {
        return Err(format!("price amount out of range: {raw}"));
    }
    Ok(cents as u32)
}

fn valid_qualifier(q: &str) -> bool {
    matches!(
        q,
        "common" | "uncommon" | "rare" | "mythic" | "deck" | "default"
    )
}

pub fn parse_price_shorthand(input: &str) -> Result<PriceCapDraft, String> {
    let mut out = PriceCapDraft::default();
    let mut tokens = input.split_whitespace();
    let first = tokens
        .next()
        .ok_or_else(|| "empty price shorthand".to_string())?;
    if let Some(slug) = first.strip_prefix("f:") {
        if slug.is_empty()
            || !slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!("invalid format slug: {slug}"));
        }
        out.slug = Some(slug.to_string());
    } else {
        return Err("price shorthand must start with f:<slug>".to_string());
    }
    for token in tokens {
        let (lhs, amount) = token
            .split_once("<<=")
            .or_else(|| token.split_once("<="))
            .ok_or_else(|| format!("invalid cap token: {token}"))?;
        let (market, qualifier) = match lhs.split_once('.') {
            Some((m, q)) => (m, q),
            None => (lhs, "default"),
        };
        if !valid_qualifier(qualifier) {
            return Err(format!("unknown price qualifier: {qualifier}"));
        }
        let cents = parse_decimal_cents(amount)?;
        let map = match market {
            "usd" => &mut out.usd,
            "tix" => &mut out.tix,
            _ => return Err(format!("unknown market: {market}")),
        };
        if map.insert(qualifier.to_string(), cents).is_some() {
            return Err(format!("duplicate cap for {market}.{qualifier}"));
        }
    }
    if out.usd.is_empty() && out.tix.is_empty() {
        return Err("price shorthand needs at least one usd/tix cap".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_150_gatherling_formats_and_statics() {
        let cat = FormatCatalog::load().unwrap();
        let gatherling: BTreeSet<&str> = cat
            .formats
            .iter()
            .filter(|f| cat.is_gatherling(f))
            .map(|f| f.id.as_str())
            .collect();
        assert_eq!(gatherling.len(), 150, "expected 150 Gatherling formats");
        assert_eq!(cat.gatherling_count, 150);
        assert!(cat.static_queues().len() >= 3);
        for id in &cat.static_queue_ids {
            assert!(cat.format(id).is_some(), "static queue {id} missing");
        }
        let mut ids = BTreeSet::new();
        for f in &cat.formats {
            assert!(ids.insert(f.id.clone()), "duplicate id {}", f.id);
            assert!(!f.id.is_empty() && !f.name.is_empty());
            assert!(!f.description.is_empty());
        }
        // Endstep originals are present and marked as such somewhere in sources.
        for id in [
            "heirloom",
            "penny-dreadful",
            "tribal-apocalypse",
            "momir-basic",
            "winston-draft",
            "forgetful-fish",
            "artisan",
        ] {
            let f = cat.format(id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(f
                .sources
                .iter()
                .any(|s| s == "gatherling" || s == "usual" || s == "endstep"));
        }
        assert!(cat
            .formats
            .iter()
            .any(|f| f.sources.iter().any(|s| s == "endstep")));
    }

    #[test]
    fn rotation_covers_every_format_in_one_cycle() {
        let mut cat = FormatCatalog::load().unwrap();
        // The shipped catalog shrinks its featured pool; coverage is a
        // property of the scheduler itself, so test with the full pool.
        cat.rotation_pool_ids.clear();
        cat.house_format_id = None;
        let pool = cat.rotatable_pool();
        assert!(pool.len() >= 129);
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let cycle_start = 9960; // aligned to rotation_cycle_weeks (60)
        assert_eq!(cycle_start % cat.rotation_cycle_weeks, 0);
        for w in 0..cat.rotation_cycle_weeks {
            let sched = schedule_week(&cat, cycle_start + w, &BTreeMap::new());
            assert_eq!(sched.slots.len(), cat.slots_per_week);
            for slot in sched.slots {
                seen.insert(slot.format_id);
            }
        }
        for f in pool {
            assert!(seen.contains(&f.id), "{} never rotated into a slot", f.id);
        }
    }

    #[test]
    fn shipped_catalog_uses_small_pool_and_house_every_other_week() {
        let cat = FormatCatalog::load().unwrap();
        assert_eq!(cat.rotation_pool_ids.len(), 12);
        assert_eq!(cat.house_format_id.as_deref(), Some("heirloom"));
        assert_eq!(cat.house_interval_weeks, 2);
        assert!(cat.rotatable_pool().len() <= 12);
        for w in 0..6u64 {
            let sched = schedule_week(&cat, w, &BTreeMap::new());
            let has_house = sched.slots.iter().any(|s| s.format_id == "heirloom");
            if w % 2 == 0 {
                assert!(has_house, "house expected every other week: week {w}");
                let h = sched
                    .slots
                    .iter()
                    .find(|s| s.format_id == "heirloom")
                    .unwrap();
                assert_eq!(h.reason, "House favourite — featured every other week");
            }
        }
    }

    #[test]
    fn interest_floor_guarantees_a_slot() {
        let cat = FormatCatalog::load().unwrap();
        let pool = cat.rotatable_pool();
        // Pick a format that is NOT in the base window for this week.
        let base = schedule_week(&cat, 500, &BTreeMap::new());
        let chosen = pool
            .iter()
            .find(|f| base.slots.iter().all(|s| s.format_id != f.id))
            .unwrap();
        let mut interest = BTreeMap::new();
        interest.insert(chosen.id.clone(), cat.floor_opt_ins);
        let with_floor = schedule_week(&cat, 500, &interest);
        assert!(with_floor
            .slots
            .iter()
            .any(|s| s.format_id == chosen.id && s.floor));
        assert_eq!(with_floor.slots.len(), cat.slots_per_week);
    }

    #[test]
    fn schedule_is_deterministic_and_changes_weekly() {
        let cat = FormatCatalog::load().unwrap();
        let a = schedule_week(&cat, 1234, &BTreeMap::new());
        let b = schedule_week(&cat, 1234, &BTreeMap::new());
        assert_eq!(a, b);
        let c = schedule_week(&cat, 1235, &BTreeMap::new());
        assert_ne!(a.slots, c.slots);
        assert_eq!(a.week_in_season, 1234 % cat.season_weeks);
        assert_eq!(a.season_index, 1234 / cat.season_weeks);
    }

    #[test]
    fn week_anchor_is_monday_oriented() {
        // 2026-12-25 (Friday) 12:00 UTC = 1_798_200_000; its week starts
        // Monday 2026-12-21 00:00 UTC = 1_797_811_200.
        let w = week_index_from_unix(1_798_200_000);
        let start = week_start_unix(w);
        assert_eq!(start, 1_797_811_200);
    }

    #[test]
    fn price_shorthand_parses_flat_and_per_rarity() {
        let flat = parse_price_shorthand("f:heirloom usd<=1 tix<=0.1").unwrap();
        assert_eq!(flat.slug.as_deref(), Some("heirloom"));
        assert_eq!(flat.usd.get("default"), Some(&100));
        assert_eq!(flat.tix.get("default"), Some(&10));
        let rich = parse_price_shorthand(
            "f:heirloom usd<=1 tix<=0.10 usd.mythic<=2 tix.mythic<=0.20 usd.deck<=20",
        )
        .unwrap();
        assert_eq!(rich.usd.get("mythic"), Some(&200));
        assert_eq!(rich.tix.get("mythic"), Some(&20));
        assert_eq!(rich.usd.get("deck"), Some(&2000));
        assert!(parse_price_shorthand("f:heirloom usd<=1 usd<=2").is_err());
        assert!(parse_price_shorthand("heirloom usd<=1").is_err());
        assert!(parse_price_shorthand("f:heirloom usd<=1.234").is_err());
        assert!(parse_price_shorthand("f:heirloom eur<=1").is_err());
    }
}
