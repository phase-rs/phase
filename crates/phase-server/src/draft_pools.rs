use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use draft_core::pack_generator::PackGenerator;
use draft_core::set_pool::{LimitedSetPool, PackSlot, PackVariant, SheetDefinition};
use draft_core::types::SetLayout;
use engine::database::removed_cards::is_removed_offensive_card;

#[derive(Default)]
pub struct DraftPools {
    pools: BTreeMap<String, LimitedSetPool>,
}

impl DraftPools {
    pub fn from_path(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        // Read the whole file, then parse from the in-memory slice. serde_json's
        // `from_reader` over an unbuffered `File` issues a read syscall per token
        // and is pathologically slow on Windows, where per-syscall cost is high:
        // parsing this multi-megabyte pool file that way stalled the native-engine
        // server past the desktop shell's 20s health-check budget, so games fell
        // back to the in-browser engine. `from_slice` parses contiguous memory with
        // no per-read overhead (mirrors the `BufReader` already used in card_db.rs).
        let bytes = std::fs::read(path)?;
        let pools: BTreeMap<String, LimitedSetPool> = serde_json::from_slice(&bytes)?;
        let pools = pools
            .into_iter()
            .filter_map(|(code, mut pool)| match normalize_catalog_exclusions(&mut pool) {
                Ok(()) => Some((code.to_lowercase(), pool)),
                Err(error) => {
                    tracing::warn!(set = %code, %error, "Native draft pool unavailable after catalog exclusions");
                    None
                }
            })
            .collect();
        Ok(Self { pools })
    }

    pub fn len(&self) -> usize {
        self.pools.len()
    }

    /// The pool entry for `set_code`, matched case-insensitively.
    pub fn pool_for_set(&self, set_code: &str) -> Option<&LimitedSetPool> {
        self.pools.get(&set_code.to_lowercase())
    }

    /// A generator that opens one booster per entry of `set_codes`, in pack
    /// order. Names the first code with no pool data rather than silently
    /// dropping its packs; the same code may appear more than once, and its
    /// pool is still carried once.
    ///
    /// The whole sequence resolves here because a draft's boosters are a
    /// per-pack property (`DraftSource::Set`) — a multi-set pod that resolved
    /// only its first code would deal every later pack from the wrong set.
    pub fn generator_for_sequence(&self, set_codes: &[String]) -> Result<PackGenerator, String> {
        let mut pools: Vec<LimitedSetPool> = Vec::new();
        for code in set_codes {
            let pool = self
                .pool_for_set(code)
                .ok_or_else(|| format!("No draft pool data for set: {code}"))?;
            if !pools.iter().any(|held| held.code == pool.code) {
                pools.push(pool.clone());
            }
        }
        PackGenerator::for_sequence(pools, set_codes).map_err(|e| e.to_string())
    }

    /// Resolve and validate a private Chaos assignment once at server
    /// admission. The returned layout is persisted on the core session; this
    /// method never accepts client-supplied assignments.
    pub fn resolve_chaos_layout(
        &self,
        candidate_codes: &[String],
        pod_size: u8,
        pack_count: u8,
        assignment_seed: u64,
    ) -> Result<(SetLayout, u8), String> {
        let assignments = PackGenerator::chaos_assignments(
            candidate_codes,
            pod_size,
            pack_count,
            assignment_seed,
        )
        .map_err(|error| error.to_string())?;
        self.generator_for_chaos(candidate_codes, &assignments, pod_size, pack_count)?;
        // `generator_for_chaos` validates that every candidate has exactly one
        // declared pack size and that the sizes agree, so the first candidate
        // is now a sound session-level size representative.
        let cards_per_pack = self
            .pool_for_set(
                candidate_codes
                    .first()
                    .ok_or_else(|| "A Chaos pod must name at least one set".to_string())?,
            )
            .and_then(LimitedSetPool::cards_per_pack)
            .ok_or_else(|| {
                "Chaos candidate has no single MTGJSON pack size across its booster variants"
                    .to_string()
            })?;
        Ok((
            SetLayout::Chaos {
                candidate_codes: candidate_codes.to_vec(),
                assignments,
            },
            cards_per_pack,
        ))
    }

    /// Rebuild a generator from the server-persisted Chaos layout at draft
    /// start. Candidate preflight stays identical to admission, so a resumed
    /// session cannot discover a different pack compatibility rule mid-draft.
    pub fn generator_for_chaos(
        &self,
        candidate_codes: &[String],
        assignments: &[Vec<String>],
        pod_size: u8,
        pack_count: u8,
    ) -> Result<PackGenerator, String> {
        let mut pools: Vec<LimitedSetPool> = Vec::new();
        for code in candidate_codes {
            let pool = self
                .pool_for_set(code)
                .ok_or_else(|| format!("No draft pool data for set: {code}"))?;
            if !pools
                .iter()
                .any(|held| held.code.eq_ignore_ascii_case(&pool.code))
            {
                pools.push(pool.clone());
            }
        }
        PackGenerator::for_chaos(pools, candidate_codes, assignments, pod_size, pack_count)
            .map_err(|error| error.to_string())
    }
}

fn normalize_catalog_exclusions(pool: &mut LimitedSetPool) -> Result<(), String> {
    pool.prints
        .retain(|print| !is_removed_offensive_card(&print.name));
    let mut changed = BTreeSet::new();
    for (name, sheet) in &mut pool.sheets {
        let original_len = sheet.cards.len();
        sheet
            .cards
            .retain(|card| !is_removed_offensive_card(&card.name));
        if sheet.cards.len() == original_len {
            continue;
        }
        sheet.total_weight = sheet
            .cards
            .iter()
            .try_fold(0u64, |total, card| total.checked_add(card.weight))
            .ok_or_else(|| format!("Sheet {name} has overflowing weights"))?;
        changed.insert(name.clone());
    }
    validate_pruned_sheets(pool, &changed)
}

fn validate_pruned_sheets(pool: &LimitedSetPool, changed: &BTreeSet<String>) -> Result<(), String> {
    if changed.is_empty() {
        return Ok(());
    }
    for name in changed {
        if pool.sheets[name].cards.is_empty() {
            return Err(format!("Sheet {name} is empty"));
        }
    }

    let references_changed = |slot: &PackSlot| {
        slot.choices
            .iter()
            .any(|choice| changed.contains(choice.sheet.as_str()))
    };
    if let Some(slot) = pool
        .pack_variants
        .iter()
        .flat_map(|variant| &variant.contents)
        .find(|slot| references_changed(slot))
    {
        let total: u64 = pool
            .pack_variants
            .iter()
            .map(|variant| u64::from(variant.weight))
            .sum();
        if total == 0 || total != u64::from(pool.pack_variants_total_weight) {
            return Err(format!(
                "Invalid pack variant weights for slot {}",
                slot.slot
            ));
        }
    }

    for variant in pool
        .pack_variants
        .iter()
        .filter(|variant| variant.weight > 0 && variant.contents.iter().any(references_changed))
    {
        for slot in variant
            .contents
            .iter()
            .filter(|slot| references_changed(slot))
        {
            let sole_choice = slot.choices.len() == 1;
            if !sole_choice && slot.choices.iter().all(|choice| choice.weight == 0) {
                return Err(format!("Slot {} has no positive choice weights", slot.slot));
            }
            for choice in slot
                .choices
                .iter()
                .filter(|choice| sole_choice || choice.weight > 0)
            {
                if changed.contains(choice.sheet.as_str())
                    && !pruned_sheet_fills_slot(&pool.sheets[&choice.sheet], slot.count)
                {
                    return Err(format!(
                        "Sheet {} cannot fill slot {} ({} cards)",
                        choice.sheet, slot.slot, slot.count
                    ));
                }
            }
        }
        validate_pruned_backfill(pool, variant)?;
    }
    Ok(())
}

fn validate_pruned_backfill(pool: &LimitedSetPool, variant: &PackVariant) -> Result<(), String> {
    let Some((name, backfill)) = PackGenerator::backfill_sheet(pool, variant) else {
        return Ok(());
    };

    let available: BTreeSet<_> = backfill
        .cards
        .iter()
        .filter(|card| card.weight > 0)
        .map(|card| (card.set_code.as_str(), card.collector_number.as_str()))
        .collect();
    let mut needs_backfill = false;
    let mut required = 0;
    for slot in &variant.contents {
        let count = usize::from(slot.count);
        // Bound the demand per slot across every selectable sheet. Direct
        // draws from any sheet can consume backfill identities, including foil
        // draws of the same printing and draws from earlier slots.
        required += slot
            .choices
            .iter()
            .filter(|choice| slot.choices.len() == 1 || choice.weight > 0)
            .map(|choice| {
                let Some(sheet) = pool.sheets.get(&choice.sheet) else {
                    needs_backfill |= count > 0;
                    return count;
                };
                let positive = sheet.cards.iter().filter(|card| card.weight > 0);
                let drawn = if sheet.fixed {
                    positive.clone().map(|card| card.weight as usize).sum()
                } else if sheet.allow_duplicates && positive.clone().next().is_some() {
                    count
                } else {
                    count.min(positive.clone().count())
                };
                let deficit = count.saturating_sub(drawn);
                needs_backfill |= deficit > 0;
                let overlap = sheet
                    .cards
                    .iter()
                    .filter(|card| {
                        available
                            .contains(&(card.set_code.as_str(), card.collector_number.as_str()))
                    })
                    .count();
                deficit + drawn.min(overlap)
            })
            .max()
            .unwrap_or_default();
    }
    if needs_backfill && required > available.len() {
        return Err(format!("Sheet {name} cannot backfill pack variant"));
    }
    Ok(())
}

// Mirror the generator's three draw modes. Each slot must fill independently
// because backfill can run out of distinct printings.
fn pruned_sheet_fills_slot(sheet: &SheetDefinition, count: u8) -> bool {
    if sheet.fixed {
        sheet.total_weight == u64::from(count)
    } else if count == 0 {
        true
    } else if sheet.allow_duplicates {
        sheet.total_weight > 0
    } else {
        sheet.cards.iter().filter(|card| card.weight > 0).count() >= usize::from(count)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Write;

    use draft_core::set_pool::{
        LimitedCardPrint, PackVariant, Rarity, SheetCard, WeightedSheetChoice,
    };

    use super::*;

    fn pool(code: &str, cards_per_pack: u8) -> LimitedSetPool {
        LimitedSetPool {
            code: code.to_string(),
            name: format!("Set {code}"),
            release_date: None,
            pack_variants: vec![PackVariant {
                contents: vec![PackSlot {
                    slot: "common".to_string(),
                    count: cards_per_pack,
                    choices: Vec::new(),
                }],
                weight: 1,
            }],
            pack_variants_total_weight: 1,
            sheets: BTreeMap::new(),
            prints: Vec::new(),
            basic_lands: Vec::new(),
        }
    }

    fn in_memory_pools(entries: impl IntoIterator<Item = (&'static str, u8)>) -> DraftPools {
        DraftPools {
            pools: entries
                .into_iter()
                .map(|(code, cards_per_pack)| (code.to_lowercase(), pool(code, cards_per_pack)))
                .collect(),
        }
    }

    const EXCLUDED: &str = "Stone-Throwing Devils";

    fn sheet_card(name: &str, set: &str, number: &str, weight: u64) -> SheetCard {
        SheetCard {
            name: name.into(),
            set_code: set.into(),
            collector_number: number.into(),
            rarity: Rarity::Common,
            weight,
            foil_finish: None,
            colors: vec![],
            cmc: 0,
            type_line: String::new(),
            draft_effect: None,
        }
    }

    fn sheet(cards: Vec<SheetCard>) -> SheetDefinition {
        SheetDefinition {
            total_weight: cards.iter().map(|card| card.weight).sum(),
            cards,
            ..Default::default()
        }
    }

    fn slot(name: &str, count: u8) -> PackSlot {
        PackSlot {
            slot: name.into(),
            count,
            choices: vec![WeightedSheetChoice {
                sheet: name.into(),
                weight: 1,
            }],
        }
    }

    fn artifact_pool(
        code: &str,
        slots: Vec<PackSlot>,
        sheets: impl IntoIterator<Item = (&'static str, SheetDefinition)>,
    ) -> LimitedSetPool {
        let mut pool = pool(code, 0);
        pool.pack_variants[0].contents = slots;
        pool.sheets = sheets
            .into_iter()
            .map(|(key, sheet)| (key.into(), sheet))
            .collect();
        pool
    }

    fn load_artifact(pools: &[LimitedSetPool]) -> DraftPools {
        let entries: BTreeMap<_, _> = pools.iter().map(|pool| (&pool.code, pool)).collect();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        serde_json::to_writer(&mut file, &entries).unwrap();
        DraftPools::from_path(file.path()).unwrap()
    }

    #[test]
    fn native_sealed_pack_data_omits_catalog_exclusions() {
        use draft_core::session::apply;
        use draft_core::types::{
            DeckAddableCards, DraftAction, DraftConfig, DraftKind, DraftSeat, DraftSession,
            DraftSource, DraftStatus,
        };
        use draft_core::view::filter_for_player;
        use engine::types::PlayerId;

        let code = "ARN";
        let mut commons = sheet(vec![
            sheet_card(EXCLUDED, "arn", "33", 1000),
            sheet_card("Forest", "m21", "274", 2),
            sheet_card("Island", "m21", "263", 0),
        ]);
        commons.allow_duplicates = true;
        let mut artifact = artifact_pool(code, vec![slot("common", 2)], [("common", commons)]);
        artifact.prints = [
            ("arn:33", EXCLUDED, "arn", "33"),
            (
                "d2df9ae2-3b2e-5527-b3d0-c4bf5fd4142c",
                "Forest",
                "m21",
                "274",
            ),
            (
                "a2cfefab-7490-512e-9cef-0bd3bbc22fef",
                "Island",
                "m21",
                "263",
            ),
        ]
        .into_iter()
        .map(|(id, name, set, number)| LimitedCardPrint {
            print_id: id.into(),
            name: name.into(),
            set_code: set.into(),
            collector_number: number.into(),
            rarity: Rarity::Common,
            booster_eligible: true,
        })
        .collect();
        let pools = load_artifact(&[artifact]);
        let generator = pools.generator_for_sequence(&[code.into()]).unwrap();
        let config = DraftConfig {
            flow: Default::default(),
            selection_policy: Default::default(),
            clock_policy: Default::default(),
            source: DraftSource::single_set(code),
            set_code: code.into(),
            kind: DraftKind::Sealed,
            pod_size: 2,
            cards_per_pack: 2,
            pack_count: 6,
            min_deck_size: DraftKind::Sealed.procedure().min_deck_size,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: Default::default(),
            pod_policy: Default::default(),
            spectator_visibility: Default::default(),
        };
        let seats = (0..2)
            .map(|seat| DraftSeat::Human {
                player_id: PlayerId(seat),
                display_name: format!("Player {seat}"),
            })
            .collect();
        let mut session = DraftSession::new(config, seats, "SEALED".into());
        apply(&mut session, DraftAction::StartDraft, Some(&generator)).unwrap();
        for seat in 0..2 {
            let view = filter_for_player(&session, seat);
            assert_eq!(view.status, DraftStatus::Deckbuilding);
            let packs = view.sealed_packs.unwrap();
            assert_eq!(packs.len(), 6);
            for pack in packs {
                assert_eq!(pack.len(), 2);
                for card in pack {
                    assert_eq!(
                        (&*card.name, &*card.set_code, &*card.collector_number),
                        ("Forest", "m21", "274")
                    );
                }
            }
        }
        let pool = pools.pool_for_set(code).unwrap();
        assert_eq!(
            pool.prints
                .iter()
                .map(|print| print.name.as_str())
                .collect::<Vec<_>>(),
            ["Forest", "Island"]
        );
        let sheet = &pool.sheets["common"];
        assert_eq!(sheet.total_weight, 2);
        assert_eq!(
            sheet
                .cards
                .iter()
                .map(|card| (card.name.as_str(), card.weight))
                .collect::<Vec<_>>(),
            [("Forest", 2), ("Island", 0)]
        );
    }

    #[test]
    fn native_pack_admission_refuses_exhausted_pruned_backfill() {
        use draft_core::pack_source::PackSource;
        use rand::SeedableRng;

        let artifact = artifact_pool(
            "ARN",
            vec![slot("common", 1), slot("supplemental", 1)],
            [
                (
                    "common",
                    sheet(vec![
                        sheet_card("Forest", "m21", "274", 1),
                        sheet_card(EXCLUDED, "arn", "33", 1),
                    ]),
                ),
                // Extraction preserves the original weight when the UUID is unresolved.
                (
                    "supplemental",
                    SheetDefinition {
                        total_weight: 1,
                        ..Default::default()
                    },
                ),
            ],
        );
        let codes = ["ARN".into()];
        let open = |generator: &PackGenerator| {
            let mut rng = rand::rngs::StdRng::seed_from_u64(42);
            generator.generate_pack(&mut rng, 0, 0).0
        };
        let unpruned = PackGenerator::for_sequence(vec![artifact.clone()], &codes).unwrap();
        let pack = open(&unpruned);
        assert_eq!(pack.len(), 2);
        assert!(pack.iter().any(|card| card.name == EXCLUDED));

        let mut fillable = artifact.clone();
        let commons = fillable.sheets.get_mut("common").unwrap();
        commons.cards.push(sheet_card("Island", "m21", "263", 1));
        commons.total_weight += 1;
        let pools = load_artifact(&[fillable]);
        let pack = open(&pools.generator_for_sequence(&codes).unwrap());
        assert_eq!(pack.len(), 2);
        assert!(pack.iter().all(|card| card.name != EXCLUDED));

        let pools = load_artifact(&[artifact]);
        if let Ok(generator) = pools.generator_for_sequence(&codes) {
            // With only the backfill check bypassed, pruning and real collation
            // still run. The remaining Forest fills the common slot once.
            let pack = open(&generator);
            assert_eq!(pack.len(), 1);
            assert_eq!(pack[0].name, "Forest");
            panic!("native admission allowed a short pack after pruning");
        }
        assert!(pools.pool_for_set("arn").is_none());
    }

    #[test]
    fn native_pack_admission_refuses_exhausted_switched_backfill() {
        use draft_core::pack_source::PackSource;
        use rand::SeedableRng;

        let artifact = artifact_pool(
            "ARN",
            vec![slot("common", 1), slot("basic", 2), slot("supplemental", 1)],
            [
                (
                    "common",
                    sheet(vec![
                        sheet_card("Forest", "m21", "274", 1),
                        sheet_card("Island", "m21", "263", 1),
                        sheet_card(EXCLUDED, "arn", "33", 1),
                    ]),
                ),
                (
                    "basic",
                    sheet(vec![
                        sheet_card("Swamp", "m21", "266", 1),
                        sheet_card("Mountain", "m21", "269", 1),
                    ]),
                ),
            ],
        );
        let codes = ["ARN".into()];
        let open = |generator: &PackGenerator| {
            let mut rng = rand::rngs::StdRng::seed_from_u64(42);
            generator.generate_pack(&mut rng, 0, 0).0
        };
        let unpruned = PackGenerator::for_sequence(vec![artifact.clone()], &codes).unwrap();
        assert_eq!(open(&unpruned).len(), 4);

        // An extra row keeps common as the backfill source after pruning.
        let mut fillable = artifact.clone();
        let commons = fillable.sheets.get_mut("common").unwrap();
        commons.cards.push(sheet_card("Forest", "m21", "273", 1));
        commons.total_weight += 1;
        let pools = load_artifact(&[fillable]);
        let pack = open(&pools.generator_for_sequence(&codes).unwrap());
        assert_eq!(pack.len(), 4);
        assert!(pack.iter().all(|card| card.name != EXCLUDED));

        let pools = load_artifact(&[artifact]);
        if let Ok(generator) = pools.generator_for_sequence(&codes) {
            let pack = open(&generator);
            assert_eq!(pack.len(), 3);
            assert!(pack.iter().all(|card| card.name != EXCLUDED));
            panic!("native admission allowed a three-card pack after the backfill source switched");
        }
        assert!(pools.pool_for_set("arn").is_none());
    }

    #[test]
    fn native_pack_admission_refuses_unfillable_pruned_sheet() {
        use draft_core::pack_source::PackSource;
        use rand::SeedableRng;

        let excluded = sheet_card(EXCLUDED, "arn", "33", 1);
        let forest = sheet_card("Forest", "m21", "274", 1);
        let island = sheet_card("Island", "m21", "263", 1);
        let backup = sheet(vec![island.clone()]);
        let mut fixed = sheet(vec![
            excluded.clone(),
            sheet_card("Forest", "m21", "274", 2),
        ]);
        fixed.fixed = true;
        let mut fixed_slot = slot("common", 1);
        // A single choice is unconditional even when its weight is zero.
        fixed_slot.choices[0].weight = 0;
        let mut weighted_slot = fixed_slot.clone();
        weighted_slot.choices.push(WeightedSheetChoice {
            sheet: "backup".into(),
            weight: 1,
        });
        let valid_pool = |count| {
            let mut sheet = backup.clone();
            sheet.allow_duplicates = true;
            artifact_pool("M21", vec![slot("backup", count)], [("backup", sheet)])
        };
        let cases = [
            (
                "emptied",
                slot("common", 1),
                sheet(vec![excluded.clone()]),
                1,
            ),
            (
                "too few positive rows",
                slot("common", 2),
                sheet(vec![excluded, forest]),
                2,
            ),
            ("fixed count mismatch", fixed_slot, fixed.clone(), 3),
            ("fixed zero-count slot", slot("common", 0), fixed.clone(), 3),
        ];
        let mut admitted = Vec::new();
        for (case, affected_slot, affected_sheet, control_count) in cases {
            let valid = valid_pool(affected_slot.count + 1);
            let variant = artifact_pool(
                "ARN",
                vec![affected_slot, slot("backup", 1)],
                [("common", affected_sheet), ("backup", backup.clone())],
            );
            let pools = load_artifact(&[variant, valid]);
            let admission = pools.generator_for_sequence(&["ARN".into()]);
            if let Ok(generator) = &admission {
                // The gate-bypass probe keeps pruning active and reaches actual collation.
                let mut rng = rand::rngs::StdRng::seed_from_u64(42);
                let pack = generator.generate_pack(&mut rng, 0, 0);
                assert_eq!(pack.0.len(), control_count, "{case}");
                assert!(pack.0.iter().all(|card| card.name != EXCLUDED));
                admitted.push(case);
            }
            let chaos = pools.resolve_chaos_layout(&["M21".into(), "ARN".into()], 2, 6, 42);
            if admission.is_err() {
                assert!(pools.pool_for_set("arn").is_none(), "{case}");
                assert_eq!(
                    chaos.unwrap_err(),
                    "No draft pool data for set: ARN",
                    "{case}"
                );
            } else {
                assert!(
                    chaos.is_ok(),
                    "{case}: Chaos control must reach generator admission"
                );
            }
            assert!(
                pools.generator_for_sequence(&["M21".into()]).is_ok(),
                "{case}"
            );
        }
        assert!(
            admitted.is_empty(),
            "sequence admitted unfillable ARN cases: {admitted:?}"
        );

        let valid = valid_pool(1);
        let unreachable = artifact_pool(
            "ARN",
            vec![weighted_slot],
            [("common", fixed), ("backup", backup)],
        );
        let pools = load_artifact(&[unreachable, valid]);
        let generator = pools
            .generator_for_sequence(&["ARN".into()])
            .expect("a zero-weight alternative cannot be selected");
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let pack = generator.generate_pack(&mut rng, 0, 0);
        assert_eq!(pack.0.len(), 1);
        assert_eq!(pack.0[0].name, island.name);
        assert!(pools
            .resolve_chaos_layout(&["M21".into(), "ARN".into()], 2, 6, 42)
            .is_ok());
    }

    #[test]
    fn loads_pools_by_case_insensitive_set_code() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(
            file,
            r#"{{
                "TST": {{
                    "code": "TST",
                    "name": "Test Set",
                    "release_date": null,
                    "pack_variants": [],
                    "pack_variants_total_weight": 0,
                    "sheets": {{}},
                    "prints": [],
                    "basic_lands": []
                }}
            }}"#
        )
        .unwrap();

        let pools = DraftPools::from_path(file.path()).unwrap();

        assert_eq!(pools.len(), 1);
        assert!(pools.pool_for_set("TST").is_some());
        assert!(pools.pool_for_set("tst").is_some());
        assert!(pools.generator_for_sequence(&["TST".to_string()]).is_ok());
        assert!(pools
            .generator_for_sequence(&["missing".to_string()])
            .is_err());
    }

    /// A pod may draft the same set in several packs and different sets in
    /// others; both must resolve off one pool map, and a code with no data must
    /// name itself rather than yielding a short draft.
    #[test]
    fn resolves_a_repeated_and_mixed_pack_sequence() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(file, "{}", two_set_pool_json()).unwrap();

        let pools = DraftPools::from_path(file.path()).unwrap();

        assert!(pools
            .generator_for_sequence(&["AAA".to_string(), "BBB".to_string(), "AAA".to_string()])
            .is_ok());
        assert!(pools
            .generator_for_sequence(&["aaa".to_string(), "bbb".to_string()])
            .is_ok());
        // `PackGenerator` derives no `Debug`, so the error is read off the
        // `Err` arm rather than through `unwrap_err`.
        assert_eq!(
            pools
                .generator_for_sequence(&["AAA".to_string(), "ZZZ".to_string()])
                .err(),
            Some("No draft pool data for set: ZZZ".to_string())
        );
        assert!(pools.generator_for_sequence(&[]).is_err());
    }

    #[test]
    fn chaos_admission_persists_exact_server_generated_assignments() {
        let pools = in_memory_pools([("AAA", 15), ("BBB", 15)]);
        let candidates = vec!["AAA".to_string(), "BBB".to_string()];

        let (layout, cards_per_pack) = pools
            .resolve_chaos_layout(&candidates, 3, 2, 7)
            .expect("equal-size candidates are a valid Chaos source");

        assert_eq!(cards_per_pack, 15);
        let SetLayout::Chaos {
            candidate_codes,
            assignments,
        } = layout
        else {
            panic!("Chaos admission must persist a Chaos layout");
        };
        assert_eq!(candidate_codes, candidates);
        assert_eq!(assignments.len(), 3);
        assert!(assignments.iter().all(|rounds| rounds.len() == 2));
        assert!(assignments
            .iter()
            .flatten()
            .all(|code| ["AAA", "BBB"].contains(&code.as_str())));
    }

    #[test]
    fn chaos_admission_rejects_different_candidate_pack_sizes() {
        let pools = in_memory_pools([("AAA", 15), ("BBB", 14)]);
        let error = pools
            .resolve_chaos_layout(&["AAA".to_string(), "BBB".to_string()], 2, 3, 9)
            .expect_err("Chaos cannot mix candidates with different pack sizes");

        assert!(error.contains("share one MTGJSON pack size"), "{error}");
    }

    #[test]
    fn loads_unglued_pool_with_mixed_variants_and_resolves_ten_cards_per_pack() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(
            file,
            r#"{{
                "ugl": {{
                    "code": "UGL",
                    "name": "Unglued",
                    "release_date": null,
                    "pack_variants": [
                        {{
                            "contents": [
                                {{ "slot": "basic", "count": 1, "choices": [] }},
                                {{ "slot": "common", "count": 6, "choices": [] }},
                                {{ "slot": "rare", "count": 1, "choices": [] }},
                                {{ "slot": "uncommon", "count": 2, "choices": [] }}
                            ],
                            "weight": 3
                        }},
                        {{
                            "contents": [
                                {{ "slot": "basic", "count": 1, "choices": [] }},
                                {{ "slot": "common", "count": 6, "choices": [] }},
                                {{ "slot": "rare", "count": 1, "choices": [] }},
                                {{ "slot": "uncommon", "count": 1, "choices": [] }}
                            ],
                            "weight": 2
                        }}
                    ],
                    "pack_variants_total_weight": 5,
                    "sheets": {{}},
                    "prints": [],
                    "basic_lands": []
                }}
            }}"#
        )
        .unwrap();

        let pools = DraftPools::from_path(file.path()).unwrap();
        let pool = pools.pool_for_set("UGL").expect("UGL pool present");
        assert_eq!(pool.cards_per_pack(), Some(10));
        assert!(pools.generator_for_sequence(&["UGL".to_string()]).is_ok());
    }

    fn two_set_pool_json() -> String {
        let entry = |code: &str| {
            format!(
                r#""{code}": {{
                    "code": "{code}",
                    "name": "Set {code}",
                    "release_date": null,
                    "pack_variants": [],
                    "pack_variants_total_weight": 0,
                    "sheets": {{}},
                    "prints": [],
                    "basic_lands": []
                }}"#
            )
        };
        format!("{{{}, {}}}", entry("AAA"), entry("BBB"))
    }
}
