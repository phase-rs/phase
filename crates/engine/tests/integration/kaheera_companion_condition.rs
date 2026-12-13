//! Kaheera's printed restriction through raw MTGJSON loading and deck admission.

use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::deck_validation::companion_eligibility_for_deck;
use serde_json::Value;

const KAHEERA: &str = "Kaheera, the Orphanguard";
const CAT: &str = "Savannah Lions";
const SPELL: &str = "Giant Growth";
const OFF_TYPE: &str = "Llanowar Elves";
const CHANGELING: &str = "Universal Automaton";
const SUBTYPE_CDA: &str = "Mistform Ultimus";
const CONDITIONAL_GRANT: &str = "Omo, Queen of Vesuva";
const CAT_COMMANDER: &str = "Arahbo, Roar of the World";
const OFF_TYPE_COMMANDER: &str = "Saffi Eriksdotter";

fn database() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        let raw = CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("raw Oracle fixture");
        let parsed = raw.export_subset_json(&[KAHEERA.to_owned()].into());
        let fixtures = crate::support::shared_card_db().expect("integration card fixture");
        let exported = fixtures.export_subset_json(
            &[
                CAT,
                SPELL,
                OFF_TYPE,
                CHANGELING,
                SUBTYPE_CDA,
                CONDITIONAL_GRANT,
                CAT_COMMANDER,
                OFF_TYPE_COMMANDER,
            ]
            .map(str::to_owned)
            .into(),
        );
        let parsed: serde_json::Map<String, Value> = serde_json::from_str(&parsed).unwrap();
        let mut exported: serde_json::Map<String, Value> = serde_json::from_str(&exported).unwrap();
        exported.extend(parsed);
        CardDatabase::from_json_str(&Value::Object(exported).to_string()).unwrap()
    })
}

fn eligible(deck: &[&str], commander: Option<&str>) -> Option<bool> {
    let db = database();
    for name in deck.iter().copied().chain(commander) {
        assert!(
            db.get_face_by_name(name).is_some(),
            "missing fixture {name}"
        );
    }
    companion_eligibility_for_deck(
        db,
        &deck
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
        &commander.map(str::to_owned).into_iter().collect::<Vec<_>>(),
        commander.is_some(),
        KAHEERA,
        60,
    )
}

#[test]
fn kaheera_checks_only_creature_cards_against_the_allowed_types() {
    assert_eq!(eligible(&[CAT, SPELL], None), Some(true));
    assert_eq!(eligible(&[CAT, SPELL, OFF_TYPE], None), Some(false));
}

#[test]
fn kaheera_accepts_changeling_and_printed_all_creature_types_cdas() {
    assert_eq!(
        eligible(&[CAT, CHANGELING], None),
        Some(true),
        "{CHANGELING}"
    );
    assert_eq!(
        eligible(&[CAT, SUBTYPE_CDA], None),
        Some(true),
        "{SUBTYPE_CDA}"
    );
    assert_eq!(
        eligible(&[CAT, CONDITIONAL_GRANT], None),
        Some(false),
        "{CONDITIONAL_GRANT}"
    );
}

#[test]
fn kaheera_checks_the_commander_as_part_of_the_starting_deck() {
    let main = &[CAT, SPELL];
    assert_eq!(eligible(main, Some(CAT_COMMANDER)), Some(true));
    assert_eq!(eligible(main, Some(OFF_TYPE_COMMANDER)), Some(false));
}
