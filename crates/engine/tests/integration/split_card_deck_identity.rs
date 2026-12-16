//! Deck-level identity and off-stack characteristics of split cards, read through the
//! shared whole-card authority (`DeckEntry::from_resolved_face`).
//!
//! CR 709.4: in every zone except the stack a split card's characteristics are those
//! of its two halves combined; CR 709.4b gives it the combined mana value and CR
//! 709.4c "each card type specified on either of its halves". Either half's name is
//! one copy of the card, while a split card whose front half shares a printed name
//! with another card stays a distinct card.
//!
//! Records transcribed from the card export (MTGJSON-derived): Cease // Desist
//! (Cease {1}{B/G} Instant, Desist {4}{G/W}{G/W} Sorcery), Divination ({2}{U}
//! Sorcery, "Draw two cards."), standalone Smelt ({R} Instant, "Destroy target
//! artifact."), the Mystery Booster playtest split card Smelt // Herd (Smelt {R}
//! Instant, Herd {5}{G} Sorcery, "Create three 2/2 green Elk creature tokens."),
//! Forest, and Umori, the Collector ({2}{B/G}{B/G} Creature — "Companion — Each
//! nonland card in your starting deck shares a card type.").

use engine::analysis::deck_signals::resolve_bracket_sections;
use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_loading::{resolve_player_deck_list, DeckEntry, PlayerDeckList};
use engine::game::deck_validation::companion_eligibility_for_deck;
use serde_json::{json, Value};

const CEASE_DESIST: &str = "o-cease-desist";
const SMELT_HERD: &str = "5db492f2-21c0-4eee-843a-509fa0d3a327";
const SMELT: &str = "b5f4b732-099c-46e7-a03d-d8e4c78245b8";
const UMORI: &str = "Umori, the Collector";

fn cost(shards: &[&str], generic: u32) -> Value {
    json!({ "type": "Cost", "shards": shards, "generic": generic })
}

fn face(
    name: &str,
    oracle_id: &str,
    mana_cost: Value,
    types: (&[&str], &[&str], &[&str]),
) -> Value {
    let (supertypes, core_types, subtypes) = types;
    json!({
        "name": name,
        "mana_cost": mana_cost,
        "card_type": { "supertypes": supertypes, "core_types": core_types, "subtypes": subtypes },
        "power": null, "toughness": null, "loyalty": null, "defense": null,
        "oracle_text": null, "non_ability_text": null, "flavor_name": null,
        "keywords": [], "abilities": [], "triggers": [], "static_abilities": [],
        "replacements": [], "color_override": null, "color_identity": [],
        "scryfall_oracle_id": oracle_id, "legalities": {}
    })
}

/// One half of a split card at its recorded face order.
fn half(mut face: Value, face_order: usize) -> Value {
    face["layout"] = json!("split");
    face["face_index"] = json!(face_order);
    face
}

fn database() -> CardDatabase {
    let mut umori = face(
        UMORI,
        "913383a1-9c0d-40a1-8c5a-b0a8a95c09a6",
        cost(&["BlackGreen", "BlackGreen"], 2),
        (&[], &["Creature"], &["Ooze"]),
    );
    umori["keywords"] = json!([{ "Companion": { "type": "SharedCardType" } }]);
    let cards = [
        (
            "cease",
            half(
                face(
                    "Cease",
                    CEASE_DESIST,
                    cost(&["BlackGreen"], 1),
                    (&[], &["Instant"], &[]),
                ),
                0,
            ),
        ),
        (
            "desist",
            half(
                face(
                    "Desist",
                    CEASE_DESIST,
                    cost(&["GreenWhite", "GreenWhite"], 4),
                    (&[], &["Sorcery"], &[]),
                ),
                1,
            ),
        ),
        (
            "divination",
            face(
                "Divination",
                "273b339c-964b-4a18-8eb5-ceb8abcdfd9e",
                cost(&["Blue"], 2),
                (&[], &["Sorcery"], &[]),
            ),
        ),
        (
            "smelt",
            face("Smelt", SMELT, cost(&["Red"], 0), (&[], &["Instant"], &[])),
        ),
        (
            "smelt [5db492f2-21c0-4eee-843a-509fa0d3a327]",
            half(
                face(
                    "Smelt",
                    SMELT_HERD,
                    cost(&["Red"], 0),
                    (&[], &["Instant"], &[]),
                ),
                0,
            ),
        ),
        (
            "herd",
            half(
                face(
                    "Herd",
                    SMELT_HERD,
                    cost(&["Green"], 5),
                    (&[], &["Sorcery"], &[]),
                ),
                1,
            ),
        ),
        (
            "forest",
            face(
                "Forest",
                "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6",
                json!({ "type": "NoCost" }),
                (&["Basic"], &["Land"], &["Forest"]),
            ),
        ),
        ("umori, the collector", umori),
    ];
    let map: serde_json::Map<String, Value> = cards
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    CardDatabase::from_json_str(&Value::Object(map).to_string()).expect("the export imports")
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn with_forests(cards: &[&str]) -> Vec<String> {
    let mut deck = names(cards);
    deck.resize(40, "Forest".to_string());
    deck
}

fn main_deck(db: &CardDatabase, cards: &[&str]) -> Vec<DeckEntry> {
    let list = PlayerDeckList {
        main_deck: names(cards),
        ..Default::default()
    };
    resolve_player_deck_list(db, &ComboTable::default(), &list).main_deck
}

fn entry_for<'a>(entries: &'a [DeckEntry], oracle_id: &str) -> &'a DeckEntry {
    entries
        .iter()
        .find(|entry| entry.card.scryfall_oracle_id.as_deref() == Some(oracle_id))
        .unwrap_or_else(|| panic!("an entry for {oracle_id}: {entries:?}"))
}

/// CR 702.139a + CR 709.4c: Umori's starting deck shares a card type when its split
/// card is named by either half, since Cease // Desist is an instant and a sorcery and
/// Divination is a sorcery; standalone Smelt (an instant) with Divination shares none.
#[test]
fn umori_reads_both_halves_card_types_whichever_half_the_deck_names() {
    let db = database();
    for named in ["Cease", "Desist"] {
        assert_eq!(
            companion_eligibility_for_deck(
                &db,
                &with_forests(&[named, "Divination"]),
                &[],
                false,
                UMORI,
                40,
            ),
            Some(true),
            "{named} + Divination shares the sorcery type"
        );
    }
    assert_eq!(
        companion_eligibility_for_deck(
            &db,
            &with_forests(&["Smelt", "Divination"]),
            &[],
            false,
            UMORI,
            40,
        ),
        Some(false),
        "an instant and a sorcery share no card type"
    );
}

/// CR 709.4 + CR 709.4b: standalone Smelt and Smelt // Herd are distinct cards with
/// distinct mana values (1, and 1 + 6 = 7), in either listing order, through deck
/// loading and the bracket signals; the two halves of one split card still count as
/// copies of one card.
#[test]
fn a_split_cards_front_half_never_merges_with_a_same_named_card() {
    let db = database();
    for order in [["Smelt", "Herd"], ["Herd", "Smelt"]] {
        let entries = main_deck(&db, &order);
        assert_eq!(entries.len(), 2, "{order:?}: {entries:?}");
        let standalone = entry_for(&entries, SMELT);
        assert_eq!(
            (standalone.count, standalone.off_stack_mana_value()),
            (1, 1)
        );
        let split = entry_for(&entries, SMELT_HERD);
        assert_eq!((split.count, split.off_stack_mana_value()), (1, 7));

        let list = PlayerDeckList {
            main_deck: names(&order),
            ..Default::default()
        };
        let resolved = resolve_bracket_sections(&list, &db);
        let mut signals: Vec<(Option<&str>, u32, u32)> = resolved
            .cards
            .iter()
            .map(|card| {
                (
                    card.face.scryfall_oracle_id.as_deref(),
                    card.count,
                    card.mana_value,
                )
            })
            .collect();
        signals.sort();
        let mut expected = vec![(Some(SMELT_HERD), 1, 7), (Some(SMELT), 1, 1)];
        expected.sort();
        assert_eq!(signals, expected, "{order:?}");
    }

    let halves = main_deck(&db, &["Cease", "Desist"]);
    assert_eq!(halves.len(), 1, "{halves:?}");
    assert_eq!(halves[0].count, 2);
    assert_eq!(halves[0].off_stack_mana_value(), 8);
}
