//! Issue #12553: Unprinted CR 205.3 subtypes (such as `Blinkmoth`, `Llama`,
//! `Balloon` per CR 205.3m and `Blood`, `Gold` per CR 205.3g) are valid in the
//! database subtype lexicon used by `analyze_coverage` and
//! `evaluate_deck_compatibility`, while words outside the lexicon remain rejected, and
//! Blinkmoth Nexus / Inkmoth Nexus animate and pump through the production
//! activation pipeline.

use std::collections::HashSet;

use engine::database::card_db::CardDatabase;
use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
use engine::database::synthesis::build_oracle_face;
use engine::game::coverage::{analyze_coverage, card_face_coverage_with_subtypes};
use engine::game::deck_validation::{evaluate_deck_compatibility, DeckCompatibilityRequest};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{ContinuousModification, StaticDefinition};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::TargetRef;
use serde_json::{Map, Value};

use crate::support::shared_card_db;

const BLINKMOTH_NEXUS_ORACLE: &str = "\
{T}: Add {C}.
{1}: This land becomes a 1/1 Blinkmoth artifact creature with flying until end of turn. It's still a land.
{1}, {T}: Target Blinkmoth creature gets +1/+1 until end of turn.";

const INKMOTH_NEXUS_ORACLE: &str = "\
{T}: Add {C}.
{1}: This land becomes a 1/1 Phyrexian Blinkmoth artifact creature with flying and infect until end of turn. It's still a land. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";

const BLOODBILE_SWARM_ORACLE: &str = "\
Ward\u{2014}Sacrifice a Blood artifact.
Other creatures are Blood artifacts in addition to their other types and have \"{1}, {T}, Discard a card, Sacrifice this creature: Draw a card.\"
Whenever a player sacrifices a nontoken creature or discards a creature card, exile it. It perpetually gains prismatic. You may cast it until the end of your next turn.";

const KYLEM_ALL_STAR_ORACLE: &str = "\
When Kylem All-Star enters the battlefield, create a token copy of All that Glitters and attach it to this creature. (It's an aura with \"enchanted creature gets +1/+1 for each artifact and/or enchantment you control.)
Enchantments you control are Gold artifacts in addition to their other types and have \"Sacrifice this artifact: Add one mana of any color.\"";

const PIPPA_ORACLE: &str = "\
{2}{G}, {T}: Roll a six-sided die. It becomes a green Die creature token with power and toughness each equal to its result.
{2}{U}, {T}: Reroll any die. (Activate only any time it makes sense.)";

#[allow(clippy::too_many_arguments)]
fn atomic_card(
    name: &str,
    mana_cost: Option<&str>,
    mana_value: f64,
    colors: &[&str],
    color_identity: &[&str],
    type_line: &str,
    supertypes: &[&str],
    types: &[&str],
    subtypes: &[&str],
    power: Option<&str>,
    toughness: Option<&str>,
    keywords: Option<&[&str]>,
    text: &str,
) -> AtomicCard {
    AtomicCard {
        name: name.to_string(),
        mana_cost: mana_cost.map(str::to_string),
        colors: colors.iter().map(|s| (*s).to_string()).collect(),
        color_identity: color_identity.iter().map(|s| (*s).to_string()).collect(),
        power: power.map(str::to_string),
        toughness: toughness.map(str::to_string),
        loyalty: None,
        defense: None,
        text: Some(text.to_string()),
        layout: "normal".to_string(),
        type_line: Some(type_line.to_string()),
        types: types.iter().map(|s| (*s).to_string()).collect(),
        subtypes: subtypes.iter().map(|s| (*s).to_string()).collect(),
        supertypes: supertypes.iter().map(|s| (*s).to_string()).collect(),
        keywords: keywords.map(|ks| ks.iter().map(|s| (*s).to_string()).collect()),
        side: None,
        face_name: None,
        mana_value,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: None,
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    }
}

/// CR 205.3: Unprinted CR 205.3m (`Blinkmoth`, `Llama`, `Balloon`) and CR 205.3g
/// (`Blood`, `Gold`) subtypes are accepted in both `analyze_coverage` and
/// `evaluate_deck_compatibility` even when no face in the database prints them,
/// while non-CR subtypes (`Die` on Pippa, Duchess of Dice, and a synthetic
/// `"Gets"` filler) remain flagged on both paths.
///
/// Why the `"Gets"` face is synthetic: no printed card in `AtomicCards.json`
/// currently parses to `ContinuousModification::AddSubtype { subtype: "Gets" }`;
/// the nearest printed card exercising invalid-subtype rejection is
/// `Pippa, Duchess of Dice` (emitting `AddSubtype { subtype: "Die" }`), which is
/// also verified below. The synthetic `"Gets"` face guards the acceptance
/// criterion that English filler words tokenized as subtypes stay rejected.
#[test]
fn unprinted_cr_subtypes_are_supported_in_report_and_deck_verdict() {
    let fixture = shared_card_db().expect("integration fixture present");
    let fixture_face = |name: &str| -> CardFace {
        fixture
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("integration fixture must contain {name}"))
            .clone()
    };

    let blinkmoth = fixture_face("Blinkmoth Nexus");
    let prairie = fixture_face("Restless Prairie");
    let balloon_man = fixture_face("The Jolly Balloon Man");

    let inkmoth = build_oracle_face(
        &atomic_card(
            "Inkmoth Nexus",
            None,
            0.0,
            &[],
            &[],
            "Land",
            &[],
            &["Land"],
            &[],
            None,
            None,
            None,
            INKMOTH_NEXUS_ORACLE,
        ),
        None,
    );
    let bloodbile = build_oracle_face(
        &atomic_card(
            "The Bloodbile Swarm",
            Some("{3}{B}{R}"),
            5.0,
            &["B", "R"],
            &["B", "R"],
            "Legendary Creature \u{2014} Elemental Insect",
            &["Legendary"],
            &["Creature"],
            &["Elemental", "Insect"],
            Some("6"),
            Some("6"),
            Some(&["Ward"]),
            BLOODBILE_SWARM_ORACLE,
        ),
        None,
    );
    let kylem = build_oracle_face(
        &atomic_card(
            "Kylem All-Star",
            Some("{3}{W}"),
            4.0,
            &["W"],
            &["W"],
            "Creature \u{2014} Human Warrior",
            &[],
            &["Creature"],
            &["Human", "Warrior"],
            Some("2"),
            Some("2"),
            None,
            KYLEM_ALL_STAR_ORACLE,
        ),
        None,
    );
    let pippa = build_oracle_face(
        &atomic_card(
            "Pippa, Duchess of Dice",
            Some("{2}{G}"),
            3.0,
            &["G"],
            &["G", "U"],
            "Legendary Creature \u{2014} Human Noble",
            &["Legendary"],
            &["Creature"],
            &["Human", "Noble"],
            Some("2"),
            Some("2"),
            None,
            PIPPA_ORACLE,
        ),
        None,
    );
    let mut gets_filler = CardFace {
        name: "Synthetic Gets Filler".to_string(),
        ..Default::default()
    };
    gets_filler
        .static_abilities
        .push(StaticDefinition::continuous().modifications(vec![
            ContinuousModification::AddSubtype {
                subtype: "Gets".to_string(),
            },
        ]));

    // Reach guard 1: passing an empty lexicon proves through the production
    // `check_subtype_lexicon` visitor that every face actually emits its
    // expected `ContinuousModification::AddSubtype` payload(s).
    let empty = HashSet::new();
    let assert_emits_subtypes = |face: &CardFace, expected: &[&str]| {
        let gaps = card_face_coverage_with_subtypes(face, &empty).gap_handlers();
        for subtype in expected {
            let label = format!("ParserMisfire:InvalidSubtype({subtype})");
            assert!(
                gaps.contains(&label),
                "reach guard: {} must visit AddSubtype({subtype}), got gaps {gaps:?}",
                face.name
            );
        }
    };
    assert_emits_subtypes(&blinkmoth, &["Blinkmoth"]);
    assert_emits_subtypes(&inkmoth, &["Phyrexian", "Blinkmoth"]);
    assert_emits_subtypes(&prairie, &["Llama"]);
    assert_emits_subtypes(&balloon_man, &["Balloon"]);
    assert_emits_subtypes(&bloodbile, &["Blood"]);
    assert_emits_subtypes(&kylem, &["Gold"]);
    assert_emits_subtypes(&pippa, &["Die"]);
    assert_emits_subtypes(&gets_filler, &["Gets"]);

    let faces = [
        &blinkmoth,
        &inkmoth,
        &prairie,
        &balloon_man,
        &bloodbile,
        &kylem,
        &pippa,
        &gets_filler,
    ];
    let mut export = Map::new();
    for face in faces {
        export.insert(
            face.name.to_lowercase(),
            serde_json::to_value(face).expect("face serializes"),
        );
    }
    let db = CardDatabase::from_json_str(&Value::Object(export).to_string())
        .expect("database deserializes");

    // Reach guard 2: zero faces in `db` print any of the tested unprinted CR
    // subtypes on their type lines.
    for unprinted in ["Blinkmoth", "Llama", "Balloon", "Blood", "Gold"] {
        let printed_count = db
            .face_iter()
            .filter(|(_, face)| face.card_type.subtypes.iter().any(|s| s == unprinted))
            .count();
        assert_eq!(
            printed_count, 0,
            "reach guard: no face in test db should print {unprinted}"
        );
    }

    let summary = analyze_coverage(&db);
    let report_card = |name: &str| {
        summary
            .cards
            .iter()
            .find(|c| c.card_name == name)
            .unwrap_or_else(|| panic!("{name} missing from coverage report"))
    };
    let report_gap_handlers = |name: &str| -> Vec<String> {
        report_card(name)
            .gap_details
            .iter()
            .map(|g| g.handler.clone())
            .collect()
    };

    for supported_name in [
        "Blinkmoth Nexus",
        "Inkmoth Nexus",
        "Restless Prairie",
        "The Jolly Balloon Man",
    ] {
        let card = report_card(supported_name);
        assert!(
            card.supported,
            "{supported_name} should be supported in coverage report, gaps: {:?}",
            card.gap_details
        );
        assert!(card.gap_details.is_empty());
    }

    let supported_deck = DeckCompatibilityRequest {
        main_deck: vec![
            "Blinkmoth Nexus".to_string(),
            "Inkmoth Nexus".to_string(),
            "Restless Prairie".to_string(),
            "The Jolly Balloon Man".to_string(),
        ],
        ..Default::default()
    };
    let deck_cov = evaluate_deck_compatibility(&db, &supported_deck)
        .coverage
        .expect("coverage present");
    assert_eq!(deck_cov.total_unique, 4);
    assert_eq!(deck_cov.supported_unique, 4);
    assert!(
        deck_cov.unsupported_cards.is_empty(),
        "all four cards should be supported in deck verdict, got {:?}",
        deck_cov.unsupported_cards
    );

    // Blood and Gold are valid CR 205.3g artifact subtypes: neither card may
    // carry an InvalidSubtype gap for them.
    assert!(
        !report_gap_handlers("The Bloodbile Swarm")
            .iter()
            .any(|gap| gap == "ParserMisfire:InvalidSubtype(Blood)"),
        "CR 205.3g Blood must not be flagged as InvalidSubtype"
    );
    assert!(
        !report_gap_handlers("Kylem All-Star")
            .iter()
            .any(|gap| gap == "ParserMisfire:InvalidSubtype(Gold)"),
        "CR 205.3g Gold must not be flagged as InvalidSubtype"
    );

    // Non-CR subtypes ("Die" and English filler "Gets") remain rejected in both
    // the coverage report and deck compatibility verdicts.
    assert!(report_gap_handlers("Pippa, Duchess of Dice")
        .iter()
        .any(|gap| gap == "ParserMisfire:InvalidSubtype(Die)"));
    assert_eq!(
        report_gap_handlers("Synthetic Gets Filler"),
        vec!["ParserMisfire:InvalidSubtype(Gets)".to_string()]
    );

    let invalid_deck = DeckCompatibilityRequest {
        main_deck: vec![
            "Pippa, Duchess of Dice".to_string(),
            "Synthetic Gets Filler".to_string(),
        ],
        ..Default::default()
    };
    let invalid_cov = evaluate_deck_compatibility(&db, &invalid_deck)
        .coverage
        .expect("coverage present");
    assert_eq!(invalid_cov.total_unique, 2);
    assert_eq!(invalid_cov.supported_unique, 0);
    let pippa_deck = invalid_cov
        .unsupported_cards
        .iter()
        .find(|c| c.name == "Pippa, Duchess of Dice")
        .expect("Pippa in unsupported_cards");
    assert!(pippa_deck
        .gaps
        .iter()
        .any(|gap| gap == "ParserMisfire:InvalidSubtype(Die)"));
    let gets_deck = invalid_cov
        .unsupported_cards
        .iter()
        .find(|c| c.name == "Synthetic Gets Filler")
        .expect("Synthetic Gets Filler in unsupported_cards");
    assert_eq!(
        gets_deck.gaps,
        vec!["ParserMisfire:InvalidSubtype(Gets)".to_string()]
    );
}

/// Blinkmoth Nexus's {1} animation makes it a 1/1 Blinkmoth artifact creature
/// with flying while retaining Land (CR 205.3m, CR 613.1d, CR 613.1f, CR 613.4b,
/// CR 702.9a).
#[test]
fn blinkmoth_nexus_animation_grants_blinkmoth_artifact_creature_flying_and_stays_land() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blinkmoth = scenario
        .add_land_from_oracle(P0, "Blinkmoth Nexus", BLINKMOTH_NEXUS_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![])],
    );

    let mut runner = scenario.build();

    // Reach guard: before activating, Blinkmoth Nexus is an ordinary land.
    {
        let before = &runner.state().objects[&blinkmoth];
        assert!(before.card_types.core_types.contains(&CoreType::Land));
        assert!(!before.card_types.core_types.contains(&CoreType::Artifact));
        assert!(!before.card_types.core_types.contains(&CoreType::Creature));
        assert!(!before.card_types.subtypes.iter().any(|s| s == "Blinkmoth"));
        assert!(!before.keywords.contains(&Keyword::Flying));
        assert_eq!(before.power(Reader::Outside), None);
        assert_eq!(before.toughness(Reader::Outside), None);
    }

    runner.activate(blinkmoth, 1).resolve();

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let animated = &runner.state().objects[&blinkmoth];
    // CR 613.1d: Layer 4 adds Artifact, Creature, and Blinkmoth while keeping Land.
    assert!(animated.card_types.core_types.contains(&CoreType::Land));
    assert!(animated.card_types.core_types.contains(&CoreType::Artifact));
    assert!(animated.card_types.core_types.contains(&CoreType::Creature));
    // CR 205.3m: Blinkmoth is a creature subtype.
    assert!(animated
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Blinkmoth"));
    // CR 613.1f + CR 702.9a: Layer 6 grants flying.
    assert!(animated.keywords.contains(&Keyword::Flying));
    // CR 613.4b: Layer 7b sets base power/toughness to 1/1.
    assert_eq!(animated.power(Reader::Outside), Some(1));
    assert_eq!(animated.toughness(Reader::Outside), Some(1));
}

/// Inkmoth Nexus's {1} animation makes it a 1/1 Phyrexian Blinkmoth artifact
/// creature with flying and infect while retaining Land (CR 205.3m, CR 613.1d,
/// CR 613.1f, CR 613.4b, CR 702.9a, CR 702.90a).
#[test]
fn inkmoth_nexus_animation_grants_phyrexian_blinkmoth_artifact_creature_flying_infect_and_stays_land(
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let inkmoth = scenario
        .add_land_from_oracle(P0, "Inkmoth Nexus", INKMOTH_NEXUS_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, inkmoth, false, vec![])],
    );

    let mut runner = scenario.build();

    // Reach guard: before activating, Inkmoth Nexus is an ordinary land.
    {
        let before = &runner.state().objects[&inkmoth];
        assert!(before.card_types.core_types.contains(&CoreType::Land));
        assert!(!before.card_types.core_types.contains(&CoreType::Artifact));
        assert!(!before.card_types.core_types.contains(&CoreType::Creature));
        assert!(!before.card_types.subtypes.iter().any(|s| s == "Phyrexian"));
        assert!(!before.card_types.subtypes.iter().any(|s| s == "Blinkmoth"));
        assert!(!before.keywords.contains(&Keyword::Flying));
        assert!(!before.keywords.contains(&Keyword::Infect));
        assert_eq!(before.power(Reader::Outside), None);
    }

    runner.activate(inkmoth, 1).resolve();

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let animated = &runner.state().objects[&inkmoth];
    // CR 613.1d + CR 205.3m: Layer 4 adds Artifact, Creature, Phyrexian, and Blinkmoth.
    assert!(animated.card_types.core_types.contains(&CoreType::Land));
    assert!(animated.card_types.core_types.contains(&CoreType::Artifact));
    assert!(animated.card_types.core_types.contains(&CoreType::Creature));
    assert!(animated
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Phyrexian"));
    assert!(animated
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Blinkmoth"));
    // CR 613.1f + CR 702.9a + CR 702.90a: Layer 6 grants flying and infect.
    assert!(animated.keywords.contains(&Keyword::Flying));
    assert!(animated.keywords.contains(&Keyword::Infect));
    // CR 613.4b: Layer 7b sets base power/toughness to 1/1.
    assert_eq!(animated.power(Reader::Outside), Some(1));
    assert_eq!(animated.toughness(Reader::Outside), Some(1));
}

/// Blinkmoth Nexus's "{1}, {T}: Target Blinkmoth creature gets +1/+1 until end
/// of turn." cannot be activated when no Blinkmoth creature exists (CR 115.1c,
/// CR 602.2b), offers only animated Blinkmoth creatures as legal targets,
/// rejects non-Blinkmoth creatures, and pumps the chosen Blinkmoth creature by
/// +1/+1 (CR 613.4c).
#[test]
fn blinkmoth_nexus_pump_targets_animated_blinkmoth_creatures_and_rejects_non_blinkmoth() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blinkmoth = scenario
        .add_land_from_oracle(P0, "Blinkmoth Nexus", BLINKMOTH_NEXUS_ORACLE)
        .id();
    let inkmoth = scenario
        .add_land_from_oracle(P0, "Inkmoth Nexus", INKMOTH_NEXUS_ORACLE)
        .id();
    let bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    // Fund {C}{C}{C} before the pre-animation check so the pre-animation
    // activation rejection is strictly due to no legal Blinkmoth creature target.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![]),
            ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![]),
            ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![]),
        ],
    );

    let mut runner = scenario.build();

    // CR 115.1c + CR 602.2b: cannot activate pump when no legal Blinkmoth
    // creature exists on the battlefield.
    let pre_err = runner.act(GameAction::ActivateAbility {
        source_id: blinkmoth,
        ability_index: 2,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        pre_err.is_err(),
        "pump must be rejected before any Blinkmoth creature exists"
    );

    // Animate both Blinkmoth Nexus and Inkmoth Nexus.
    runner.activate(blinkmoth, 1).resolve();
    runner.activate(inkmoth, 1).resolve();

    // Activate Blinkmoth Nexus's pump ability ({1}, {T}).
    runner
        .act(GameAction::ActivateAbility {
            source_id: blinkmoth,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("pump activation should open target selection");

    // Unconditionally assert TargetSelection offers both Blinkmoth creatures
    // and excludes Grizzly Bears.
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected WaitingFor::TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[0].legal_targets;
    assert!(legal.contains(&TargetRef::Object(blinkmoth)));
    assert!(legal.contains(&TargetRef::Object(inkmoth)));
    assert!(!legal.contains(&TargetRef::Object(bear)));

    // Submitting an illegal non-Blinkmoth creature target is rejected and
    // keeps TargetSelection active.
    let illegal_res = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(bear)),
    });
    assert!(illegal_res.is_err(), "non-Blinkmoth Bear must be rejected");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // Choosing animated Inkmoth Nexus succeeds; resolving gives it +1/+1.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkmoth)),
        })
        .expect("choosing animated Inkmoth Nexus should succeed");
    runner.pass_both_players();

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 613.4c: Layer 7c +1/+1 applies on top of Layer 7b 1/1 -> 2/2.
    let pumped = &runner.state().objects[&inkmoth];
    assert_eq!(pumped.power(Reader::Outside), Some(2));
    assert_eq!(pumped.toughness(Reader::Outside), Some(2));
    let source = &runner.state().objects[&blinkmoth];
    assert!(source.tapped);
    assert_eq!(source.power(Reader::Outside), Some(1));
    assert_eq!(source.toughness(Reader::Outside), Some(1));
    let unchanged_bear = &runner.state().objects[&bear];
    assert_eq!(unchanged_bear.power(Reader::Outside), Some(2));
    assert_eq!(unchanged_bear.toughness(Reader::Outside), Some(2));
}

/// Blinkmoth Nexus can target itself with its "{1}, {T}: Target Blinkmoth
/// creature gets +1/+1 until end of turn." ability after animating (CR 613.4c).
#[test]
fn blinkmoth_nexus_can_target_itself_with_pump_after_animating() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blinkmoth = scenario
        .add_land_from_oracle(P0, "Blinkmoth Nexus", BLINKMOTH_NEXUS_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![]),
            ManaUnit::new(ManaType::Colorless, blinkmoth, false, vec![]),
        ],
    );

    let mut runner = scenario.build();

    runner.activate(blinkmoth, 1).resolve();
    runner
        .activate(blinkmoth, 2)
        .target_object(blinkmoth)
        .resolve();

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 613.4c: Blinkmoth Nexus is now tapped and 2/2.
    let self_pumped = &runner.state().objects[&blinkmoth];
    assert!(self_pumped.tapped);
    assert_eq!(self_pumped.power(Reader::Outside), Some(2));
    assert_eq!(self_pumped.toughness(Reader::Outside), Some(2));
}
