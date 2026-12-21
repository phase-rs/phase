//! Integration coverage for the table-backed Commander combo floor.

use std::collections::BTreeSet;

use engine::database::{
    BracketCardClass, BracketLists, CardDatabase, ComboCardinality, ComboCoverage, ComboEntry,
    ComboFilterCounts, ComboOmission, ComboOutcome, ComboPiece, ComboPieceZone, ComboProvenance,
    ComboRelevance, ComboResource, ComboSetup, ComboTable, ComboTableDoc, EarlyComboReading,
};
use engine::game::bracket_estimate::reconcile;
use engine::game::{
    estimate_bracket, Barometer, BarometerAuthority, BracketAxis, BracketCheckOutcome,
    BracketEstimate, ComboDeclaration, ComboFloorTrigger, CommanderBracketTier, DeclarationVerdict,
    PlayerDeckList,
};

const DRUID: &str = "Devoted Druid";
const VIZIER: &str = "Vizier of Remedies";
const KIKI: &str = "Kiki-Jiki, Mirror Breaker";
const CONSCRIPTS: &str = "Zealous Conscripts";
const SCEPTER: &str = "Isochron Scepter";
const REVERSAL: &str = "Dramatic Reversal";
const CONSULTATION: &str = "Demonic Consultation";

fn db() -> CardDatabase {
    CardDatabase::default().with_bracket_lists(BracketLists::from_pairs("combo-floor-test", &[]))
}

fn db_with_game_changers(names: &[&str]) -> CardDatabase {
    CardDatabase::default().with_bracket_lists(BracketLists::from_pairs(
        "combo-floor-test",
        &[(BracketCardClass::GameChangers, names)],
    ))
}

fn provenance() -> ComboProvenance {
    ComboProvenance {
        snapshot_date: "2026-09-27".to_owned(),
        table_version: "test-v1".to_owned(),
        attribution: "Commander Spellbook test fixture".to_owned(),
        card_pool_version: "test-pool".to_owned(),
        filtered: ComboFilterCounts::default(),
        omitted: vec![
            ComboOmission::PrerequisiteText,
            ComboOmission::ResultText,
            ComboOmission::UnmodeledResultClasses,
        ],
    }
}

fn piece(name: &str) -> ComboPiece {
    ComboPiece {
        key: name.to_lowercase(),
        display: name.to_owned(),
        zone: ComboPieceZone::Anywhere,
    }
}

fn pair_entry(
    first: &str,
    second: &str,
    relevance: ComboRelevance,
    setup: ComboSetup,
    assemble_cost: u16,
    outcome: ComboOutcome,
    axes: &[BracketAxis],
) -> ComboEntry {
    ComboEntry {
        pieces: [piece(first), piece(second)],
        relevance,
        setup,
        mana_value_needed: 0,
        assemble_cost,
        popularity: 1,
        outcomes: BTreeSet::from([outcome]),
        axes: axes.iter().copied().collect(),
    }
}

/// Devoted Druid + Vizier of Remedies: unbounded mana.
fn entry(
    relevance: ComboRelevance,
    setup: ComboSetup,
    assemble_cost: u16,
    axes: &[BracketAxis],
) -> ComboEntry {
    pair_entry(
        DRUID,
        VIZIER,
        relevance,
        setup,
        assemble_cost,
        ComboOutcome::Unbounded(ComboResource::Mana),
        axes,
    )
}

fn table_with(entry: ComboEntry) -> ComboTable {
    table_with_entries(vec![entry])
}

fn table_with_entries(entries: Vec<ComboEntry>) -> ComboTable {
    ComboTable::from_doc(ComboTableDoc {
        provenance: provenance(),
        entries,
    })
}

fn deck_with(main_deck: &[&str]) -> PlayerDeckList {
    deck_with_declaration(main_deck, ComboDeclaration::Undeclared)
}

fn deck_with_declaration(
    main_deck: &[&str],
    combo_declaration: ComboDeclaration,
) -> PlayerDeckList {
    PlayerDeckList {
        commander: vec!["Test Commander".to_owned()],
        main_deck: main_deck.iter().map(|name| (*name).to_owned()).collect(),
        combo_declaration,
        ..Default::default()
    }
}

fn combo_check(
    estimate: &BracketEstimate,
    trigger: ComboFloorTrigger,
) -> &engine::game::ComboCheck {
    estimate
        .combo_checks
        .iter()
        .find(|check| check.trigger == trigger)
        .expect("combo floor row should be present")
}

#[test]
fn standalone_two_card_line_floors_to_optimized() {
    // Devoted Druid + Vizier of Remedies (unbounded mana) is a two-card loop:
    // B1–B3 bar it.
    let table = table_with(entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        7,
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &table).unwrap();

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(estimate.combos.len(), 1);
    assert_eq!(
        combo_check(&estimate, ComboFloorTrigger::StandaloneTwoCard).outcome,
        BracketCheckOutcome::Fired
    );
}

#[test]
fn no_combo_table_changes_nothing() {
    let estimate =
        estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &ComboTable::default()).unwrap();

    assert_eq!(estimate.tier, CommanderBracketTier::Core);
    assert!(estimate.axes.values().all(|reading| reading.count == 0));
    assert_eq!(estimate.checks.len(), 7);
    assert_eq!(estimate.coverage.counted, 3);
    assert_eq!(estimate.combo_coverage, ComboCoverage::Unmeasured);
    assert!(estimate.combos.is_empty());
    assert!(estimate.combo_checks.is_empty());
    assert_eq!(estimate.combo_provenance, None);
}

#[test]
fn helper_only_match_floors_nothing() {
    let table = table_with(entry(ComboRelevance::Helper, ComboSetup::AsPrinted, 1, &[]));
    let estimate = estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &table).unwrap();

    assert_eq!(estimate.tier, CommanderBracketTier::Core);
    assert_eq!(estimate.combos.len(), 1);
    assert!(estimate
        .combo_checks
        .iter()
        .all(|check| check.outcome != BracketCheckOutcome::Fired));
}

#[test]
fn contextual_match_floors_nothing() {
    let table = table_with(entry(
        ComboRelevance::Contextual,
        ComboSetup::AsPrinted,
        1,
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &table).unwrap();

    assert_eq!(estimate.tier, CommanderBracketTier::Core);
    assert_eq!(estimate.combos.len(), 1);
    assert!(estimate
        .combo_checks
        .iter()
        .all(|check| check.outcome != BracketCheckOutcome::Fired));
}

#[test]
fn every_standalone_two_card_line_floors_to_optimized_whatever_it_costs() {
    // The 2026-12-14 update removed Bracket 3's early-game window: B1–B3 bar
    // every two-card combo, so assembly cost no longer splits the floor.
    for cost in [2, 6, 7, 12] {
        let table = table_with(entry(
            ComboRelevance::Standalone,
            ComboSetup::AsPrinted,
            cost,
            &[],
        ));
        let estimate = estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &table).unwrap();

        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Optimized,
            "assembly cost {cost}"
        );
        assert_eq!(estimate.combo_checks.len(), 1, "assembly cost {cost}");
        assert_eq!(
            estimate.combo_checks[0].trigger,
            ComboFloorTrigger::StandaloneTwoCard
        );
        assert_eq!(
            estimate.combo_checks[0].outcome,
            BracketCheckOutcome::Fired,
            "assembly cost {cost}"
        );
    }
}

/// Kiki-Jiki, Mirror Breaker {2}{R}{R}{R}: "Haste / {T}: Create a token that's a
/// copy of target nonlegendary creature you control, except it has haste.
/// Sacrifice it at the beginning of the next end step."
///
/// Zealous Conscripts {4}{R}: "Haste / When this creature enters, gain control
/// of target permanent until end of turn. Untap that permanent. It gains haste
/// until end of turn."
///
/// Together they make unbounded hasty tokens, assembled for 10 mana: a pair the
/// retired early-game window left at B3.
#[test]
fn kiki_jiki_and_zealous_conscripts_floor_to_optimized() {
    let table = table_with(pair_entry(
        KIKI,
        CONSCRIPTS,
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        10,
        ComboOutcome::Unbounded(ComboResource::Tokens),
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[KIKI, CONSCRIPTS]), &db(), &table).unwrap();

    assert_eq!(estimate.combos.len(), 1);
    assert_eq!(
        combo_check(&estimate, ComboFloorTrigger::StandaloneTwoCard).outcome,
        BracketCheckOutcome::Fired
    );
    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
}

/// A measured Kiki-Jiki + Zealous Conscripts pair with no stated intent: the
/// December 14 line bars *intentional* two-card combos, so the pair is evidence
/// but not a violation — a Bracket 3 declaration stands. The same pair floors
/// to B4 when intended, and violates a B3 declaration when the owner never
/// answered, since nobody ruled it out.
#[test]
fn ruled_out_pair_is_evidence_not_a_violation() {
    let table = table_with(pair_entry(
        KIKI,
        CONSCRIPTS,
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        10,
        ComboOutcome::Unbounded(ComboResource::Tokens),
        &[],
    ));
    for declaration in [
        ComboDeclaration::NoneIntended,
        ComboDeclaration::Intended { window: None },
        ComboDeclaration::Undeclared,
    ] {
        let deck = deck_with_declaration(&[KIKI, CONSCRIPTS], declaration);
        let estimate = estimate_bracket(&deck, &db(), &table).unwrap();

        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Optimized,
            "{declaration:?}"
        );
        assert_eq!(estimate.combos.len(), 1, "{declaration:?}");
        assert_eq!(
            combo_check(&estimate, ComboFloorTrigger::StandaloneTwoCard).outcome,
            BracketCheckOutcome::Fired,
            "{declaration:?}"
        );
        let verdict = reconcile(CommanderBracketTier::Upgraded, &estimate);
        match declaration {
            ComboDeclaration::NoneIntended => assert_eq!(
                verdict,
                DeclarationVerdict::AtOrAboveFloor,
                "a ruled-out pair is evidence without a violation"
            ),
            _ => assert!(
                matches!(verdict, DeclarationVerdict::BelowFloor { .. }),
                "an unruly pair violates a B3 declaration: {declaration:?}"
            ),
        }
    }
}

/// A ruled-out pair must not hide a lower card floor: Kiki-Jiki plus Zealous
/// Conscripts (a measured B4 pair) with Demonic Consultation (a Game Changer
/// on its own, B3) and a `NoneIntended` answer still violates a B2
/// declaration at the B3 card floor, accepts B3, and floors to B4 when the
/// pair is intended instead.
#[test]
fn ruled_out_pair_yields_to_a_lower_card_floor() {
    let table = table_with(pair_entry(
        KIKI,
        CONSCRIPTS,
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        10,
        ComboOutcome::Unbounded(ComboResource::Tokens),
        &[],
    ));
    let db = db_with_game_changers(&[CONSULTATION]);
    let deck = deck_with_declaration(
        &[KIKI, CONSCRIPTS, CONSULTATION],
        ComboDeclaration::NoneIntended,
    );
    let estimate = estimate_bracket(&deck, &db, &table).unwrap();
    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);

    assert_eq!(
        reconcile(CommanderBracketTier::Core, &estimate),
        DeclarationVerdict::BelowFloor {
            floor: CommanderBracketTier::Upgraded,
            raised_by: vec![BracketAxis::GameChangers],
            raised_by_combo_floor: None,
        },
        "the B3 card floor still binds under a ruled-out pair"
    );
    assert_eq!(
        reconcile(CommanderBracketTier::Upgraded, &estimate),
        DeclarationVerdict::AtOrAboveFloor,
        "B3 is accepted once the pair is set aside"
    );

    let intended = deck_with_declaration(
        &[KIKI, CONSCRIPTS, CONSULTATION],
        ComboDeclaration::Intended { window: None },
    );
    let intended_estimate = estimate_bracket(&intended, &db, &table).unwrap();
    assert_eq!(
        reconcile(CommanderBracketTier::Upgraded, &intended_estimate),
        DeclarationVerdict::BelowFloor {
            floor: CommanderBracketTier::Optimized,
            raised_by: vec![],
            raised_by_combo_floor: Some(ComboFloorTrigger::StandaloneTwoCard),
        },
        "the same deck with the pair intended still reports B4"
    );
}

/// Isochron Scepter + Dramatic Reversal loops only with nonland mana sources
/// making 3 or more mana, a notable prerequisite, so the per-deck reading is
/// arguably two cards. The standalone row still counts it.
#[test]
fn an_arguably_two_card_line_fires_the_standalone_floor() {
    let table = table_with(pair_entry(
        SCEPTER,
        REVERSAL,
        ComboRelevance::Standalone,
        ComboSetup::NotablePrerequisites,
        4,
        ComboOutcome::Unbounded(ComboResource::Mana),
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[SCEPTER, REVERSAL]), &db(), &table).unwrap();

    assert_eq!(
        estimate.combos[0].cardinality,
        ComboCardinality::ArguablyTwoCard
    );
    assert_eq!(
        combo_check(&estimate, ComboFloorTrigger::StandaloneTwoCard).outcome,
        BracketCheckOutcome::Fired
    );
    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
}

#[test]
fn only_standalone_combo_sourced_mass_land_denial_contributes() {
    for relevance in [ComboRelevance::Helper, ComboRelevance::Contextual] {
        let table = table_with(entry(
            relevance,
            ComboSetup::AsPrinted,
            12,
            &[BracketAxis::MassLandDenial],
        ));
        let estimate = estimate_bracket(&deck_with(&[VIZIER, DRUID]), &db(), &table).unwrap();
        let reading = &estimate.axes[&BracketAxis::MassLandDenial];

        assert_eq!(reading.count, 0);
        assert!(reading.contributing.is_empty());
        assert!(reading.combo_pairs.is_empty());
        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Core,
            "a {relevance:?} land-denial pair raises no floor"
        );
    }

    let table = table_with(entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        12,
        &[BracketAxis::MassLandDenial],
    ));
    let estimate = estimate_bracket(&deck_with(&[VIZIER, DRUID]), &db(), &table).unwrap();
    let reading = &estimate.axes[&BracketAxis::MassLandDenial];

    assert_eq!(reading.count, 1);
    assert_eq!(reading.contributing, [DRUID, VIZIER]);
    assert_eq!(reading.combo_pairs, [[DRUID.to_owned(), VIZIER.to_owned()]]);
    assert!(estimate.checks.iter().any(|check| {
        check.axis == BracketAxis::MassLandDenial && check.outcome == BracketCheckOutcome::Fired
    }));
    assert_eq!(
        estimate.tier,
        CommanderBracketTier::Cedh,
        "a standalone land-denial pair is mass land denial, which no bracket below B5 allows"
    );
}

#[test]
fn combo_sourced_mass_land_denial_deduplicates_shared_piece_names() {
    let first = entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        12,
        &[BracketAxis::MassLandDenial],
    );
    let mut second = first.clone();
    second.pieces[1] = piece("Third Piece");
    let table = table_with_entries(vec![first, second]);
    let estimate =
        estimate_bracket(&deck_with(&[DRUID, VIZIER, "Third Piece"]), &db(), &table).unwrap();
    let reading = &estimate.axes[&BracketAxis::MassLandDenial];

    assert_eq!(reading.count, 2);
    assert_eq!(reading.contributing, [DRUID, VIZIER, "Third Piece"]);
    assert_eq!(
        reading
            .contributing
            .iter()
            .filter(|name| name.eq_ignore_ascii_case(DRUID))
            .count(),
        1
    );
}

#[test]
fn cards_until_fired_reads_one_when_one_piece_is_present_and_two_when_none() {
    let table = table_with(entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        7,
        &[],
    ));
    let one = estimate_bracket(&deck_with(&[DRUID]), &db(), &table).unwrap();
    let none = estimate_bracket(&deck_with(&[]), &db(), &table).unwrap();

    assert_eq!(
        combo_check(&one, ComboFloorTrigger::StandaloneTwoCard).outcome,
        BracketCheckOutcome::Clear {
            cards_until_fired: Some(1)
        }
    );
    assert_eq!(
        combo_check(&none, ComboFloorTrigger::StandaloneTwoCard).outcome,
        BracketCheckOutcome::Clear {
            cards_until_fired: Some(2)
        }
    );
}

#[test]
fn measured_table_makes_the_combo_barometer_engine_authority() {
    let table = table_with(entry(
        ComboRelevance::Helper,
        ComboSetup::AsPrinted,
        12,
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[]), &db(), &table).unwrap();

    assert_eq!(
        estimate.barometers[&Barometer::TwoCardCombos],
        BarometerAuthority::Engine
    );
}

#[test]
fn below_floor_names_the_combo_row_that_raised_it() {
    let table = table_with(entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        7,
        &[],
    ));
    let estimate = estimate_bracket(&deck_with(&[DRUID, VIZIER]), &db(), &table).unwrap();

    assert_eq!(
        reconcile(CommanderBracketTier::Core, &estimate),
        DeclarationVerdict::BelowFloor {
            floor: CommanderBracketTier::Optimized,
            raised_by: vec![],
            raised_by_combo_floor: Some(ComboFloorTrigger::StandaloneTwoCard),
        }
    );
    assert_eq!(
        reconcile(CommanderBracketTier::Optimized, &estimate),
        DeclarationVerdict::AtOrAboveFloor
    );
}

#[test]
fn estimate_is_pure_and_deterministic() {
    let table = table_with(entry(
        ComboRelevance::Standalone,
        ComboSetup::AsPrinted,
        7,
        &[],
    ));
    let deck = deck_with(&[DRUID, VIZIER]);

    assert_eq!(
        estimate_bracket(&deck, &db(), &table),
        estimate_bracket(&deck, &db(), &table)
    );
}

#[test]
fn pre_p7_estimate_json_still_deserializes() {
    let json = r#"{
        "tier":"core",
        "axes":{
            "game_changers":{"count":0,"contributing":[]},
            "mass_land_denial":{"count":0,"contributing":[]},
            "extra_turns":{"count":0,"contributing":[]},
            "efficient_tutors":{"count":0,"contributing":[]}
        },
        "checks":[],
        "coverage":{"counted":1,"resolved":0,"unresolved":["Test Commander"],"confidence":"partial"},
        "data_version":"pre-p7"
    }"#;
    let estimate: BracketEstimate = serde_json::from_str(json).unwrap();

    assert_eq!(estimate.combo_coverage, ComboCoverage::Unmeasured);
    assert!(estimate.combos.is_empty());
    assert!(estimate.combo_checks.is_empty());
    assert_eq!(estimate.combo_provenance, None);
    assert!(estimate
        .axes
        .values()
        .all(|reading| reading.combo_pairs.is_empty()));
}

/// The 2026-12-14 update retired the early-game row, but estimates persisted
/// before it carry `early_two_card` in their combo rows and verdicts. They must
/// still decode.
#[test]
fn pre_dec_2026_early_combo_payloads_still_deserialize() {
    let legacy_trigger = ComboFloorTrigger::EarlyTwoCard {
        reading: EarlyComboReading::IncludingArguable,
        assemble_ceiling: 6,
    };
    assert_eq!(
        serde_json::from_str::<ComboFloorTrigger>(
            r#"{"kind":"early_two_card","reading":"including_arguable","assemble_ceiling":6}"#
        )
        .unwrap(),
        legacy_trigger
    );

    let json = r#"{
        "tier":"optimized",
        "axes":{
            "game_changers":{"count":0,"contributing":[]},
            "mass_land_denial":{"count":0,"contributing":[]},
            "extra_turns":{"count":0,"contributing":[]},
            "efficient_tutors":{"count":0,"contributing":[]}
        },
        "checks":[],
        "coverage":{"counted":1,"resolved":0,"unresolved":["Test Commander"],"confidence":"partial"},
        "data_version":"pre-dec-2026",
        "combo_coverage":"measured",
        "combo_checks":[{
            "trigger":{"kind":"early_two_card","reading":"including_arguable","assemble_ceiling":6},
            "floor":"optimized",
            "outcome":{"kind":"fired"},
            "official_line":"No intentional early-game two-card infinite combos.",
            "source_document":"Introducing Commander Brackets Beta",
            "source_published":"2025-02-11",
            "source_url":"https://magic.wizards.com/en/news/announcements/introducing-commander-brackets-beta",
            "evidence":[]
        }],
        "declaration":{
            "kind":"below_floor",
            "floor":"optimized",
            "raised_by":[],
            "raised_by_combo_floor":{"kind":"early_two_card","reading":"including_arguable","assemble_ceiling":6}
        }
    }"#;
    let estimate: BracketEstimate = serde_json::from_str(json).unwrap();

    assert_eq!(estimate.combo_coverage, ComboCoverage::Measured);
    assert_eq!(estimate.combo_checks.len(), 1);
    assert_eq!(estimate.combo_checks[0].trigger, legacy_trigger);
    assert_eq!(
        estimate.declaration,
        Some(DeclarationVerdict::BelowFloor {
            floor: CommanderBracketTier::Optimized,
            raised_by: vec![],
            raised_by_combo_floor: Some(legacy_trigger),
        })
    );
}
