use rand::seq::SliceRandom;
use serde::Serialize;

use engine::database::CardDatabase;
use engine::game::deck_loading::DeckEntry;
use engine::parser::oracle::draft_effect_from_oracle_text;
use engine::types::card_type::{CardType, CoreType};
use engine::types::mana::ManaColor;

use crate::pack_source::PackSource;
use crate::types::{
    DeckAddableCards, DraftCardInstance, DraftConfig, DraftError, DraftPack, DraftSession,
    DraftSource,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CubeListEntry {
    pub name: String,
    pub count: u32,
    /// Optional Scryfall oracle id, carried by CubeCobra-fetched lists as a
    /// trailing `[oracle-id]` annotation. Used as a resolution fallback when the
    /// source's cached name no longer matches the printed name (e.g. a cube
    /// snapshotted under a set's pre-reveal placeholder names). Manual paste
    /// lists omit it.
    pub oracle_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
pub enum CubeImportError {
    #[error("line {line}: expected '<count> <card name>'")]
    InvalidLine { line: usize },
    #[error("card not found: {name}")]
    UnknownCard { name: String },
    #[error("too many custom addable cards: {count} (at most {max})")]
    TooManyAddableCards { count: usize, max: usize },
}

/// Every import error in its own words (each variant's message), joined: the
/// text a player reads when a cube cannot start, with the counts and limits
/// the errors carry.
pub fn describe_cube_import_errors(errors: &[CubeImportError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn parse_cube_list(text: &str) -> Result<Vec<CubeListEntry>, Vec<CubeImportError>> {
    let mut entries = Vec::new();
    let mut errors = Vec::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let Some((count_text, name)) = line.split_once(char::is_whitespace) else {
            errors.push(CubeImportError::InvalidLine { line: idx + 1 });
            continue;
        };
        let Ok(count) = count_text.parse::<u32>() else {
            errors.push(CubeImportError::InvalidLine { line: idx + 1 });
            continue;
        };
        let (name, oracle_id) = split_oracle_id(name.trim());
        if count == 0 || name.is_empty() {
            errors.push(CubeImportError::InvalidLine { line: idx + 1 });
            continue;
        }

        entries.push(CubeListEntry {
            name: name.to_string(),
            count,
            oracle_id,
        });
    }

    if errors.is_empty() {
        Ok(entries)
    } else {
        Err(errors)
    }
}

/// Split an optional trailing `[oracle-id]` annotation off a cube line's name.
/// CubeCobra-fetched lists append each card's Scryfall oracle id so imports stay
/// resilient when the source's cached name drifts from the printed name; manual
/// paste lists omit it. Only a bracketed UUID-shaped token is treated as an id,
/// so card names that happen to end in brackets are left intact.
fn split_oracle_id(name: &str) -> (&str, Option<String>) {
    if let Some(without_close) = name.strip_suffix(']') {
        if let Some((before, candidate)) = without_close.rsplit_once('[') {
            if is_oracle_id(candidate) {
                return (before.trim_end(), Some(candidate.to_string()));
            }
        }
    }
    (name, None)
}

/// A Scryfall oracle id is a UUID: ASCII hex digits and hyphens, with at least
/// one hyphen. This guard distinguishes ids from any incidental `[...]` suffix
/// in a real card name.
fn is_oracle_id(candidate: &str) -> bool {
    candidate.contains('-') && candidate.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

pub fn cube_cards_from_entries(
    entries: &[CubeListEntry],
    db: &CardDatabase,
) -> Result<Vec<DraftCardInstance>, Vec<CubeImportError>> {
    let mut cards = Vec::new();
    let mut errors = Vec::new();

    for entry in entries {
        // Name first (stable for the vast majority and works for manual paste
        // lists), oracle id as a fallback for names the source cached wrong.
        let face = db.get_face_by_name(&entry.name).or_else(|| {
            entry
                .oracle_id
                .as_deref()
                .and_then(|oracle_id| db.get_face_by_oracle_id(oracle_id))
        });
        let Some(face) = face else {
            errors.push(CubeImportError::UnknownCard {
                name: entry.name.clone(),
            });
            continue;
        };

        let entry_card = DeckEntry::from_resolved_face(db, face, 1);
        for copy in 0..entry.count {
            let index = cards.len();
            cards.push(card_instance_from_entry(
                db,
                &entry_card,
                format!("cube-source-{index}-{copy}"),
                (index + 1).to_string(),
            ));
        }
    }

    if errors.is_empty() {
        Ok(cards)
    } else {
        Err(errors)
    }
}

pub fn resolve_addable_cards(
    addable_cards: &DeckAddableCards,
    db: &CardDatabase,
) -> Result<DeckAddableCards, Vec<CubeImportError>> {
    let mut resolved = addable_cards.clone();
    let mut custom = Vec::with_capacity(addable_cards.custom.len());
    let mut errors = Vec::new();

    for name in &addable_cards.custom {
        match db.get_face_by_name(name) {
            Some(face) => custom.push(face.name.clone()),
            None => errors.push(CubeImportError::UnknownCard { name: name.clone() }),
        }
    }

    custom.sort();
    custom.dedup();
    resolved.custom = custom;
    // The bound every view's `addable_cards` (and so every P2P guest) relies on.
    if let Err(limit) = resolved.admit_custom_limit() {
        errors.push(CubeImportError::TooManyAddableCards {
            count: limit.count,
            max: limit.max,
        });
    }

    if errors.is_empty() {
        Ok(resolved)
    } else {
        Err(errors)
    }
}

/// CR 712.6a + CR 710.2 + CR 716.4 + CR 202.3d + CR 709.4b + CR 709.4c: a Cube
/// copy carries the whole card's characteristics off the battlefield and stack,
/// read through the engine's one off-stack authority
/// (`DeckEntry::from_resolved_face`): a double-faced card listed by any face is
/// its front face (name, type line, rules text), a flip or adventurer card has
/// its normal characteristics, and a split card's mana value is the combined
/// value of both halves, with the card types of either half.
fn card_instance_from_entry(
    db: &CardDatabase,
    entry: &DeckEntry,
    instance_id: String,
    collector_number: String,
) -> DraftCardInstance {
    let face = entry.off_stack_face();
    DraftCardInstance {
        instance_id,
        set_code: "CUBE".to_string(),
        collector_number,
        printing: None,
        rarity: "cube".to_string(),
        name: face.name.clone(),
        colors: card_colors(db, entry),
        cmc: u8::try_from(entry.off_stack_mana_value()).unwrap_or(u8::MAX),
        type_line: type_line(entry.off_stack_card_type()),
        land_kind: Some(crate::workspace::land_kind_for_card_type(
            entry.off_stack_card_type(),
        )),
        draft_effect: face
            .oracle_text
            .as_deref()
            .and_then(draft_effect_from_oracle_text),
    }
}

/// Refresh saved Cube copies, including undealt packs and the FIFO audit inventory.
/// Old snapshots cached the characteristics of just one face.
pub fn refresh_cube_copies(
    session: &mut DraftSession,
    db: Option<&CardDatabase>,
) -> Result<(), String> {
    if !matches!(session.config.source, DraftSource::Cube { .. }) {
        return Ok(());
    }
    let refresh = |card: &mut DraftCardInstance| -> Result<(), String> {
        let db = db.ok_or("Cannot restore Cube without the card database")?;
        let face = db
            .get_face_by_name(&card.name)
            .ok_or_else(|| format!("Cannot restore Cube: card not found: {}", card.name))?;
        let entry = DeckEntry::from_resolved_face(db, face, 1);
        *card = DraftCardInstance {
            // Accepted decks match a saved copy by both ID and name. Only
            // fresh imports may replace a back-face name with the front face.
            name: std::mem::take(&mut card.name),
            printing: card.printing.take(),
            set_code: std::mem::take(&mut card.set_code),
            rarity: std::mem::take(&mut card.rarity),
            ..card_instance_from_entry(
                db,
                &entry,
                std::mem::take(&mut card.instance_id),
                std::mem::take(&mut card.collector_number),
            )
        };
        Ok(())
    };
    session.pools.iter_mut().flatten().try_for_each(refresh)?;
    for pack in session
        .packs_by_seat
        .iter_mut()
        .flatten()
        .chain(session.current_pack.iter_mut().flatten())
    {
        pack.0.iter_mut().try_for_each(refresh)?;
    }
    if let Some(fifo) = &mut session.fifo {
        for queued in fifo.seats.iter_mut().flat_map(|seat| &mut seat.queue) {
            queued.pack.0.iter_mut().try_for_each(refresh)?;
        }
        for record in fifo.cards.values_mut() {
            refresh(&mut record.card)?;
        }
    }
    if let Some(stack) = &mut session.shared_stack {
        stack
            .main_stack
            .iter_mut()
            .chain(stack.piles.iter_mut().flatten())
            .chain(stack.forced_draws.iter_mut().flatten())
            .try_for_each(refresh)?;
    }
    Ok(())
}

pub(crate) fn card_colors(db: &CardDatabase, entry: &DeckEntry) -> Vec<String> {
    mana_color_letters(&db.off_stack_colors_for_face(entry.off_stack_face()))
}

pub(crate) fn mana_color_letters(colors: &[ManaColor]) -> Vec<String> {
    colors.iter().map(mana_color_letter).collect()
}

fn mana_color_letter(color: &ManaColor) -> String {
    match color {
        ManaColor::White => "W",
        ManaColor::Blue => "U",
        ManaColor::Black => "B",
        ManaColor::Red => "R",
        ManaColor::Green => "G",
    }
    .to_string()
}

pub(crate) fn type_line(card_type: &CardType) -> String {
    // CR 205.1: the type line also contains the card's supertype(s), if
    // applicable — e.g. "Legendary" before the core type. Pool search matches
    // each database face's type line, so omitting a supertype drops a printed
    // part of the type line from search (e.g. "legendary" must find Ormendahl
    // through Westvale Abbey).
    let mut parts: Vec<String> = card_type
        .supertypes
        .iter()
        .map(ToString::to_string)
        .collect();
    parts.extend(
        card_type
            .core_types
            .iter()
            .map(|c| core_type_name(c).to_owned()),
    );
    let core = parts.join(" ");
    if card_type.subtypes.is_empty() {
        core
    } else {
        format!("{} — {}", core, card_type.subtypes.join(" "))
    }
}

fn core_type_name(core_type: &CoreType) -> &'static str {
    match core_type {
        CoreType::Artifact => "Artifact",
        CoreType::Battle => "Battle",
        CoreType::Creature => "Creature",
        CoreType::Dungeon => "Dungeon",
        CoreType::Enchantment => "Enchantment",
        CoreType::Instant => "Instant",
        CoreType::Kindred => "Kindred",
        CoreType::Land => "Land",
        CoreType::Plane => "Plane",
        CoreType::Phenomenon => "Phenomenon",
        CoreType::Scheme => "Scheme",
        CoreType::Conspiracy => "Conspiracy",
        CoreType::Boss => "Boss",
        CoreType::Event => "Event",
        CoreType::Vanguard => "Vanguard",
        CoreType::Planeswalker => "Planeswalker",
        CoreType::Sorcery => "Sorcery",
        CoreType::Tribal => "Tribal",
    }
}

pub struct CubePackSource {
    cards: Vec<DraftCardInstance>,
}

impl CubePackSource {
    pub fn new(cards: Vec<DraftCardInstance>) -> Self {
        Self { cards }
    }
}

impl PackSource for CubePackSource {
    fn booster_pack_pool(&self) -> Option<Vec<String>> {
        Some(self.cards.iter().map(|card| card.name.clone()).collect())
    }

    fn generate_pack(
        &self,
        _rng: &mut dyn rand::RngCore,
        _seat: u8,
        _pack_number: u8,
    ) -> DraftPack {
        DraftPack(Vec::new())
    }

    fn generate_packs(
        &self,
        rng: &mut dyn rand::RngCore,
        config: &DraftConfig,
        seat_count: u8,
    ) -> Result<Vec<Vec<DraftPack>>, DraftError> {
        let required =
            seat_count as usize * config.pack_count as usize * config.cards_per_pack as usize;
        if self.cards.len() < required {
            return Err(DraftError::InsufficientCards {
                available: self.cards.len(),
                required,
            });
        }

        let mut cards = self.cards.clone();
        cards.shuffle(rng);

        let mut packs = vec![Vec::with_capacity(config.pack_count as usize); seat_count as usize];
        let mut cursor = 0;
        for pack_number in 0..config.pack_count {
            for seat in 0..seat_count {
                let mut pack_cards = Vec::with_capacity(config.cards_per_pack as usize);
                for card_index in 0..config.cards_per_pack {
                    let mut card = cards[cursor].clone();
                    card.instance_id = format!("cube-{seat}-{pack_number}-{card_index}");
                    card.collector_number = format!("{}", cursor + 1);
                    pack_cards.push(card);
                    cursor += 1;
                }
                packs[seat as usize].push(DraftPack(pack_cards));
            }
        }

        Ok(packs)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use rand::SeedableRng;
    use rand_chacha::ChaCha8Rng;

    use super::*;
    use crate::types::MAX_CUSTOM_ADDABLE_CARDS;
    use crate::types::{
        DeckAddableCards, DraftKind, DraftSource, PodPolicy, SpectatorVisibility, TournamentFormat,
    };

    #[test]
    fn parses_counted_cube_list() {
        let entries = parse_cube_list("1 Lightning Bolt\n2 Island\n").unwrap();
        assert_eq!(entries[0].name, "Lightning Bolt");
        assert_eq!(entries[0].count, 1);
        assert_eq!(entries[1].name, "Island");
        assert_eq!(entries[1].count, 2);
    }

    #[test]
    fn cube_pack_source_deals_without_replacement() {
        let cards: Vec<DraftCardInstance> = (0..8)
            .map(|i| DraftCardInstance {
                instance_id: format!("source-{i}"),
                name: format!("Card {i}"),
                set_code: "CUBE".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "cube".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();
        let source = CubePackSource::new(cards);
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::Cube {
                id: "cube".to_string(),
                name: "Cube".to_string(),
            },
            set_code: "cube".to_string(),
            kind: DraftKind::Quick,
            pod_size: 2,
            cards_per_pack: 2,
            pack_count: 2,
            min_deck_size: 4,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 1,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::Public,
        };
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        let packs = source.generate_packs(&mut rng, &config, 2).unwrap();
        let names: Vec<String> = packs
            .iter()
            .flat_map(|seat| seat.iter())
            .flat_map(|pack| pack.0.iter())
            .map(|card| card.name.clone())
            .collect();
        let unique: HashSet<String> = names.iter().cloned().collect();
        assert_eq!(names.len(), 8);
        assert_eq!(unique.len(), 8);
    }

    #[test]
    fn parses_oracle_id_annotation() {
        let entries = parse_cube_list(
            "1 Spider-Woman, Stunning Savior [be2b9c6d-4ecb-49ec-b276-4aa93c5dfc00]\n\
             2 Island\n\
             1 Weird Card [not-a-uuid!]\n",
        )
        .unwrap();
        // Annotated line: id stripped from the name, captured separately.
        assert_eq!(entries[0].name, "Spider-Woman, Stunning Savior");
        assert_eq!(
            entries[0].oracle_id.as_deref(),
            Some("be2b9c6d-4ecb-49ec-b276-4aa93c5dfc00")
        );
        // Plain manual line: no id.
        assert_eq!(entries[1].name, "Island");
        assert_eq!(entries[1].oracle_id, None);
        // A name that merely ends in brackets (non-UUID) is left intact.
        assert_eq!(entries[2].name, "Weird Card [not-a-uuid!]");
        assert_eq!(entries[2].oracle_id, None);
    }

    #[test]
    fn cube_cards_resolve_by_oracle_id_when_name_is_stale() {
        // A card present under its printed name, carrying a known oracle id.
        let mut map = serde_json::Map::new();
        map.insert(
            "spider-woman, stunning savior".to_string(),
            serde_json::json!({
                "name": "Spider-Woman, Stunning Savior",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Spider", "Hero"] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "color_override": null, "scryfall_oracle_id": "be2b9c6d-4ecb-49ec-b276-4aa93c5dfc00", "legalities": {}
            }),
        );
        let db = CardDatabase::from_json_str(&serde_json::to_string(&map).unwrap()).unwrap();

        // The import names the card by a stale pre-reveal placeholder that no
        // longer exists, but carries the correct oracle id.
        let entries = vec![CubeListEntry {
            name: "Makdee and Itla, Skysnarers".to_string(),
            count: 1,
            oracle_id: Some("be2b9c6d-4ecb-49ec-b276-4aa93c5dfc00".to_string()),
        }];
        let cards = cube_cards_from_entries(&entries, &db).unwrap();
        assert_eq!(cards.len(), 1);
        // Resolved to the real printed card via the oracle-id fallback.
        assert_eq!(cards[0].name, "Spider-Woman, Stunning Savior");
        let counted = CubeListEntry {
            count: 3,
            ..entries[0].clone()
        };
        let source = CubePackSource::new(cube_cards_from_entries(&[counted], &db).unwrap());
        assert_eq!(
            source.booster_pack_pool(),
            Some(vec!["Spider-Woman, Stunning Savior".to_string(); 3])
        );
    }

    /// CR 202.3d + CR 709.4b + CR 709.4c + CR 712.6a: a Cube copy reports the
    /// whole card off the stack, whichever face the list names: a split card's
    /// combined mana value under either half's name, and a double-faced card
    /// named by its back face as its front face.
    #[test]
    fn cube_import_reads_off_stack_characteristics_of_real_split_and_double_faced_cards() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let list = parse_cube_list(
            "1 Fire\n1 Ice\n1 Bala Ged Sanctuary\n1 Bala Ged Recovery\n1 Seat of the Synod\n",
        )
        .unwrap();
        let cards = cube_cards_from_entries(&list, &db).unwrap();
        let summary: Vec<(&str, u8, &str)> = cards
            .iter()
            .map(|card| (card.name.as_str(), card.cmc, card.type_line.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("Fire", 4, "Instant"),
                ("Ice", 4, "Instant"),
                ("Bala Ged Recovery", 3, "Sorcery"),
                ("Bala Ged Recovery", 3, "Sorcery"),
                ("Seat of the Synod", 0, "Artifact Land"),
            ]
        );
        // CR 105.2 + CR 709.4b: both halves contribute colors, rules text does not.
        assert!(cards[4].colors.is_empty());
        assert_eq!(cards[2].colors, ["G"]);
        use crate::view::{
            project_pool_listing, DraftPoolGroupKind, PoolGroupingKey, PoolListingRequest,
        };
        for (color, group, ids) in [
            (
                DraftPoolGroupKind::Colorless,
                DraftPoolGroupKind::Colorless,
                vec!["cube-source-4-0"],
            ),
            (
                DraftPoolGroupKind::Blue,
                DraftPoolGroupKind::Multicolor,
                vec!["cube-source-0-0", "cube-source-1-0"],
            ),
            (
                DraftPoolGroupKind::Red,
                DraftPoolGroupKind::Multicolor,
                vec!["cube-source-0-0", "cube-source-1-0"],
            ),
        ] {
            let listing = project_pool_listing(
                &cards,
                &PoolListingRequest {
                    distribution: None,
                    grouping: PoolGroupingKey::Color,
                    order: None,
                    filter: crate::view::PoolFilter {
                        colors: vec![color],
                        ..Default::default()
                    },
                },
                None,
            );
            assert_eq!(listing.groups.len(), 1);
            assert_eq!(listing.groups[0].kind, group);
            assert_eq!(listing.groups[0].instance_ids, ids);
        }
        assert_eq!(cards[0].colors, ["U", "R"]);
        assert_eq!(cards[1].colors, ["U", "R"]);

        // The Pool's ordering and mana-value filter read those values.
        let filter = crate::view::PoolFilter {
            mana_value: Some(crate::view::ManaValueRange {
                min: 4,
                max: Some(4),
            }),
            ..Default::default()
        };
        assert_eq!(
            crate::view::filter_pool_listing(&cards, &filter, None),
            ["cube-source-0-0", "cube-source-1-0"]
        );
    }

    #[test]
    fn cube_devoid_is_colorless_even_with_colored_mana_symbols() {
        use crate::view::{
            project_pool_listing, DraftPoolGroupKind, PoolGroupingKey, PoolListingRequest,
        };
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let cards =
            cube_cards_from_entries(&parse_cube_list("1 Kozilek's Return").unwrap(), &db).unwrap();
        let listing = |color| {
            project_pool_listing(
                &cards,
                &PoolListingRequest {
                    distribution: None,
                    grouping: PoolGroupingKey::Color,
                    order: None,
                    filter: crate::view::PoolFilter {
                        colors: vec![color],
                        ..Default::default()
                    },
                },
                None,
            )
        };
        let colorless = listing(DraftPoolGroupKind::Colorless);
        assert_eq!(colorless.matching, 1);
        assert_eq!(colorless.groups[0].kind, DraftPoolGroupKind::Colorless);
        assert_eq!(colorless.groups[0].instance_ids, ["cube-source-0-0"]);
        assert_eq!(listing(DraftPoolGroupKind::Red).matching, 0);
    }

    #[test]
    fn cube_cards_unknown_name_without_oracle_id_still_errors() {
        let db = CardDatabase::from_json_str("{}").unwrap();
        let entries = vec![CubeListEntry {
            name: "Not A Card".to_string(),
            count: 1,
            oracle_id: None,
        }];
        let errors = cube_cards_from_entries(&entries, &db).unwrap_err();
        assert!(matches!(
            &errors[0],
            CubeImportError::UnknownCard { name } if name == "Not A Card"
        ));
    }

    /// A database of `count` distinct vanilla creatures, "Card 0000" onward.
    fn database_of(count: usize) -> CardDatabase {
        let map: serde_json::Map<String, serde_json::Value> = (0..count)
            .map(|index| {
                let name = format!("Card {index:04}");
                (
                    name.to_lowercase(),
                    serde_json::json!({
                        "name": name,
                        "mana_cost": { "type": "NoCost" },
                        "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                        "power": null, "toughness": null, "loyalty": null, "defense": null,
                        "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                        "keywords": [], "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                        "color_override": null, "legalities": {}
                    }),
                )
            })
            .collect();
        CardDatabase::from_json_str(&serde_json::Value::Object(map).to_string()).unwrap()
    }

    // The bound a P2P guest relies on: no cube may authorize more custom
    // addable names than `MAX_CUSTOM_ADDABLE_CARDS`; exactly that many import.
    #[test]
    fn resolve_addable_cards_refuses_more_custom_names_than_the_cap() {
        let db = database_of(MAX_CUSTOM_ADDABLE_CARDS + 1);
        let addable = |count: usize| DeckAddableCards {
            policy: crate::types::DeckAddableCardPolicy::CustomOnly,
            custom: (0..count).map(|index| format!("Card {index:04}")).collect(),
        };
        let resolved = resolve_addable_cards(&addable(MAX_CUSTOM_ADDABLE_CARDS), &db).unwrap();
        assert_eq!(resolved.custom.len(), MAX_CUSTOM_ADDABLE_CARDS);
        let errors =
            resolve_addable_cards(&addable(MAX_CUSTOM_ADDABLE_CARDS + 1), &db).unwrap_err();
        assert_eq!(
            errors,
            vec![CubeImportError::TooManyAddableCards {
                count: MAX_CUSTOM_ADDABLE_CARDS + 1,
                max: MAX_CUSTOM_ADDABLE_CARDS,
            }]
        );
        // The player reads the count and the limit.
        assert_eq!(
            describe_cube_import_errors(&errors),
            format!(
                "too many custom addable cards: {} (at most {MAX_CUSTOM_ADDABLE_CARDS})",
                MAX_CUSTOM_ADDABLE_CARDS + 1
            )
        );
        // The same name listed twice counts once.
        let mut repeated = addable(MAX_CUSTOM_ADDABLE_CARDS);
        repeated.custom.push("Card 0000".to_string());
        assert!(resolve_addable_cards(&repeated, &db).is_ok());
    }

    #[test]
    fn resolve_addable_cards_reports_unknown_custom_card() {
        let db = CardDatabase::from_json_str("{}").unwrap();
        let addable = DeckAddableCards {
            policy: crate::types::DeckAddableCardPolicy::CustomOnly,
            custom: vec!["Not A Card".to_string()],
        };
        let errors = resolve_addable_cards(&addable, &db).unwrap_err();
        assert!(matches!(
            &errors[0],
            CubeImportError::UnknownCard { name } if name == "Not A Card"
        ));
    }

    // CR 205.1: a card's type line also contains its supertype(s), if any.
    #[test]
    fn type_line_includes_supertypes() {
        use engine::types::card_type::Supertype;
        let legendary_demon = CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Demon".to_string()],
        };
        assert_eq!(
            super::type_line(&legendary_demon),
            "Legendary Creature — Demon"
        );
        let plain_creature = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Bear".to_string()],
        };
        assert_eq!(super::type_line(&plain_creature), "Creature — Bear");
        let kindred_enchantment = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Kindred".to_string()],
        };
        assert_eq!(
            super::type_line(&kindred_enchantment),
            "Enchantment — Kindred"
        );
    }

    // Pool search matches each database face's type line including supertypes,
    // so a supertype-only query reaches an alternate face (CR 205.1).
    #[test]
    fn type_line_supertype_is_in_searchable_string() {
        use engine::types::card_type::Supertype;
        let ormendahl = CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Demon".to_string()],
        };
        let line = super::type_line(&ormendahl);
        assert_eq!(line, "Legendary Creature — Demon");
        // Before the supertype fix this line was "Creature — Demon" and the
        // query "legendary" dropped Ormendahl (and Westvale Abbey).
        assert!(line.to_lowercase().contains("legendary"));
    }

    /// CR 205.4c: the pool a cube host publishes to a guest who drafted Barry's
    /// Land, Snow-Covered Wastes and Savannah, made by the real import, draft
    /// and view projection. The client feeds this recorded view through the
    /// draft wire to a guest without card data (`LimitedDeckBuilder.test.tsx`),
    /// so a classification lost here or on the way fails a test.
    ///
    /// Re-record with `UPDATE_WIRE_GOLDEN=1`.
    #[test]
    fn a_cube_guests_published_pool_carries_each_land_classification() {
        use engine::types::player::PlayerId;

        use crate::session::apply;
        use crate::types::{DeckAddableCardPolicy, DraftAction, DraftSeat, DraftStatus};

        let land = |name: &str, supertypes: &[&str], subtypes: &[&str], text: &str| {
            serde_json::json!({
                "name": name,
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": supertypes, "core_types": ["Land"], "subtypes": subtypes,
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": text, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [], "static_abilities": [],
                "replacements": [], "color_override": null, "legalities": {}
            })
        };
        let db = CardDatabase::from_json_str(
            &serde_json::json!({
                "barry's land": land("Barry's Land", &["Basic"], &["Cloud"], "{T}: Add {C}."),
                "snow-covered wastes":
                    land("Snow-Covered Wastes", &["Basic", "Snow"], &[], "{T}: Add {C}."),
                "savannah": land("Savannah", &[], &["Forest", "Plains"], "({T}: Add {G} or {W}.)"),
            })
            .to_string(),
        )
        .unwrap();
        let entries = parse_cube_list("2 Barry's Land\n2 Snow-Covered Wastes\n2 Savannah").unwrap();
        let source = CubePackSource::new(cube_cards_from_entries(&entries, &db).unwrap());
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::Cube {
                id: "cube".to_string(),
                name: "Cube".to_string(),
            },
            set_code: "cube".to_string(),
            kind: DraftKind::Premier,
            pod_size: 2,
            cards_per_pack: 3,
            pack_count: 1,
            min_deck_size: 3,
            addable_cards: DeckAddableCards {
                policy: DeckAddableCardPolicy::CustomOnly,
                custom: vec!["Island".to_string()],
            },
            rng_seed: 1,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::Public,
        };
        let seats = (0..2)
            .map(|seat| DraftSeat::Human {
                player_id: PlayerId(seat),
                display_name: format!("Player {seat}"),
            })
            .collect();
        let mut session = DraftSession::new(config, seats, "cube-guest".to_string());
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // The guest (seat 1) takes a land it does not hold yet, and the host
        // (seat 0) one the guest already holds, so the guest gets all three.
        for _ in 0..3 {
            for seat in [1, 0] {
                let guest_holds: HashSet<&str> = session.pools[1]
                    .iter()
                    .map(|card| card.name.as_str())
                    .collect();
                let pack = &session.current_pack[usize::from(seat)].as_ref().unwrap().0;
                let picked = pack
                    .iter()
                    .find(|card| guest_holds.contains(card.name.as_str()) == (seat == 0))
                    .unwrap_or(&pack[0])
                    .instance_id
                    .clone();
                let pick = DraftAction::Pick {
                    seat,
                    card_instance_ids: vec![picked],
                };
                apply(&mut session, pick, None).unwrap();
            }
        }
        assert_eq!(session.status, DraftStatus::Deckbuilding);

        let view = serde_json::to_value(crate::view::filter_for_player(&session, 1)).unwrap();
        let mut kinds: Vec<(&str, &str)> = view["pool"]
            .as_array()
            .unwrap()
            .iter()
            .map(|card| {
                (
                    card["name"].as_str().unwrap(),
                    card["land_kind"].as_str().unwrap(),
                )
            })
            .collect();
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            [
                ("Barry's Land", "basic"),
                ("Savannah", "nonbasic"),
                ("Snow-Covered Wastes", "basic"),
            ]
        );

        let published = serde_json::json!({
            "pool": view["pool"],
            "addable_cards": view["addable_cards"],
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../client/src/test/fixtures/cube-guest-lands-view.json"
        );
        if std::env::var_os("UPDATE_WIRE_GOLDEN").is_some() {
            let text = serde_json::to_string_pretty(&published).unwrap();
            std::fs::write(path, format!("{text}\n")).expect("write the cube guest view golden");
        }
        let committed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path).expect("committed cube guest view golden"),
        )
        .unwrap();
        assert_eq!(
            published, committed,
            "the client's cube guest view golden drifted; re-run with UPDATE_WIRE_GOLDEN=1"
        );
    }
}
