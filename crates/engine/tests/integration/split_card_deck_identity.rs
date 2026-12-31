//! Deck entries keep the face their name resolved to as their identity, while every
//! deck-level check reads the whole card's off-stack characteristics through the shared
//! authority (`DeckEntry::from_resolved_face`).
//!
//! CR 709.4: in every zone except the stack a split card's characteristics are those
//! of its two halves combined; CR 709.4b gives it the combined mana value and CR
//! 709.4c "each card type specified on either of its halves".
//!
//! Card records checked against MTGJSON AtomicCards (`data/mtgjson/AtomicCards.json`):
//! Cease // Desist (Cease {1}{B/G} Instant, Desist {4}{G/W}{G/W} Sorcery, mana value
//! 8), Divination ({2}{U} Sorcery, "Draw two cards."), standalone Bind ({1}{G}
//! Instant, mana value 2), Bind // Liberate (Bind {1}{G} Instant, Liberate {1}{W}
//! Instant, mana value 4), Fire // Ice (Fire {1}{R} Instant, Ice {1}{U} Instant),
//! Forest, Umori, the Collector ({2}{B/G}{B/G} Legendary Creature — Ooze, "Companion —
//! Each nonland card in your starting deck shares a card type.") and Lutri, the
//! Spellchaser ({1}{U/R}{U/R} Legendary Creature — Elemental Otter, "Companion — Each
//! nonland card in your starting deck has a different name.").

use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_loading::{resolve_player_deck_list, DeckEntry, PlayerDeckList};
use engine::game::deck_validation::companion_eligibility_for_deck;
use engine::types::card_type::CoreType;
use serde_json::{json, Value};

use crate::support::shared_card_db;

const CEASE_DESIST: &str = "ba4d644f-1931-4fc4-aed5-681a476a5a58";
const BIND: &str = "2b9557df-7158-4ada-be77-5c346851a568";
const BIND_LIBERATE: &str = "ff7c12dd-1a1a-417a-b08a-d1346430858e";
const FIRE_ICE: &str = "ae92942b-919c-4ea9-b693-85fcef765d5a";
const UMORI: &str = "Umori, the Collector";
const LUTRI: &str = "Lutri, the Spellchaser";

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

fn companion(mut face: Value, condition: &str) -> Value {
    face["keywords"] = json!([{ "Companion": { "type": condition } }]);
    face
}

fn instant(name: &str, oracle_id: &str, mana_cost: Value) -> Value {
    face(name, oracle_id, mana_cost, (&[], &["Instant"], &[]))
}

fn database() -> CardDatabase {
    let cards = [
        (
            "cease",
            half(instant("Cease", CEASE_DESIST, cost(&["BlackGreen"], 1)), 0),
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
        ("bind", instant("Bind", BIND, cost(&["Green"], 1))),
        (
            "bind [ff7c12dd-1a1a-417a-b08a-d1346430858e]",
            half(instant("Bind", BIND_LIBERATE, cost(&["Green"], 1)), 0),
        ),
        (
            "liberate [ff7c12dd-1a1a-417a-b08a-d1346430858e]",
            half(instant("Liberate", BIND_LIBERATE, cost(&["White"], 1)), 1),
        ),
        (
            "fire",
            half(instant("Fire", FIRE_ICE, cost(&["Red"], 1)), 0),
        ),
        ("ice", half(instant("Ice", FIRE_ICE, cost(&["Blue"], 1)), 1)),
        (
            "forest",
            face(
                "Forest",
                "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6",
                json!({ "type": "NoCost" }),
                (&["Basic"], &["Land"], &["Forest"]),
            ),
        ),
        (
            "umori, the collector",
            companion(
                face(
                    UMORI,
                    "913383a1-9c0d-40a1-8c5a-b0a8a95c09a6",
                    cost(&["BlackGreen", "BlackGreen"], 2),
                    (&["Legendary"], &["Creature"], &["Ooze"]),
                ),
                "SharedCardType",
            ),
        ),
        (
            "lutri, the spellchaser",
            companion(
                face(
                    LUTRI,
                    "158a6225-a246-4fd6-aa57-0df8067b4383",
                    cost(&["BlueRed", "BlueRed"], 1),
                    (&["Legendary"], &["Creature"], &["Elemental", "Otter"]),
                ),
                "Singleton",
            ),
        ),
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

fn eligible(db: &CardDatabase, companion: &str, cards: &[&str]) -> Option<bool> {
    companion_eligibility_for_deck(db, &with_forests(cards), &[], false, companion, 40)
}

fn main_deck(db: &CardDatabase, cards: &[&str]) -> Vec<DeckEntry> {
    let list = PlayerDeckList {
        main_deck: names(cards),
        ..Default::default()
    };
    resolve_player_deck_list(db, &ComboTable::default(), &list).main_deck
}

/// CR 702.139a + CR 709.4c: Umori's starting deck shares a card type when its split
/// card is named by either half, since Cease // Desist is an instant and a sorcery and
/// Divination is a sorcery; standalone Bind (an instant) with Divination shares none.
#[test]
fn umori_reads_both_halves_card_types_whichever_half_the_deck_names() {
    let db = database();
    for named in ["Cease", "Desist"] {
        assert_eq!(
            eligible(&db, UMORI, &[named, "Divination"]),
            Some(true),
            "{named} + Divination shares the sorcery type"
        );
    }
    assert_eq!(
        eligible(&db, UMORI, &["Bind", "Divination"]),
        Some(false),
        "an instant and a sorcery share no card type"
    );
}

/// Distinct cards with distinct names stay distinct deck entries in either listing
/// order: standalone Bind (mana value 2) and Bind // Liberate listed by its Liberate
/// half (CR 709.4b: mana value 2 + 2 = 4), each keeping the name and identity it was
/// listed under, while the deck-level characteristics are the whole card's.
#[test]
fn a_split_card_listed_by_its_second_half_stays_its_own_deck_entry() {
    let db = database();
    let liberate = "liberate [ff7c12dd-1a1a-417a-b08a-d1346430858e]";
    for order in [["Bind", liberate], [liberate, "Bind"]] {
        let entries = main_deck(&db, &order);
        let mut seen: Vec<(&str, Option<&str>, u32, u32)> = entries
            .iter()
            .map(|entry| {
                (
                    entry.card.name.as_str(),
                    entry.card.scryfall_oracle_id.as_deref(),
                    entry.count,
                    entry.off_stack_mana_value(),
                )
            })
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                ("Bind", Some(BIND), 1, 2),
                ("Liberate", Some(BIND_LIBERATE), 1, 4),
            ],
            "{order:?}"
        );
    }
}

/// CR 702.139a + CR 201.2b: Lutri refuses a starting deck with two nonland cards that
/// share a name, whether the deck spells the card by its half or its full name, and
/// admits one whose nonland names differ.
#[test]
fn lutri_refuses_a_repeated_name_and_admits_distinct_names() {
    let db = database();
    assert_eq!(eligible(&db, LUTRI, &["Fire", "Fire"]), Some(false));
    assert_eq!(
        eligible(&db, LUTRI, &["Fire // Ice", "Fire // Ice"]),
        Some(false)
    );
    assert_eq!(
        eligible(&db, LUTRI, &["Fire // Ice", "Divination"]),
        Some(true)
    );
}

/// CR 709.4c + CR 702.127a: an aftermath card is a split card. Its full printed name finds
/// it, and Destined // Lead (Destined {1}{B} Instant, Lead {3}{G} Sorcery with aftermath) is
/// both an instant and a sorcery in a deck, whichever half names it.
#[test]
fn an_aftermath_card_is_one_split_card_in_a_deck() {
    let db = shared_card_db().expect("integration card fixture");
    let memory = db.get_face_by_name("Memory").expect("Memory is loaded");
    let whole = db
        .get_face_by_name("Commit // Memory")
        .expect("the full name finds the card");
    assert_eq!(whole.name, "Commit");
    assert_eq!(whole.scryfall_oracle_id, memory.scryfall_oracle_id);

    for named in ["Destined", "Lead"] {
        let [entry] = main_deck(db, &[named]).try_into().expect("one entry");
        let types = &entry.off_stack_card_type().core_types;
        assert_eq!(types, &[CoreType::Instant, CoreType::Sorcery], "{named}");
        assert_eq!(entry.off_stack_mana_value(), 6, "{named}");
    }
}
