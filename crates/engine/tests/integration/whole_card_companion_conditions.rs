//! Companion conditions read the whole card a deck entry names (CR 702.139a), whichever
//! face's name the deck listed. CR 715.4: "In every zone except the stack, and while on
//! the stack not as an Adventure, an adventurer card has only its normal
//! characteristics." The entry keeps the named face as its identity; its types,
//! abilities, keywords and statics come from the recorded front face
//! (`DeckEntry::off_stack_face`).
//!
//! Oracle text from MTGJSON AtomicCards (`data/mtgjson/AtomicCards.json`), records
//! from the committed integration card fixture:
//! - Zirda, the Dawnwaker: "Companion — Each permanent card in your starting deck has
//!   an activated ability."
//! - Giant Killer ({W} Creature — Human Peasant): "{1}{W}, {T}: Tap target creature."
//!   Its Adventure, Chop Down ({2}{W} Instant — Adventure): "Destroy target creature
//!   with power 4 or greater."
//! - Bonecrusher Giant ({2}{R} Creature — Giant): "Whenever this creature becomes the
//!   target of a spell, this creature deals 2 damage to that spell's controller." — no
//!   activated ability. Its Adventure, Stomp ({1}{R} Instant — Adventure).
//! - Lovestruck Beast ({2}{G} Creature — Beast Noble). Its Adventure, Heart's Desire
//!   ({G} Sorcery — Adventure).
//! - Kaheera, the Orphanguard: "Companion — Each creature card in your starting deck
//!   is a Cat, Elemental, Nightmare, Dinosaur, or Beast card."

use engine::database::CardDatabase;
use engine::game::companion::validate_companion_condition_with_min_deck_size;
use engine::game::deck_loading::DeckEntry;
use engine::game::deck_validation::companion_eligibility_for_deck;
use engine::types::keywords::CompanionCondition;

use crate::support::shared_card_db;

const ZIRDA: &str = "Zirda, the Dawnwaker";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the integration card fixture")
}

fn with_forests(card: &str) -> Vec<String> {
    let mut deck = vec![card.to_string()];
    deck.resize(40, "Forest".to_string());
    deck
}

/// CR 702.139a + CR 715.4: Giant Killer has an activated ability whether the deck
/// names it or its Adventure, Chop Down; Bonecrusher Giant has none under either name.
/// Forest's intrinsic mana ability (CR 305.6) keeps the lands eligible.
#[test]
fn zirda_reads_an_adventurer_cards_front_face_whichever_face_the_deck_names() {
    for name in ["Giant Killer", "Chop Down"] {
        assert_eq!(
            companion_eligibility_for_deck(db(), &with_forests(name), &[], false, ZIRDA, 40),
            Some(true),
            "{name}: Giant Killer's {{1}}{{W}}, {{T}} ability is the card's"
        );
    }
    for name in ["Bonecrusher Giant", "Stomp"] {
        assert_eq!(
            companion_eligibility_for_deck(db(), &with_forests(name), &[], false, ZIRDA, 40),
            Some(false),
            "{name}: Bonecrusher Giant is a permanent card with no activated ability"
        );
    }
}

/// CR 702.139a + CR 715.4: Kaheera reads the whole card's creature types — Lovestruck
/// Beast is a Beast under either name, Bonecrusher Giant a Giant under either name.
#[test]
fn kaheera_reads_an_adventurer_cards_creature_types_whichever_face_the_deck_names() {
    let kaheera = CompanionCondition::CreatureTypeRestriction(
        ["Cat", "Elemental", "Nightmare", "Dinosaur", "Beast"]
            .map(str::to_string)
            .to_vec(),
    );
    let deck = |name: &str| {
        let face = db().get_face_by_name(name).expect("the face resolves");
        vec![DeckEntry::from_resolved_face(db(), face, 1)]
    };
    for (name, eligible) in [
        ("Lovestruck Beast", true),
        ("Heart's Desire", true),
        ("Bonecrusher Giant", false),
        ("Stomp", false),
    ] {
        assert_eq!(
            validate_companion_condition_with_min_deck_size(&kaheera, &deck(name), 40),
            eligible,
            "{name}"
        );
    }
}
