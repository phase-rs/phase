//! Circle of Protection / Rune of Protection cycles — "a <color/type> source of
//! your choice ... prevent that damage" must parse into a `PreventDamage` effect
//! whose `damage_source_filter` is a QUALIFIED `ChosenDamageSource` (retaining
//! the color/type qualifier), not a bare/unconstrained shield. Verifies the real
//! production parser path against verbatim Scryfall Oracle text.

use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    extract_target_filter_from_effect, AbilityKind, Effect, FilterProp, TargetFilter, TypeFilter,
    TypedFilter,
};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;

// Verbatim Scryfall Oracle text (fetched 2026-07).
const COP_RED: &str =
    "{1}: The next time a red source of your choice would deal damage to you this turn, prevent that damage.";
const RUNE_LANDS: &str = "{W}: The next time a land source of your choice would deal damage to you this turn, prevent that damage.\nCycling {2} ({2}, Discard this card: Draw a card.)";
const GREATER_REALM: &str = "{1}{W}: The next time a black or red source of your choice would deal damage to you this turn, prevent that damage.";
const PENANCE: &str = "Put a card from your hand on top of your library: The next time a black or red source of your choice would deal damage this turn, prevent that damage.";
const STORY_CIRCLE: &str = "As this enchantment enters, choose a color.\n{W}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";
const PRISMATIC_CIRCLE: &str = "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nAs this enchantment enters, choose a color.\n{1}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";

/// Extract the single `PreventDamage` effect from a parsed card.
fn prevent_damage_source_filter(parsed: &engine::parser::oracle::ParsedAbilities) -> TargetFilter {
    parsed
        .abilities
        .iter()
        .find_map(|a| match a.effect.as_ref() {
            Effect::PreventDamage {
                damage_source_filter: Some(f),
                ..
            } => Some(f.clone()),
            _ => None,
        })
        .expect("card must have a PreventDamage ability with a source filter")
}

#[test]
fn circle_of_protection_red_parses_qualified_chosen_source() {
    let parsed = parse_oracle_text(
        COP_RED,
        "Circle of Protection: Red",
        &[],
        &["Enchantment".to_string()],
        &[],
    );

    // The prevention lives on an activated ability.
    assert!(
        parsed
            .abilities
            .iter()
            .any(|a| matches!(a.kind, AbilityKind::Activated)),
        "Circle of Protection: Red's prevention must be an activated ability"
    );

    match prevent_damage_source_filter(&parsed) {
        TargetFilter::ChosenDamageSource {
            filter: Some(inner),
        } => match *inner {
            TargetFilter::Typed(tf) => assert!(
                tf.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::HasColor {
                        color: ManaColor::Red
                    }
                )),
                "qualifier must constrain to red sources, got {tf:?}"
            ),
            other => panic!("expected Typed red qualifier, got {other:?}"),
        },
        other => panic!("expected qualified ChosenDamageSource, got {other:?}"),
    }
}

#[test]
fn rune_of_protection_lands_parses_type_qualifier_and_keeps_cycling_separate() {
    let parsed = parse_oracle_text(
        RUNE_LANDS,
        "Rune of Protection: Lands",
        &["Cycling".to_string()],
        &["Enchantment".to_string()],
        &[],
    );

    match prevent_damage_source_filter(&parsed) {
        TargetFilter::ChosenDamageSource {
            filter: Some(inner),
        } => match *inner {
            TargetFilter::Typed(tf) => assert!(
                tf.type_filters.contains(&TypeFilter::Land),
                "qualifier must constrain to Land sources, got {tf:?}"
            ),
            other => panic!("expected Typed Land qualifier, got {other:?}"),
        },
        other => panic!("expected qualified ChosenDamageSource, got {other:?}"),
    }

    // Cycling is a keyword-only line: the parser decomposes it into
    // `extracted_keywords` (as `Keyword::Cycling`), NOT a second entry in
    // `abilities`. Assert it is present there, independent of the prevention
    // clause — the prevention line is not swallowed and Cycling is not lost.
    assert!(
        parsed
            .extracted_keywords
            .iter()
            .any(|kw| matches!(kw, Keyword::Cycling(_))),
        "Rune of Protection: Lands must extract Cycling as a keyword alongside its prevention ability, got keywords: {:?}",
        parsed.extracted_keywords,
    );
}

/// Every `PreventDamage` effect anywhere in `value`, a granted ability's included.
fn prevention_effects(value: &serde_json::Value, found: &mut Vec<serde_json::Value>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("type").is_some_and(|tag| tag == "PreventDamage") {
                found.push(value.clone());
            }
            map.values()
                .for_each(|child| prevention_effects(child, found));
        }
        serde_json::Value::Array(items) => items
            .iter()
            .for_each(|child| prevention_effects(child, found)),
        _ => {}
    }
}

/// The card's one prevention effect, as written to card data.
fn only_prevention(name: &str, card_type: &str, text: &str) -> serde_json::Value {
    let parsed = parse_oracle_text(text, name, &[], &[card_type.to_string()], &[]);
    let mut found = Vec::new();
    prevention_effects(
        &serde_json::to_value(&parsed).expect("write the parsed card"),
        &mut found,
    );
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    found.remove(0)
}

/// CR 115.1c: whether the written effect asks for a target when it is announced.
fn announces_a_target(effect: &serde_json::Value) -> bool {
    let effect: Effect = serde_json::from_value(effect.clone()).expect("read the effect");
    extract_target_filter_from_effect(&effect).is_some()
}

/// CR 615.8: "the next time" with a source and a recipient that are both read is used up by one
/// damage event. The recipient is the printed one, or everything when none is printed.
#[test]
fn next_time_preventions_are_used_up_once() {
    const TO_YOU: &str = "The next time a source of your choice would deal damage to you this turn, prevent that damage.";
    const ANY_TARGET: &str = "The next time a source of your choice would deal damage to any target this turn, prevent that damage.";
    let circle = |quality: &str| {
        format!("{{1}}: The next time {quality} source of your choice would deal damage to you this turn, prevent that damage.")
    };
    let rune = |quality: &str| {
        format!("{{W}}: The next time {quality} source of your choice would deal damage to you this turn, prevent that damage.\nCycling {{2}} ({{2}}, Discard this card: Draw a card.)")
    };
    let mut cards: Vec<(String, &str, String, &str, &str)> = Vec::new();
    for (name, quality) in [
        ("White", "a white"),
        ("Blue", "a blue"),
        ("Black", "a black"),
        ("Red", "a red"),
        ("Green", "a green"),
    ] {
        cards.push((
            format!("Circle of Protection: {name}"),
            "Enchantment",
            circle(quality),
            "Controller",
            "Single",
        ));
        cards.push((
            format!("Rune of Protection: {name}"),
            "Enchantment",
            rune(quality),
            "Controller",
            "Single",
        ));
    }
    for (name, quality) in [("Artifacts", "an artifact"), ("Lands", "a land")] {
        cards.push((
            format!("Rune of Protection: {name}"),
            "Enchantment",
            rune(quality),
            "Controller",
            "Single",
        ));
    }
    for (name, card_type, text, target, scope) in [
        (
            "Circle of Protection: Artifacts",
            "Enchantment",
            "{2}: The next time an artifact source of your choice would deal damage to you this turn, prevent that damage.".to_string(),
            "Controller",
            "Single",
        ),
        (
            "Rhystic Circle",
            "Enchantment",
            "{1}: Any player may pay {1}. If no one does, the next time a source of your choice would deal damage to you this turn, prevent that damage.".to_string(),
            "Controller",
            "Single",
        ),
        (
            "Circle of Solace",
            "Enchantment",
            "As this enchantment enters, choose a creature type.\n{1}{W}: The next time a creature of the chosen type would deal damage to you this turn, prevent that damage.".to_string(),
            "Controller",
            "Single",
        ),
        (
            "Haazda Shield Mate",
            "Creature",
            format!("At the beginning of your upkeep, sacrifice this creature unless you pay {{W}}{{W}}.\n{{W}}: {TO_YOU}"),
            "Controller",
            "Single",
        ),
        (
            "Pentagram of the Ages",
            "Artifact",
            format!("{{4}}, {{T}}: {TO_YOU}"),
            "Controller",
            "Single",
        ),
        (
            "Righteous Aura",
            "Enchantment",
            format!("{{W}}, Pay 2 life: {TO_YOU}"),
            "Controller",
            "Single",
        ),
        (
            "Seasoned Tactician",
            "Creature",
            format!("{{3}}, Exile the top four cards of your library: {TO_YOU}"),
            "Controller",
            "Single",
        ),
        (
            "Cho-Arrim Alchemist",
            "Creature",
            format!("{{1}}{{W}}{{W}}, {{T}}, Discard a card: {TO_YOU} You gain life equal to the damage prevented this way."),
            "Controller",
            "Single",
        ),
        (
            "Bone Mask",
            "Artifact",
            format!("{{2}}, {{T}}: {TO_YOU} Exile cards from the top of your library equal to the damage prevented this way."),
            "Controller",
            "Single",
        ),
        (
            "Reverse Damage",
            "Instant",
            format!("{TO_YOU} You gain life equal to the damage prevented this way."),
            "Controller",
            "Single",
        ),
        (
            "Intervention Pact",
            "Instant",
            format!("{TO_YOU} You gain life equal to the damage prevented this way.\nAt the beginning of your next upkeep, pay {{1}}{{W}}{{W}}. If you don't, you lose the game."),
            "Controller",
            "Single",
        ),
        (
            "Deflecting Palm",
            "Instant",
            format!("{TO_YOU} If damage is prevented this way, Deflecting Palm deals that much damage to that source's controller."),
            "Controller",
            "Single",
        ),
        (
            "New Way Forward",
            "Instant",
            format!("{TO_YOU} When damage is prevented this way, New Way Forward deals that much damage to that source's controller and you draw that many cards."),
            "Controller",
            "Single",
        ),
        (
            "Mercenaries",
            "Creature",
            "{3}: The next time this creature would deal damage to you this turn, prevent that damage. Any player may activate this ability.".to_string(),
            "Controller",
            "Single",
        ),
        (
            "Charm Peddler",
            "Creature",
            "{W}, {T}, Discard a card: The next time a source of your choice would deal damage to target creature this turn, prevent that damage.".to_string(),
            "Typed",
            "Single",
        ),
        (
            "Samite Blessing",
            "Enchantment",
            "Enchant creature\nEnchanted creature has \"{T}: The next time a source of your choice would deal damage to target creature this turn, prevent that damage.\"".to_string(),
            "Typed",
            "Single",
        ),
        (
            "Pilgrim of Justice",
            "Creature",
            "Protection from red\n{W}, Sacrifice this creature: The next time a red source of your choice would deal damage this turn, prevent that damage.".to_string(),
            "Any",
            "All",
        ),
        (
            "Pilgrim of Virtue",
            "Creature",
            "Protection from black\n{W}, Sacrifice this creature: The next time a black source of your choice would deal damage this turn, prevent that damage.".to_string(),
            "Any",
            "All",
        ),
        (
            "Desperate Gambit",
            "Instant",
            "Choose a source you control and flip a coin. If you win the flip, the next time that source would deal damage this turn, it deals double that damage instead. If you lose the flip, the next time it would deal damage this turn, prevent that damage.".to_string(),
            "Any",
            "All",
        ),
        (
            "Greater Realm of Preservation",
            "Enchantment",
            GREATER_REALM.to_string(),
            "Controller",
            "Single",
        ),
        (
            "Story Circle",
            "Enchantment",
            STORY_CIRCLE.to_string(),
            "Controller",
            "Single",
        ),
        (
            "Prismatic Circle",
            "Enchantment",
            PRISMATIC_CIRCLE.to_string(),
            "Controller",
            "Single",
        ),
        (
            "Penance",
            "Enchantment",
            PENANCE.to_string(),
            "Any",
            "All",
        ),
        (
            "Martyr's Cause",
            "Enchantment",
            format!("Sacrifice a creature: {ANY_TARGET}"),
            "Any",
            "Single",
        ),
        (
            "Sanctum Guardian",
            "Creature",
            format!("Sacrifice this creature: {ANY_TARGET}"),
            "Any",
            "Single",
        ),
        (
            "Circle of Despair",
            "Enchantment",
            format!("{{1}}, Sacrifice a creature: {ANY_TARGET}"),
            "Any",
            "Single",
        ),
        (
            "Honorable Passage",
            "Instant",
            format!("{ANY_TARGET} If damage from a red source is prevented this way, Honorable Passage deals that much damage to the source's controller."),
            "Any",
            "Single",
        ),
    ] {
        cards.push((name.to_string(), card_type, text, target, scope));
    }

    for (name, card_type, text, target, scope) in &cards {
        let effect = only_prevention(name, card_type, text);
        assert_eq!(
            effect["lifetime"]["type"], "OneOpportunity",
            "{name}: {effect}"
        );
        assert_eq!(effect["target"]["type"], *target, "{name}: {effect}");
        assert_eq!(
            effect["recipient_scope"]["type"], *scope,
            "{name}: {effect}"
        );
        assert!(
            effect.get("damage_source_filter").is_some(),
            "{name}: {effect}"
        );
        // CR 115.10a: "to you", or no printed recipient, is not a target.
        assert_eq!(
            announces_a_target(&effect),
            *scope == "Single" && *target != "Controller",
            "{name}: {effect}"
        );
    }

    // CR 115.10a: "to you and/or creatures you control" names no target either.
    let effect = only_prevention(
        "Shadowbane",
        "Instant",
        "The next time a source of your choice would deal damage to you and/or creatures you control this turn, prevent that damage. If damage from a black source is prevented this way, you gain that much life.",
    );
    assert_eq!(effect["lifetime"]["type"], "OneOpportunity", "{effect}");
    assert_eq!(
        effect["target"],
        serde_json::json!({
            "type": "ControllerAndControlledPermanents",
            "permanent_type": "Creature",
        }),
        "{effect}"
    );
    assert_eq!(effect["recipient_scope"]["type"], "Single", "{effect}");
    assert_eq!(effect["scope"], "AllDamage", "{effect}");
    assert!(effect.get("damage_source_filter").is_some(), "{effect}");
    assert!(!announces_a_target(&effect), "{effect}");
}

/// CR 609.7b: "black or red" is either color, and "of the chosen color" is the color chosen for
/// the enchantment.
#[test]
fn chosen_source_colors_are_kept() {
    let has = |color| FilterProp::HasColor { color };
    for (name, text, color) in [
        ("Circle of Protection: Red", COP_RED, has(ManaColor::Red)),
        (
            "Greater Realm of Preservation",
            GREATER_REALM,
            FilterProp::AnyOf {
                props: vec![has(ManaColor::Black), has(ManaColor::Red)],
            },
        ),
        (
            "Penance",
            PENANCE,
            FilterProp::AnyOf {
                props: vec![has(ManaColor::Black), has(ManaColor::Red)],
            },
        ),
        ("Story Circle", STORY_CIRCLE, FilterProp::CHOSEN_COLOR),
        (
            "Prismatic Circle",
            PRISMATIC_CIRCLE,
            FilterProp::CHOSEN_COLOR,
        ),
    ] {
        let expected = TargetFilter::ChosenDamageSource {
            filter: Some(Box::new(TargetFilter::Typed(
                TypedFilter::default().properties(vec![color]),
            ))),
        };
        assert_eq!(
            only_prevention(name, "Enchantment", text)["damage_source_filter"],
            serde_json::to_value(&expected).expect("write the filter"),
            "{name}"
        );
    }
}

/// A prevention that is not "the next time", or whose source or recipient is not fully read,
/// is not used up by one event (CR 611.2a), and card data does not mention a lifetime. A chosen
/// source is still its only source (CR 609.7a), and only "any target" is announced (CR 115.10a).
#[test]
fn other_preventions_keep_their_turn_long_reading() {
    for (name, card_type, text, recipient, targets, reads_source) in [
        (
            "Pay No Heed",
            "Instant",
            "Prevent all damage a source of your choice would deal this turn.",
            "All",
            false,
            true,
        ),
        (
            "Prahv, Spires of Order",
            "Land",
            "{T}: Add {C}.\n{4}{W}{U}, {T}: Prevent all damage a source of your choice would deal this turn.",
            "All",
            false,
            true,
        ),
        (
            "Healing Grace",
            "Instant",
            "Prevent the next 3 damage that would be dealt to any target this turn by a source of your choice. You gain 3 life.",
            "Single",
            true,
            true,
        ),
        (
            "Consulate Surveillance",
            "Enchantment",
            "When this enchantment enters, you get {E}{E}{E}{E} (four energy counters).\nPay {E}{E}: Prevent all damage that would be dealt to you this turn by a source of your choice.",
            "Single",
            false,
            true,
        ),
        (
            "Kithkin Armor",
            "Enchantment",
            "Enchant creature\nEnchanted creature can't be blocked by creatures with power 3 or greater.\nSacrifice this Aura: The next time a source of your choice would deal damage to enchanted creature this turn, prevent that damage.",
            "All",
            false,
            true,
        ),
        (
            "Circle of Protection: Art",
            "Enchantment",
            "As this enchantment enters, choose an artist.\n{1}{W}: The next time a source of your choice with art by the chosen artist would deal damage to you this turn, prevent that damage.\n{1}{W}: Return this enchantment to its owner's hand.",
            "Single",
            false,
            false,
        ),
        (
            "Circle of Protection: Shadow",
            "Enchantment",
            "{1}: The next time a creature of your choice with shadow would deal damage to you this turn, prevent that damage.",
            "Single",
            false,
            false,
        ),
    ] {
        let effect = only_prevention(name, card_type, text);
        assert!(effect.get("lifetime").is_none(), "{name}: {effect}");
        assert_eq!(
            effect["recipient_scope"]["type"], recipient,
            "{name}: {effect}"
        );
        let source = reads_source.then(|| {
            serde_json::to_value(TargetFilter::ChosenDamageSource { filter: None })
                .expect("write the filter")
        });
        assert_eq!(
            effect.get("damage_source_filter"),
            source.as_ref(),
            "{name}: {effect}"
        );
        assert_eq!(announces_a_target(&effect), targets, "{name}: {effect}");
    }
}
