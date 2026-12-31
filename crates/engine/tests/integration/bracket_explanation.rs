//! The bracket explanation: the reasons at the estimated tier ("Why") and the
//! ladder of steps down ("Bring it down"), each reason carrying typed cuts.

use std::collections::BTreeSet;

use engine::database::{
    BracketCardClass, BracketLists, CardDatabase, ComboEntry, ComboFilterCounts, ComboOmission,
    ComboOutcome, ComboPiece, ComboPieceZone, ComboProvenance, ComboRelevance, ComboResource,
    ComboSetup, ComboTable, ComboTableDoc,
};
use engine::game::{
    estimate_bracket, Barometer, BarometerAuthority, BracketAxis, BracketCard, BracketCardRole,
    BracketCheckOutcome, BracketCut, BracketEstimate, BracketExplanation, BracketLadderStep,
    BracketReason, BracketReasonSource, ComboDeclaration, ComboFloorTrigger, ComboWindow,
    CommanderBracketTier, ExplainedCombo, PlayerDeckList,
};

fn db(game_changers: &[&str], mass_land_denial: &[&str], extra_turns: &[&str]) -> CardDatabase {
    db_with_pfm(game_changers, &[], mass_land_denial, extra_turns)
}

/// `permanent_fast_mana` is WotC's Permanent Fast Mana category of the Game Changers
/// list, so every name in it must also be in `game_changers`, as in the real data.
fn db_with_pfm(
    game_changers: &[&str],
    permanent_fast_mana: &[&str],
    mass_land_denial: &[&str],
    extra_turns: &[&str],
) -> CardDatabase {
    debug_assert!(
        permanent_fast_mana
            .iter()
            .all(|name| game_changers.contains(name)),
        "every Permanent Fast Mana card is also a Game Changer"
    );
    CardDatabase::default().with_bracket_lists(BracketLists::from_pairs(
        "explain-test",
        &[
            (BracketCardClass::GameChangers, game_changers),
            (BracketCardClass::PermanentFastMana, permanent_fast_mana),
            (BracketCardClass::MassLandSweepers, mass_land_denial),
            (BracketCardClass::ExtraTurns, extra_turns),
        ],
    ))
}

fn deck(commander: &[&str], main: &[&str]) -> PlayerDeckList {
    PlayerDeckList {
        commander: commander.iter().map(|name| (*name).to_owned()).collect(),
        main_deck: main.iter().map(|name| (*name).to_owned()).collect(),
        ..Default::default()
    }
}

fn card(name: &str) -> BracketCard {
    BracketCard {
        name: name.to_owned(),
        role: BracketCardRole::Deck,
    }
}

fn commander(name: &str) -> BracketCard {
    BracketCard {
        name: name.to_owned(),
        role: BracketCardRole::Commander,
    }
}

fn estimate(deck: &PlayerDeckList, db: &CardDatabase) -> BracketEstimate {
    estimate_with(deck, db, &ComboTable::default())
}

fn estimate_with(deck: &PlayerDeckList, db: &CardDatabase, table: &ComboTable) -> BracketEstimate {
    estimate_bracket(deck, db, table).unwrap()
}

/// A standalone, as-printed two-card combo that wins the game.
fn combo(first: &str, second: &str, assemble_cost: u16, axes: &[BracketAxis]) -> ComboEntry {
    let piece = |name: &str| ComboPiece {
        key: name.to_lowercase(),
        display: name.to_owned(),
        zone: ComboPieceZone::Anywhere,
    };
    ComboEntry {
        pieces: [piece(first), piece(second)],
        relevance: ComboRelevance::Standalone,
        setup: ComboSetup::AsPrinted,
        mana_value_needed: 0,
        assemble_cost,
        popularity: 1,
        outcomes: BTreeSet::from([ComboOutcome::Wins]),
        axes: axes.iter().copied().collect(),
    }
}

fn table(entries: Vec<ComboEntry>) -> ComboTable {
    ComboTable::from_doc(ComboTableDoc {
        provenance: ComboProvenance {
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
        },
        entries,
    })
}

fn pair(a: BracketCard, b: BracketCard, cost: u16) -> ExplainedCombo {
    ExplainedCombo {
        pieces: [a, b],
        outcomes: BTreeSet::from([ComboOutcome::Wins]),
        assemble_cost: cost,
    }
}

const STANDALONE: ComboFloorTrigger = ComboFloorTrigger::StandaloneTwoCard;

/// Brackets 1, 2 and 3 each (MTG Commander Format page, 2026-12-14).
const COMBO_LINE: &str = "No two-card combos that create a loop, lock, or win";

const TERGRID: &str = "Tergrid, God of Fright";

fn tergrid_estimate() -> BracketEstimate {
    estimate(
        &deck(&[TERGRID], &["Rhystic Study", "Cyclonic Rift"]),
        &db(&[TERGRID, "Rhystic Study", "Cyclonic Rift"], &[], &[]),
    )
}

#[test]
fn five_game_changers_step_down_two_then_all() {
    let five = ["A", "B", "C", "D", "E"];
    let estimate = estimate(&deck(&["Cmdr"], &five), &db(&five, &[], &[]));
    let e = &estimate.explanation;
    let all_five: Vec<BracketCard> = five.iter().map(|name| card(name)).collect();

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(e.why.len(), 1, "only the >= 4 rule holds the deck at B4");
    assert!(matches!(
        &e.why[0].source,
        BracketReasonSource::CardRule {
            axis: BracketAxis::GameChangers,
            threshold: 4,
            observed: 5,
            allowed_below: 3,
            tier_below: CommanderBracketTier::Upgraded,
            ..
        }
    ));
    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [CommanderBracketTier::Upgraded, CommanderBracketTier::Core]
    );
    assert_eq!(
        e.steps[0].reasons[0].cuts,
        [BracketCut::RemoveCards {
            count: 2,
            from: all_five.clone(),
        }]
    );
    assert_eq!(
        e.steps[1].reasons[0].cuts,
        [BracketCut::RemoveCards {
            count: 5,
            from: all_five,
        }]
    );
    assert_eq!(e.steps[0].reasons, e.why);
}

#[test]
fn a_clean_deck_has_no_reasons_and_no_steps() {
    let estimate = estimate(&deck(&["Cmdr"], &["Forest"]), &db(&[], &[], &[]));

    assert_eq!(estimate.tier, CommanderBracketTier::Core);
    assert_eq!(estimate.explanation, BracketExplanation::default());
}

/// Brackets 1-3 allow "0 - 1 intentional extra turns" (MTG Commander Format page,
/// 2026-12-14), so one extra-turn card fires no row.
#[test]
fn one_extra_turn_card_is_neither_a_reason_nor_a_step() {
    let estimate = estimate(
        &deck(&["Cmdr"], &["Time Warp"]),
        &db(&[], &[], &["Time Warp"]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.axes[&BracketAxis::ExtraTurns].count, 1);
    let extra_turn_check = estimate
        .checks
        .iter()
        .find(|check| check.axis == BracketAxis::ExtraTurns)
        .expect("the extra-turns row is evaluated");
    assert_eq!(extra_turn_check.threshold, 2);
    assert_eq!(
        extra_turn_check.outcome,
        BracketCheckOutcome::Clear {
            cards_until_fired: Some(1)
        }
    );
    assert_eq!(estimate.tier, CommanderBracketTier::Core);
    assert!(e.why.is_empty(), "{:?}", e.why);
    assert!(e.steps.is_empty(), "{:?}", e.steps);
}

#[test]
fn the_owners_combo_answer_is_its_own_b4_reason_whatever_its_window() {
    for window in [
        None,
        Some(ComboWindow::EarlyGame),
        Some(ComboWindow::LateGame),
    ] {
        let declaration = ComboDeclaration::Intended { window };
        let combo_deck = PlayerDeckList {
            combo_declaration: declaration,
            ..deck(&["Cmdr"], &["Forest"])
        };
        let estimate = estimate(&combo_deck, &db(&[], &[], &[]));
        let e = &estimate.explanation;

        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Optimized,
            "window {window:?}"
        );
        assert_eq!(e.why.len(), 1);
        assert_eq!(e.why[0].floor, CommanderBracketTier::Optimized);
        assert_eq!(
            e.why[0].source,
            BracketReasonSource::OwnerComboAnswer { declaration }
        );
        assert_eq!(e.why[0].cuts, [BracketCut::ChangeComboAnswer]);
        assert_eq!(e.why[0].official_line, COMBO_LINE);
        assert_eq!(e.why[0].source_published, "2026-12-14");
        assert_eq!(
            e.steps,
            [BracketLadderStep {
                lands_on: CommanderBracketTier::Core,
                reasons: e.why.clone(),
            }]
        );
    }
}

#[test]
fn a_game_changer_commander_is_tagged_and_never_cut() {
    let estimate = tergrid_estimate();
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Upgraded);
    let BracketReasonSource::CardRule { cards, .. } = &e.why[0].source else {
        panic!("expected a card rule, got {:?}", e.why[0].source);
    };
    assert_eq!(
        *cards,
        [
            commander(TERGRID),
            card("Rhystic Study"),
            card("Cyclonic Rift"),
        ]
    );
    assert_eq!(
        e.why[0].cuts,
        [
            BracketCut::RemoveCards {
                count: 2,
                from: vec![card("Rhystic Study"), card("Cyclonic Rift")],
            },
            BracketCut::ReplaceCommander {
                count: 1,
                of: vec![commander(TERGRID)],
            },
        ]
    );
    // The spec's case is about the step to B2: it carries this same reason, so its cuts
    // also leave Tergrid out of the removals and ask for a different commander.
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: e.why.clone(),
        }]
    );
}

#[test]
fn under_the_four_rule_a_commander_game_changer_is_left_out_of_the_cut() {
    let four = ["A", "B", "C", "D"];
    let estimate = estimate(
        &deck(&[TERGRID], &four),
        &db(&[TERGRID, "A", "B", "C", "D"], &[], &[]),
    );
    let e = &estimate.explanation;
    let all_four: Vec<BracketCard> = four.iter().map(|name| card(name)).collect();

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(
        e.steps[0].reasons[0].cuts,
        [BracketCut::RemoveCards {
            count: 2,
            from: all_four.clone(),
        }]
    );
    assert_eq!(
        e.steps[1].reasons[0].cuts,
        [
            BracketCut::RemoveCards {
                count: 4,
                from: all_four,
            },
            BracketCut::ReplaceCommander {
                count: 1,
                of: vec![commander(TERGRID)],
            },
        ]
    );
}

#[test]
fn partner_game_changer_commanders_need_both_replaced_under_the_one_rule() {
    let estimate = estimate(&deck(&["P1", "P2"], &[]), &db(&["P1", "P2"], &[], &[]));
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Upgraded);
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::ReplaceCommander {
            count: 2,
            of: vec![commander("P1"), commander("P2")],
        }]
    );
}

#[test]
fn explanation_wire_shape_is_snake_case_and_kind_tagged() {
    let value = serde_json::to_value(tergrid_estimate()).unwrap();
    let why = &value["explanation"]["why"][0];

    assert_eq!(why["source"]["kind"], "card_rule");
    assert_eq!(why["source"]["tier_below"], "core");
    assert_eq!(
        why["cuts"][0],
        serde_json::json!({
            "kind": "remove_cards",
            "count": 2,
            "from": [
                { "name": "Rhystic Study", "role": "deck" },
                { "name": "Cyclonic Rift", "role": "deck" },
            ],
        })
    );
    assert_eq!(why["cuts"][1]["kind"], "replace_commander");
    assert_eq!(why["cuts"][1]["of"][0]["role"], "commander");
}

#[test]
fn an_estimate_without_an_explanation_still_deserializes() {
    let estimate = tergrid_estimate();
    let mut value = serde_json::to_value(&estimate).unwrap();

    assert_eq!(
        serde_json::from_value::<BracketEstimate>(value.clone()).unwrap(),
        estimate,
        "the explanation round-trips"
    );
    value.as_object_mut().unwrap().remove("explanation");
    assert_eq!(
        serde_json::from_value::<BracketEstimate>(value)
            .unwrap()
            .explanation,
        BracketExplanation::default()
    );
}

const ORACLE: &str = "Thassa's Oracle";
const CONSULTATION: &str = "Demonic Consultation";
const KIKI: &str = "Kiki-Jiki, Mirror Breaker";
const CONSCRIPTS: &str = "Zealous Conscripts";
const EATER: &str = "Land Eater";
const FEEDER: &str = "Land Feeder";

#[test]
fn yuriko_breaks_the_combo_then_drops_the_game_changers() {
    let game_changers = [ORACLE, "Rhystic Study", "Cyclonic Rift"];
    let estimate = estimate_with(
        &deck(
            &["Yuriko, the Tiger's Shadow"],
            &[
                ORACLE,
                CONSULTATION,
                "Rhystic Study",
                "Cyclonic Rift",
                "Time Warp",
                "Sol Ring",
            ],
        ),
        &db(&game_changers, &[], &["Time Warp"]),
        &table(vec![combo(ORACLE, CONSULTATION, 3, &[])]),
    );
    let e = &estimate.explanation;
    let oracle_combo = pair(card(ORACLE), card(CONSULTATION), 3);

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(e.why.len(), 1);
    assert_eq!(e.why[0].floor, CommanderBracketTier::Optimized);
    assert_eq!(
        e.why[0].source,
        BracketReasonSource::ComboFloor {
            trigger: STANDALONE,
            combos: vec![oracle_combo.clone()],
        }
    );
    assert_eq!(e.why[0].official_line, COMBO_LINE);
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::BreakCombo {
            combo: oracle_combo,
            remove_one_of: vec![card(ORACLE), card(CONSULTATION)],
        }]
    );

    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [CommanderBracketTier::Upgraded, CommanderBracketTier::Core]
    );
    assert_eq!(e.steps[0].reasons, e.why);
    // The combo is shown once, at B4; B3 holds only the Game Changers. Thassa's
    // Oracle is in both cuts on purpose:
    // steps describe the deck as it is and do not simulate the cuts above them.
    assert_eq!(e.steps[1].reasons.len(), 1);
    let BracketReasonSource::CardRule { axis, combos, .. } = &e.steps[1].reasons[0].source else {
        panic!(
            "expected a card rule, got {:?}",
            e.steps[1].reasons[0].source
        );
    };
    assert_eq!(*axis, BracketAxis::GameChangers);
    assert!(combos.is_empty());
    assert_eq!(
        e.steps[1].reasons[0].cuts,
        [BracketCut::RemoveCards {
            count: 3,
            from: game_changers.iter().map(|name| card(name)).collect(),
        }]
    );
}

#[test]
fn a_standalone_combo_is_one_step_to_the_base() {
    let estimate = estimate_with(
        &deck(&["Cmdr"], &["A", "B"]),
        &db(&[], &[], &[]),
        &table(vec![combo("A", "B", 2, &[])]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(e.why.len(), 1);
    assert_eq!(
        e.why[0].source,
        BracketReasonSource::ComboFloor {
            trigger: STANDALONE,
            combos: vec![pair(card("A"), card("B"), 2)],
        }
    );
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: e.why.clone(),
        }]
    );
}

/// Thassa's Oracle + Demonic Consultation (a win, 3 mana) sat inside the retired
/// early-game window; Kiki-Jiki, Mirror Breaker + Zealous Conscripts (unbounded hasty
/// tokens, 10 mana) sat outside it. B1–B3 now bar both, so one B4 reason holds both.
#[test]
fn an_old_early_and_an_old_late_combo_share_one_b4_step() {
    let tokens = BTreeSet::from([ComboOutcome::Unbounded(ComboResource::Tokens)]);
    let estimate = estimate_with(
        &deck(&["Cmdr"], &[ORACLE, CONSULTATION, KIKI, CONSCRIPTS]),
        &db(&[], &[], &[]),
        &table(vec![
            combo(ORACLE, CONSULTATION, 3, &[]),
            ComboEntry {
                outcomes: tokens.clone(),
                ..combo(KIKI, CONSCRIPTS, 10, &[])
            },
        ]),
    );
    let e = &estimate.explanation;
    let early = pair(card(ORACLE), card(CONSULTATION), 3);
    let late = ExplainedCombo {
        outcomes: tokens,
        ..pair(card(KIKI), card(CONSCRIPTS), 10)
    };

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(e.why.len(), 1);
    assert_eq!(
        e.why[0].source,
        BracketReasonSource::ComboFloor {
            trigger: STANDALONE,
            combos: vec![early.clone(), late.clone()],
        }
    );
    assert_eq!(
        e.why[0].cuts,
        [
            BracketCut::BreakCombo {
                combo: early,
                remove_one_of: vec![card(ORACLE), card(CONSULTATION)],
            },
            BracketCut::BreakCombo {
                combo: late,
                remove_one_of: vec![card(KIKI), card(CONSCRIPTS)],
            },
        ]
    );
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: e.why.clone(),
        }]
    );
}

#[test]
fn mass_land_denial_from_a_pair_is_cleared_by_breaking_the_pair() {
    let estimate = estimate_with(
        &deck(&["Cmdr"], &[EATER, FEEDER]),
        &db(&[], &[], &[]),
        &table(vec![combo(
            EATER,
            FEEDER,
            10,
            &[BracketAxis::MassLandDenial],
        )]),
    );
    let e = &estimate.explanation;
    let land_combo = pair(card(EATER), card(FEEDER), 10);

    // Reach guard: the standalone combo floor fired on the same pair, at B4.
    assert_eq!(estimate.combo_checks.len(), 1);
    assert_eq!(estimate.combo_checks[0].outcome, BracketCheckOutcome::Fired);
    assert_eq!(
        estimate.combo_checks[0].floor,
        CommanderBracketTier::Optimized
    );
    assert_eq!(estimate.combo_checks[0].evidence.len(), 1);
    assert_eq!(
        estimate.combo_checks[0].evidence[0].pieces[0].display,
        EATER
    );
    assert_eq!(
        estimate.combo_checks[0].evidence[0].pieces[1].display,
        FEEDER
    );

    assert_eq!(
        estimate.tier,
        CommanderBracketTier::Cedh,
        "mass land denial floors to B5, above the B4 combo floor"
    );
    assert_eq!(
        e.why.len(),
        1,
        "only the B5 card rule is a why: {:?}",
        e.why
    );
    let BracketReasonSource::CardRule {
        axis,
        observed,
        cards,
        combos,
        ..
    } = &e.why[0].source
    else {
        panic!("expected a card rule, got {:?}", e.why[0].source);
    };
    assert_eq!(*axis, BracketAxis::MassLandDenial);
    assert_eq!(*observed, 1);
    assert!(cards.is_empty());
    assert_eq!(*combos, std::slice::from_ref(&land_combo));
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::BreakCombo {
            combo: land_combo,
            remove_one_of: vec![card(EATER), card(FEEDER)],
        }]
    );
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: vec![e.why[0].clone()],
        }],
        "breaking the pair clears the card rule and the combo floor together"
    );
}

#[test]
fn a_combo_floor_below_a_card_rule_lists_only_the_pairs_that_rule_does_not_show() {
    let tokens = BTreeSet::from([ComboOutcome::Unbounded(ComboResource::Tokens)]);
    let estimate = estimate_with(
        &deck(&["Cmdr"], &[EATER, FEEDER, KIKI, CONSCRIPTS]),
        &db(&[], &[], &[]),
        &table(vec![
            combo(EATER, FEEDER, 2, &[BracketAxis::MassLandDenial]),
            ComboEntry {
                outcomes: tokens.clone(),
                ..combo(KIKI, CONSCRIPTS, 10, &[])
            },
        ]),
    );
    let e = &estimate.explanation;
    let land_combo = pair(card(EATER), card(FEEDER), 2);
    let kiki_combo = ExplainedCombo {
        outcomes: tokens,
        ..pair(card(KIKI), card(CONSCRIPTS), 10)
    };

    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(e.why.len(), 1, "{:?}", e.why);
    let BracketReasonSource::CardRule { axis, combos, .. } = &e.why[0].source else {
        panic!("expected a card rule, got {:?}", e.why[0].source);
    };
    assert_eq!(*axis, BracketAxis::MassLandDenial);
    assert_eq!(*combos, std::slice::from_ref(&land_combo));

    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [CommanderBracketTier::Optimized, CommanderBracketTier::Core]
    );
    assert_eq!(e.steps[0].reasons, e.why);
    assert_eq!(e.steps[1].reasons.len(), 1);
    assert_eq!(
        e.steps[1].reasons[0].source,
        BracketReasonSource::ComboFloor {
            trigger: STANDALONE,
            combos: vec![kiki_combo],
        },
        "the land-denial pair is shown at B5 and not repeated under the combo floor"
    );
}

#[test]
fn a_card_and_a_pair_on_mass_land_denial_both_appear_in_the_cut() {
    let estimate = estimate_with(
        &deck(&["Cmdr"], &["Armageddon", EATER, FEEDER]),
        &db(&[], &["Armageddon"], &[]),
        &table(vec![combo(
            EATER,
            FEEDER,
            10,
            &[BracketAxis::MassLandDenial],
        )]),
    );
    let e = &estimate.explanation;

    let BracketReasonSource::CardRule {
        observed, cards, ..
    } = &e.why[0].source
    else {
        panic!("expected a card rule, got {:?}", e.why[0].source);
    };
    assert_eq!(*observed, 2);
    assert_eq!(*cards, [card("Armageddon")]);
    assert_eq!(
        e.why[0].cuts,
        [
            BracketCut::RemoveCards {
                count: 1,
                from: vec![card("Armageddon")],
            },
            BracketCut::BreakCombo {
                combo: pair(card(EATER), card(FEEDER), 10),
                remove_one_of: vec![card(EATER), card(FEEDER)],
            },
        ]
    );
}

#[test]
fn a_combo_with_the_commander_cuts_only_the_other_piece() {
    let estimate = estimate_with(
        &deck(&[EATER], &[FEEDER]),
        &db(&[], &[], &[]),
        &table(vec![combo(
            EATER,
            FEEDER,
            10,
            &[BracketAxis::MassLandDenial],
        )]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::BreakCombo {
            combo: pair(commander(EATER), card(FEEDER), 10),
            remove_one_of: vec![card(FEEDER)],
        }]
    );
}

#[test]
fn a_combo_between_partner_commanders_needs_a_different_commander() {
    let estimate = estimate_with(
        &deck(&["Partner A", "Partner B"], &[]),
        &db(&[], &[], &[]),
        &table(vec![combo("Partner A", "Partner B", 2, &[])]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::ReplaceCommander {
            count: 1,
            of: vec![commander("Partner A"), commander("Partner B")],
        }]
    );
}

#[test]
fn unmeasured_combos_give_no_combo_reasons_and_an_unanswered_barometer() {
    let estimate = estimate(
        &deck(&["Cmdr"], &[ORACLE, CONSULTATION]),
        &db(&[ORACLE], &[], &[]),
    );
    let e = &estimate.explanation;
    let reasons: Vec<_> = e
        .why
        .iter()
        .chain(e.steps.iter().flat_map(|step| &step.reasons))
        .collect();

    assert_eq!(
        estimate.combo_barometer.declaration,
        ComboDeclaration::Undeclared
    );
    assert_eq!(
        estimate.barometers[&Barometer::TwoCardCombos],
        BarometerAuthority::Unanswered
    );
    assert_eq!(estimate.tier, CommanderBracketTier::Upgraded);
    assert!(!reasons.is_empty(), "the Game Changer still holds the deck");
    for reason in reasons {
        match &reason.source {
            BracketReasonSource::CardRule { combos, .. } => assert!(combos.is_empty()),
            BracketReasonSource::ComboFloor { .. } => {
                panic!("an unmeasured table fired a combo floor: {reason:?}")
            }
            BracketReasonSource::OwnerComboAnswer { .. } => {
                panic!("an undeclared deck has no combo answer: {reason:?}")
            }
        }
    }
}

#[test]
fn a_combo_floor_with_two_combos_breaks_each_pair() {
    let estimate = estimate_with(
        &deck(&["Cmdr"], &["A", "B", "C", "D"]),
        &db(&[], &[], &[]),
        &table(vec![combo("A", "B", 3, &[]), combo("C", "D", 4, &[])]),
    );
    let e = &estimate.explanation;
    let first = pair(card("A"), card("B"), 3);
    let second = pair(card("C"), card("D"), 4);

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(e.why.len(), 1);
    assert_eq!(
        e.why[0].source,
        BracketReasonSource::ComboFloor {
            trigger: STANDALONE,
            combos: vec![first.clone(), second.clone()],
        }
    );
    assert_eq!(
        e.why[0].cuts,
        [
            BracketCut::BreakCombo {
                combo: first,
                remove_one_of: vec![card("A"), card("B")],
            },
            BracketCut::BreakCombo {
                combo: second,
                remove_one_of: vec![card("C"), card("D")],
            },
        ]
    );
}

#[test]
fn a_land_denial_pair_of_partner_commanders_needs_a_different_commander() {
    let estimate = estimate_with(
        &deck(&["Partner A", "Partner B"], &[]),
        &db(&[], &[], &[]),
        &table(vec![combo(
            "Partner A",
            "Partner B",
            10,
            &[BracketAxis::MassLandDenial],
        )]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(
        e.why.len(),
        1,
        "the B5 card rule alone holds the deck: {:?}",
        e.why
    );
    let BracketReasonSource::CardRule {
        axis,
        cards,
        combos,
        ..
    } = &e.why[0].source
    else {
        panic!("expected a card rule, got {:?}", e.why[0].source);
    };
    assert_eq!(*axis, BracketAxis::MassLandDenial);
    assert!(cards.is_empty());
    assert_eq!(
        *combos,
        [pair(commander("Partner A"), commander("Partner B"), 10)]
    );
    assert_eq!(
        e.why[0].cuts,
        [BracketCut::ReplaceCommander {
            count: 1,
            of: vec![commander("Partner A"), commander("Partner B")],
        }]
    );
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: vec![e.why[0].clone()],
        }]
    );
}

// --- 2026-12-14 floors: Permanent Fast Mana, B5, and two extra-turn cards -------------

/// Mox Diamond, Chrome Mox, Mana Vault and Ancient Tomb: Game Changers in the Permanent
/// Fast Mana category (2026-12-14).
const PFM: [&str; 4] = ["Mox Diamond", "Chrome Mox", "Mana Vault", "Ancient Tomb"];
/// Game Changers outside the Permanent Fast Mana category (2026-12-14).
const RHYSTIC: &str = "Rhystic Study";
const RIFT: &str = "Cyclonic Rift";
const TITHE: &str = "Smothering Tithe";
const NECROPOTENCE: &str = "Necropotence";

/// A card rule's `(axis, threshold, observed, allowed_below, tier_below)`.
fn card_rule(reason: &BracketReason) -> (BracketAxis, u8, u8, u8, CommanderBracketTier) {
    let BracketReasonSource::CardRule {
        axis,
        threshold,
        observed,
        allowed_below,
        tier_below,
        ..
    } = &reason.source
    else {
        panic!("expected a card rule, got {:?}", reason.source);
    };
    (*axis, *threshold, *observed, *allowed_below, *tier_below)
}

fn remove(count: u8, names: &[&str]) -> Vec<BracketCut> {
    vec![BracketCut::RemoveCards {
        count,
        from: names.iter().map(|name| card(name)).collect(),
    }]
}

#[test]
fn four_permanent_fast_mana_and_three_more_game_changers_reach_b5() {
    use BracketAxis::{GameChangers as Gc, PermanentFastMana as Pfm};
    use CommanderBracketTier::{Core, Optimized, Upgraded};

    let others = [RHYSTIC, RIFT, TITHE];
    let all_seven: Vec<&str> = PFM.iter().chain(others.iter()).copied().collect();
    let estimate = estimate(
        &deck(&["Cmdr"], &all_seven),
        &db_with_pfm(&all_seven, &PFM, &[], &[]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.axes[&Gc].count, 7);
    assert_eq!(estimate.axes[&Pfm].count, 4);
    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(
        e.why.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 7, 7, 6, Optimized), (Pfm, 4, 4, 3, Optimized)]
    );
    assert_eq!(e.why[0].cuts, remove(1, &all_seven));
    assert_eq!(
        e.why[1].cuts,
        remove(1, &PFM),
        "a Permanent Fast Mana card is cut under both rules, not deduplicated"
    );

    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [Optimized, Upgraded, Core]
    );
    assert_eq!(e.steps[0].reasons, e.why);
    assert_eq!(
        e.steps[1].reasons.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 4, 7, 3, Upgraded), (Pfm, 1, 4, 0, Upgraded)]
    );
    assert_eq!(e.steps[1].reasons[0].cuts, remove(4, &all_seven));
    assert_eq!(e.steps[1].reasons[1].cuts, remove(4, &PFM));
    assert_eq!(
        e.steps[2].reasons.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 1, 7, 0, Core)]
    );
    assert_eq!(e.steps[2].reasons[0].cuts, remove(7, &all_seven));
}

#[test]
fn one_permanent_fast_mana_with_three_game_changers_is_b4_on_two_rules() {
    use BracketAxis::{GameChangers as Gc, PermanentFastMana as Pfm};
    use CommanderBracketTier::{Core, Upgraded};

    let all_four = ["Mana Vault", RHYSTIC, RIFT, TITHE];
    let estimate = estimate(
        &deck(&["Cmdr"], &all_four),
        &db_with_pfm(&all_four, &["Mana Vault"], &[], &[]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(
        e.why.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 4, 4, 3, Upgraded), (Pfm, 1, 1, 0, Upgraded)]
    );
    assert_eq!(e.why[0].cuts, remove(1, &all_four));
    assert_eq!(e.why[1].cuts, remove(1, &["Mana Vault"]));
    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [Upgraded, Core]
    );
    assert_eq!(e.steps[0].reasons, e.why);
    assert_eq!(
        e.steps[1].reasons.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 1, 4, 0, Core)]
    );
    assert_eq!(e.steps[1].reasons[0].cuts, remove(4, &all_four));
}

#[test]
fn a_single_permanent_fast_mana_card_is_b4_and_sol_ring_is_not() {
    use BracketAxis::{GameChangers as Gc, PermanentFastMana as Pfm};
    use CommanderBracketTier::{Core, Upgraded};

    // "Sol Ring is not a Game Changer and is not counted as Permanent Fast Mana."
    // (MTG Commander Format page, 2026-12-14).
    let estimate = estimate(
        &deck(&["Cmdr"], &["Mox Diamond", "Sol Ring"]),
        &db_with_pfm(&["Mox Diamond"], &["Mox Diamond"], &[], &[]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(
        e.why.iter().map(card_rule).collect::<Vec<_>>(),
        [(Pfm, 1, 1, 0, Upgraded)],
        "the Game Changer rule's floor (B3) is below the tier, so it is not a why"
    );
    assert_eq!(e.why[0].cuts, remove(1, &["Mox Diamond"]));
    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [Upgraded, Core]
    );
    assert_eq!(e.steps[0].reasons, e.why);
    assert_eq!(
        e.steps[1].reasons.iter().map(card_rule).collect::<Vec<_>>(),
        [(Gc, 1, 1, 0, Core)]
    );
    assert_eq!(e.steps[1].reasons[0].cuts, remove(1, &["Mox Diamond"]));
    let sol_ring = card("Sol Ring");
    for reason in e
        .why
        .iter()
        .chain(e.steps.iter().flat_map(|step| &step.reasons))
    {
        for cut in &reason.cuts {
            let BracketCut::RemoveCards { from, .. } = cut else {
                panic!("expected only card removals, got {cut:?}");
            };
            assert!(!from.contains(&sol_ring), "Sol Ring is never cut: {cut:?}");
        }
    }
}

#[test]
fn two_extra_turn_cards_are_b4_and_one_cut_clears_them() {
    let both = ["Time Warp", "Temporal Manipulation"];
    let estimate = estimate(&deck(&["Cmdr"], &both), &db(&[], &[], &both));
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
    assert_eq!(
        e.why.iter().map(card_rule).collect::<Vec<_>>(),
        [(
            BracketAxis::ExtraTurns,
            2,
            2,
            1,
            CommanderBracketTier::Upgraded
        )]
    );
    assert_eq!(e.why[0].cuts, remove(1, &both));
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: e.why.clone(),
        }]
    );
}

#[test]
fn mass_land_denial_alone_is_b5() {
    let estimate = estimate(
        &deck(&["Cmdr"], &["Armageddon"]),
        &db(&[], &["Armageddon"], &[]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(
        e.why.iter().map(card_rule).collect::<Vec<_>>(),
        [(
            BracketAxis::MassLandDenial,
            1,
            1,
            0,
            CommanderBracketTier::Optimized
        )]
    );
    assert_eq!(
        e.steps,
        [BracketLadderStep {
            lands_on: CommanderBracketTier::Core,
            reasons: e.why.clone(),
        }]
    );
}

#[test]
fn mass_land_denial_over_four_game_changers_descends_three_steps() {
    use BracketAxis::{GameChangers as Gc, MassLandDenial as Mld};
    use CommanderBracketTier::{Core, Optimized, Upgraded};

    let game_changers = [RHYSTIC, RIFT, TITHE, NECROPOTENCE];
    let main: Vec<&str> = std::iter::once("Armageddon")
        .chain(game_changers.iter().copied())
        .collect();
    let estimate = estimate(
        &deck(&["Cmdr"], &main),
        &db(&game_changers, &["Armageddon"], &[]),
    );
    let e = &estimate.explanation;

    assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    assert_eq!(
        e.steps.iter().map(|step| step.lands_on).collect::<Vec<_>>(),
        [Optimized, Upgraded, Core]
    );
    let step_rules: Vec<Vec<_>> = e
        .steps
        .iter()
        .map(|step| step.reasons.iter().map(card_rule).collect())
        .collect();
    assert_eq!(
        step_rules,
        [
            vec![(Mld, 1, 1, 0, Optimized)],
            vec![(Gc, 4, 4, 3, Upgraded)],
            vec![(Gc, 1, 4, 0, Core)],
        ]
    );
    assert_eq!(e.steps[0].reasons, e.why);
}
