//! Corpus harness for the infinite-combo detector (Engine A).
//!
//! This is the acceptance suite described in `.planning/combo-detection/`
//! `IMPLEMENTATION.md` §8: one data row per combo, plus a soundness set. The corpus
//! table and the bespoke driver toolkit live in the shared [`crate::analysis::corpus`]
//! module (parameterized on `&CardDatabase`) so the `combo-verify` CLI and these
//! tests drive ONE implementation; this module holds the `#[cfg(test)]` assertions
//! and the test-only synthetic-loop helpers.
//!
//! Three layers, by what each asserts.
//!
//! Every corpus row (`drive_rows`): its driver
//! plays the row's cards through `apply()` and [`corpus::drive_row`] judges the
//! reading against the row's declaration. The offline `drive_*` / `drive_combo_*`
//! tests confirm [`detect_loop`] certificates on the same cards; two synthetic loops
//! (`drive_damage_loop_certificate` plus the negatives) exercise that pipeline
//! without the export.
//!
//! Corpus card-availability over every corpus row
//! (`corpus_cards_present_and_implementation_status_matches_gating`): every card
//! present, every driven combo fully modeled (no top-level `Unimplemented`), and
//! every gate card still unmodeled.
//!
//! The judgement itself: `judge_compares_reading_against_expectation` and the
//! `classify_status` revert-probe.

use crate::analysis::corpus;
use crate::analysis::resource::{
    CounterClass, ObjectClass, PeriodSignature, PeriodicDelta, ResourceAxis, ResourceVector,
    SignatureScope,
};
use crate::analysis::{detect_loop, BoardDelta, LoopCertificate, LoopProbe, WinKind};
use crate::database::CardDatabase;
use crate::game::derived_views::derive_views;
use crate::game::object_reads::Reader;
use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, Effect, QuantityExpr, TargetFilter, TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::game_state::{
    CastPaymentMode, GameEndCause, GameState, LoopDetectionMode, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaType;
use crate::types::match_config::MatchConfig;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;

/// The shared card database, loaded from the committed integration fixture
/// (or the full export via `FORGE_TEST_FULL_DB=1`).
fn card_db() -> &'static CardDatabase {
    crate::test_support::shared_card_db()
}

const SANGUINE_EXQUISITE: &str = "Sanguine Bond + Exquisite Blood";
const BLIGHT_PRIEST_CONQUEROR: &str = "Marauding Blight-Priest + Bloodthirsty Conqueror";
const WORLDGORGER_MANDATORY: &str = "Worldgorger Dragon + Animate Dead, no mana taken";
const RESERVOIR_CITADEL: &str = "Aetherflux Reservoir + Bolas's Citadel + Sensei's Divining Top";
const DRAKE_CHULANE: &str = "Shrieking Drake + Earthcraft + Chulane, Teller of Tales";

fn row_idx(name: &str) -> usize {
    (0..corpus::corpus_len())
        .find(|&idx| corpus::row(idx).name == name)
        .unwrap_or_else(|| panic!("no corpus row named {name}"))
}

fn named(name: &str) -> &'static corpus::ComboRow {
    corpus::row(row_idx(name))
}

fn row_cards(name: &str) -> &'static [&'static str] {
    named(name).cards
}

/// The row named `name` and the reading its driver must produce.
fn declared(name: &str) -> (&'static corpus::ComboRow, &'static corpus::Expect) {
    let row = named(name);
    match &row.spec {
        corpus::RowSpec::Driven { expect, .. } => (row, expect),
        corpus::RowSpec::Gated(card) => panic!("{name} is gated on {card}"),
    }
}

fn certificate(win_kind: Option<WinKind>, unbounded: Vec<ResourceAxis>) -> LoopCertificate {
    LoopCertificate {
        rising: unbounded.clone(),
        unbounded,
        win_kind,
        win_kind_at: None,
        mandatory: false,
        residual_board_delta: BoardDelta::default(),
        per_cycle: None,
        period_objects: Default::default(),
    }
}

// ===========================================================================
// Meta-tests over the shared corpus table.
// ===========================================================================

/// True if any top-level ability/trigger/static/replacement of `face` parsed to
/// `Effect::Unimplemented` — i.e. the card is not yet fully modeled.
fn face_has_unimplemented(face: &crate::types::card::CardFace) -> bool {
    let ability_unimpl = |def: &AbilityDefinition| {
        let mut stack = vec![&*def.effect];
        while let Some(e) = stack.pop() {
            if matches!(e, Effect::Unimplemented { .. }) {
                return true;
            }
        }
        false
    };
    face.abilities.iter().any(ability_unimpl)
        || face
            .triggers
            .iter()
            .any(|t| t.execute.as_deref().is_some_and(ability_unimpl))
}

/// Every card of every row is present; a driven row's cards are modeled, and a gated row's
/// gate card is still unmodeled.
#[test]
fn corpus_cards_present_and_implementation_status_matches_gating() {
    let db = card_db();
    let mut missing: Vec<String> = Vec::new();
    let mut driven_unmodeled: Vec<String> = Vec::new();
    let mut gate_modeled: Vec<String> = Vec::new();
    let mut gates = 0;
    for i in 0..corpus::corpus_len() {
        let row = corpus::row(i);
        for &card in row.cards {
            match db.get_face_by_name(card) {
                None => missing.push(format!("{} (in {})", card, row.name)),
                Some(face) => match row.spec {
                    corpus::RowSpec::Driven { .. } if face_has_unimplemented(face) => {
                        driven_unmodeled.push(format!("{} (in {})", card, row.name))
                    }
                    corpus::RowSpec::Gated(gate) if gate == card => {
                        gates += 1;
                        if !face_has_unimplemented(face) {
                            gate_modeled.push(format!("{} (in {})", card, row.name));
                        }
                    }
                    corpus::RowSpec::Driven { .. } | corpus::RowSpec::Gated(_) => {}
                },
            }
        }
    }
    assert!(missing.is_empty(), "missing corpus cards: {missing:?}");
    assert!(
        driven_unmodeled.is_empty(),
        "driven rows with an Unimplemented card: {driven_unmodeled:?}"
    );
    assert!(
        gates > 0,
        "reach-guard: some row is gated on one of its cards"
    );
    assert!(
        gate_modeled.is_empty(),
        "gated rows whose gate card is modeled: {gate_modeled:?}"
    );
}

/// Every row's driver reads the outcome its row declares, over the first half of the corpus.
#[test]
fn drive_row_classifies_corpus_via_shared_pipeline() {
    let (confirmed, deferred, _) = drive_rows(0..corpus::corpus_len() / 2);
    assert!(confirmed > 0 && deferred > 0, "{confirmed}/{deferred}");
}

/// Where the third quarter of the corpus ends and the last begins.
fn last_quarter() -> usize {
    corpus::corpus_len() * 3 / 4
}

/// [`drive_row_classifies_corpus_via_shared_pipeline`] over the third quarter.
#[test]
fn drive_row_classifies_the_third_quarter_of_the_corpus() {
    let (confirmed, deferred, gated) = drive_rows(corpus::corpus_len() / 2..last_quarter());
    assert!(
        confirmed > 0 && deferred > 0 && gated > 0,
        "{confirmed}/{deferred}/{gated}"
    );
}

/// [`drive_row_classifies_corpus_via_shared_pipeline`] over the last quarter.
#[test]
fn drive_row_classifies_the_rest_of_the_corpus() {
    let (confirmed, deferred, _) = drive_rows(last_quarter()..corpus::corpus_len());
    assert!(confirmed > 0 && deferred > 0, "{confirmed}/{deferred}");
}

/// Drives `rows`, asserts what each declares, and counts the confirmed, deferred and gated.
fn drive_rows(rows: std::ops::Range<usize>) -> (usize, usize, usize) {
    let db = card_db();
    let (mut confirmed, mut deferred, mut gated) = (0, 0, 0);
    let mut failed = Vec::new();
    let reports: Vec<corpus::RowReport> =
        rows.clone().map(|idx| corpus::drive_row(db, idx)).collect();
    let report = |name: &str| {
        let idx = row_idx(name);
        rows.contains(&idx).then(|| &reports[idx - rows.start])
    };
    for report in &reports {
        match &report.status {
            corpus::RowStatus::Confirmed { .. } => confirmed += 1,
            corpus::RowStatus::Deferred { .. } => deferred += 1,
            corpus::RowStatus::Gated { .. } => gated += 1,
            corpus::RowStatus::Failed { detail } => {
                failed.push(format!("{}: {detail}", report.name))
            }
        }
    }
    assert!(
        failed.is_empty(),
        "rows failing their declaration: {failed:#?}"
    );

    // The family check admits any seat's axis, so the opponents' axes are pinned per row.
    let lives =
        |seats: std::ops::Range<u8>| seats.map(|s| ResourceAxis::Life(PlayerId(s))).collect();
    let required: [(&str, Vec<ResourceAxis>); 14] = [
        ("Gravecrawler + Phyrexian Altar + Blood Artist", lives(1..2)),
        (
            "Phyrexian Altar + Gravecrawler + Altar of the Brood",
            (1..4).map(|s| ResourceAxis::LibraryDelta(PlayerId(s))).collect(),
        ),
        ("Phyrexian Altar + Gravecrawler + Zulaport Cutthroat", lives(1..4)),
        (
            "Grove of the Burnwillows + Tainted Remedy + Marvin, Murderous Mimic + Pili-Pala + Nature's Revolt",
            lives(1..4),
        ),
        ("Hellkite Charger + Bear Umbra", lives(1..2)),
        (
            "Najeela, the Blade-Blossom + Urtet, Remnant of Memnarch + Sinister Monolith",
            lives(1..2),
        ),
        (
            "Archaeomancer + Mnemonic Wall + Time Warp + Ghostly Flicker",
            vec![ResourceAxis::ExtraTurns],
        ),
        (
            "Slimefoot, the Stowaway + Ashnod's Altar + Anointed Procession",
            lives(0..2),
        ),
        (
            "Gravecrawler + Pitiless Plunderer + Goblin Bombardment",
            lives(1..2),
        ),
        (
            "Luminous Broodmoth + Solemnity + Altar of Dementia",
            vec![ResourceAxis::LibraryDelta(P1)],
        ),
        (
            "Worldgorger Dragon + Animate Dead",
            vec![ResourceAxis::Mana(P0, ManaType::Black)],
        ),
        (
            "Shrieking Drake + Earthcraft + Torens, Fist of the Angels",
            vec![ResourceAxis::TokensCreated],
        ),
        (
            "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the land drop declined",
            vec![ResourceAxis::LibraryDelta(P0)],
        ),
        (
            "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the land drop remembered as declined",
            vec![ResourceAxis::LibraryDelta(P0)],
        ),
    ];
    for (name, axes) in required {
        let Some(report) = report(name) else { continue };
        match &report.status {
            corpus::RowStatus::Confirmed { unbounded, .. } => assert!(
                axes.iter().all(|axis| unbounded.contains(axis)),
                "{name} must name {axes:?} (got {unbounded:?})"
            ),
            other @ (corpus::RowStatus::Failed { .. }
            | corpus::RowStatus::Gated { .. }
            | corpus::RowStatus::Deferred { .. }) => {
                panic!("{name} must be Confirmed, got {other:?}")
            }
        }
    }

    // CR 733.2a + CR 401.2: an answer that acted on the card its asking trigger's draw showed is
    // refused as a final reading, however the answer was given and in whichever step it was given.
    for name in [
        DRAKE_CHULANE.to_string(),
        format!("{DRAKE_CHULANE}, the drawn Island put over a held Forest"),
        "Chulane, Teller of Tales + Selvala, Heart of the Wilds + Village Bell-Ringer, the land drop accepted".to_string(),
        format!("{DRAKE_CHULANE}, the drawn Island put over two held Forests"),
        format!("{DRAKE_CHULANE}, the land drop remembered as accepted"),
        "Aggravated Assault + Sword of Feast and Famine + Braulios of Pheres Band, the land drop accepted".to_string(),
        "Hellkite Charger + Bear Umbra + Braulios of Pheres Band, the land drop accepted".to_string(),
        "Hellkite Charger + Bear Umbra + Braulios of Pheres Band + Sword of Feast and Famine, the land drop accepted on a standing auto-pass".to_string(),
    ] {
        let Some(report) = report(&name) else { continue };
        let status = &report.status;
        assert!(
            matches!(
                status,
                corpus::RowStatus::Confirmed {
                    by: corpus::Confirmation::RulesRefusal,
                    ..
                }
            ),
            "{name}: {status:?}"
        );
    }
    (confirmed, deferred, gated)
}

/// CR 401.2 + CR 733.2a: the offer made inside the land drop's own action already reads the
/// answer as acting on the card Braulios's trigger showed.
#[test]
fn the_in_action_offer_reads_the_answers_hidden_card() {
    use crate::game::perf_counters::play_trace_counters;
    let name = "Hellkite Charger + Bear Umbra + Braulios of Pheres Band, the land drop accepted";
    let before = play_trace_counters();
    let status = corpus::drive_row(card_db(), row_idx(name)).status;
    let run = play_trace_counters().since(before);
    assert!(run.confirm_asks > 0, "reach-guard: {run:?}");
    assert!(run.hidden_card_refusals > 0, "{run:?}");
    assert!(
        matches!(
            status,
            corpus::RowStatus::Confirmed {
                by: corpus::Confirmation::RulesRefusal,
                ..
            }
        ),
        "{status:?}"
    );
}

/// A reading confirms or defers its row only when it is the reading the row declares.
#[test]
fn judge_compares_reading_against_expectation() {
    use crate::analysis::decision_template::IterationCount;
    use crate::analysis::resource::{
        PeriodSignature, PeriodicDelta, ResidualPermanent, ResourceVector, SignatureScope,
    };
    use crate::game::period_confirm::{OfferRefusal, OutcomeSource};
    use corpus::{Confirmation, Deferral, Driven, Expect, RowStatus};
    let offered = |count: u32, certificate: LoopCertificate| Driven::Offered {
        certificate: Box::new(certificate),
        count: IterationCount::Fixed(count),
    };
    let lethal_to_p1 = |count| {
        offered(
            count,
            certificate(Some(WinKind::LethalDamage), vec![ResourceAxis::Life(P1)]),
        )
    };
    // A certificate whose offered span moves `per_cycle` a repetition and leaves `residual`.
    let spanned = |win_kind: Option<WinKind>,
                   per_cycle: Option<ResourceVector>,
                   residual: BoardDelta| LoopCertificate {
        per_cycle: per_cycle.map(|delta| PeriodSignature {
            period: PeriodicDelta {
                delta,
                ..PeriodicDelta::default()
            },
            scope: SignatureScope::OneRepetition,
        }),
        residual_board_delta: residual,
        ..certificate(win_kind, vec![])
    };
    let one_mana = |mana: ManaType| ResourceVector {
        mana: std::collections::BTreeMap::from([((P0, mana), 1)]),
        ..ResourceVector::default()
    };
    let judged = |name: &str, driven: Option<Driven>| {
        let (row, expect) = declared(name);
        corpus::judge(row, expect, driven)
    };
    let is_failed = |status: &RowStatus| matches!(status, RowStatus::Failed { .. });
    let is_deferred = |status: &RowStatus| matches!(status, RowStatus::Deferred { .. });
    let is_confirmed = |status: &RowStatus| matches!(status, RowStatus::Confirmed { .. });

    let refused_as = |name: &str, refusal: OfferRefusal, driven: Option<Driven>| {
        corpus::judge(
            named(name),
            &Expect::Deferred(Deferral::Refused(refusal)),
            driven,
        )
    };
    let reversal = "Narset's Reversal + Twinning Staff + Archmage Emeritus";
    assert!(is_deferred(&refused_as(
        reversal,
        OfferRefusal::UnanswerablePrompt,
        Some(Driven::Refused(OfferRefusal::UnanswerablePrompt))
    )));
    assert!(is_failed(&refused_as(
        reversal,
        OfferRefusal::UnanswerablePrompt,
        Some(Driven::Refused(OfferRefusal::NoAxis))
    )));

    let celebrant = "Combat Celebrant + Helm of the Host";
    let fodder = |refusals: &[crate::analysis::resource::FodderCoverRefusal]| {
        OfferRefusal::Cover(
            crate::analysis::resource::ObjectGrowthVerdict::FodderGrowth([
                refusals.to_vec(),
                refusals.to_vec(),
            ]),
        )
    };
    {
        use crate::analysis::resource::FodderCoverRefusal::{GrownNotInert, NonObjectRemainder};
        let remainder = || fodder(&[NonObjectRemainder]);
        let celebrant_refused = |driven: Option<Driven>| refused_as(celebrant, remainder(), driven);
        assert!(is_deferred(&celebrant_refused(Some(Driven::Refused(
            remainder()
        )))));
        assert!(is_failed(&celebrant_refused(Some(Driven::Refused(
            fodder(&[GrownNotInert, NonObjectRemainder])
        )))));
        assert!(is_failed(&celebrant_refused(Some(Driven::NoSpanNamed))));
        assert!(is_failed(&celebrant_refused(Some(Driven::Resolved))));
        assert!(is_failed(&celebrant_refused(Some(Driven::GameOver {
            winner: Some(P0),
            cause: GameEndCause::MandatoryLoop,
            falling: vec![ResourceAxis::Life(P1)],
        }))));
    }

    // CR 733.2a: a rules refusal confirms only the refusal it names, and a deferral of the same
    // refusal stays a deferral.
    let hidden_card = || OfferRefusal::UnpredictableOutcome {
        source: OutcomeSource::HiddenCard,
    };
    let chulane = |driven: Driven| judged(DRAKE_CHULANE, Some(driven));
    assert!(matches!(
        chulane(Driven::Refused(hidden_card())),
        RowStatus::Confirmed {
            by: Confirmation::RulesRefusal,
            ..
        }
    ));
    assert!(is_failed(&chulane(Driven::Refused(
        OfferRefusal::UnanswerablePrompt
    ))));
    assert!(is_failed(&chulane(Driven::Refused(
        OfferRefusal::UnpredictableOutcome {
            source: OutcomeSource::Random,
        }
    ))));
    assert!(is_failed(&chulane(offered(
        29,
        certificate(None, vec![ResourceAxis::LibraryDelta(P0)])
    ))));
    assert!(is_deferred(&refused_as(
        DRAKE_CHULANE,
        hidden_card(),
        Some(Driven::Refused(hidden_card()))
    )));

    let control = "Blasphemous Act + Repercussion";
    assert!(is_deferred(&judged(control, Some(Driven::Resolved))));
    assert!(is_failed(&judged(control, Some(Driven::NoSpanNamed))));

    let heliod = "Heliod, Sun-Crowned + Walking Ballista";
    assert!(is_confirmed(&judged(heliod, Some(lethal_to_p1(19)))));
    assert!(is_failed(&judged(heliod, Some(lethal_to_p1(18)))));
    assert!(is_failed(&judged(heliod, None)));

    let ended =
        |name: &str, winner: Option<PlayerId>, cause: GameEndCause, falling: Vec<ResourceAxis>| {
            judged(
                name,
                Some(Driven::GameOver {
                    winner,
                    cause,
                    falling,
                }),
            )
        };
    let mandatory = GameEndCause::MandatoryLoop;
    let declared_by = |status: &RowStatus, winner: Option<PlayerId>| {
        matches!(
            status,
            RowStatus::Confirmed {
                by: Confirmation::DetectorDeclaredEnd { winner: by },
                ..
            } if *by == winner
        )
    };
    let p1_falling = || vec![ResourceAxis::Life(P1)];
    assert!(declared_by(
        &ended(SANGUINE_EXQUISITE, Some(P0), mandatory, p1_falling()),
        Some(P0)
    ));
    assert!(is_failed(&ended(
        SANGUINE_EXQUISITE,
        Some(P0),
        GameEndCause::Rules,
        p1_falling()
    )));
    assert!(is_failed(&ended(
        SANGUINE_EXQUISITE,
        Some(P0),
        mandatory,
        vec![]
    )));
    assert!(is_failed(&ended(
        SANGUINE_EXQUISITE,
        Some(P1),
        mandatory,
        vec![ResourceAxis::Life(P0)]
    )));
    assert!(is_failed(&ended(
        SANGUINE_EXQUISITE,
        None,
        mandatory,
        vec![]
    )));
    assert!(is_failed(&corpus::judge(
        named(SANGUINE_EXQUISITE),
        &Expect::DetectorDeclaredEnd { winner: None },
        Some(Driven::GameOver {
            winner: Some(P0),
            cause: mandatory,
            falling: p1_falling(),
        }),
    )));
    assert!(declared_by(
        &ended(WORLDGORGER_MANDATORY, None, mandatory, vec![]),
        None
    ));
    assert!(is_failed(&ended(
        WORLDGORGER_MANDATORY,
        None,
        GameEndCause::Rules,
        vec![]
    )));
    assert!(is_failed(&ended(
        WORLDGORGER_MANDATORY,
        Some(P0),
        mandatory,
        p1_falling()
    )));

    let chatterfang = named("Chatterfang + Warren Soultrader + Academy Manufactor");
    let other_count = Expect::Deferred(Deferral::OfferedOther {
        count: IterationCount::Fixed(17),
        win_kind: None,
        delta: Box::new(one_mana(ManaType::Black)),
        residual: BoardDelta::default(),
    });
    let food = |count, win_kind| {
        corpus::judge(
            chatterfang,
            &other_count,
            Some(offered(
                count,
                spanned(
                    win_kind,
                    Some(one_mana(ManaType::Black)),
                    BoardDelta::default(),
                ),
            )),
        )
    };
    assert!(is_deferred(&food(17, None)));
    assert!(is_failed(&food(1000, None)));
    assert!(is_failed(&food(17, Some(WinKind::LethalDamage))));

    let one_token_sacrificed = || BoardDelta {
        added: vec![],
        removed: vec![ResidualPermanent {
            oracle_id: String::new(),
            controller: P0,
            tapped: false,
        }],
    };
    let krenko = |per_cycle, residual| {
        judged(
            "Krenko, Mob Boss + Aggravated Assault + Phyrexian Altar",
            Some(offered(3, spanned(None, per_cycle, residual))),
        )
    };
    assert!(is_deferred(&krenko(
        Some(one_mana(ManaType::Red)),
        one_token_sacrificed()
    )));
    assert!(is_failed(&krenko(
        Some(one_mana(ManaType::Green)),
        one_token_sacrificed()
    )));
    assert!(is_failed(&krenko(None, one_token_sacrificed())));
    assert!(is_failed(&krenko(
        Some(one_mana(ManaType::Red)),
        BoardDelta::default()
    )));
}

/// A seed card's mechanism, the bucket `data/combo-seeds.json` files it under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Flicker,
    SacOutlet,
    Mana,
    Untap,
    Recursion,
    Copy,
    Modifier,
    Commander,
}

#[derive(serde::Deserialize)]
struct Seed {
    name: String,
    role: Role,
}

#[derive(serde::Deserialize)]
struct SeedCombo {
    cards: Vec<String>,
    families: Vec<corpus::ResourceFamily>,
}

#[derive(serde::Deserialize)]
struct ComboSeeds {
    seeds: Vec<Seed>,
    combos: Vec<SeedCombo>,
}

/// A double-faced card's front face, the name a corpus row uses for it.
fn front(name: &str) -> &str {
    name.split(" // ").next().unwrap_or(name)
}

/// A seed combo's (mechanism, family) class counts when a non-gated corpus row holds its cards, as
/// the row's own cards under the row's declared family or as a seed combo inside the row under
/// every family that combo is listed with, whether or not the driver plays them.
#[test]
fn every_seed_class_has_a_row_holding_its_cards() {
    use std::collections::{HashMap, HashSet};
    let doc: ComboSeeds =
        serde_json::from_str(include_str!("../../../../data/combo-seeds.json")).unwrap();
    let role: HashMap<&str, Role> = doc
        .seeds
        .iter()
        .map(|seed| (front(&seed.name), seed.role))
        .collect();
    let classes = |cards: &[&str], families: &[corpus::ResourceFamily]| {
        let roles: HashSet<Role> = cards
            .iter()
            .filter_map(|card| role.get(front(card)).copied())
            .filter(|role| *role != Role::Commander)
            .collect();
        roles
            .into_iter()
            .flat_map(|role| families.iter().map(move |family| (role, *family)))
            .collect::<HashSet<_>>()
    };
    let combos: Vec<(Vec<&str>, &[corpus::ResourceFamily])> = doc
        .combos
        .iter()
        .map(|combo| {
            (
                combo.cards.iter().map(|card| front(card)).collect(),
                combo.families.as_slice(),
            )
        })
        .collect();
    let named: HashSet<_> = combos
        .iter()
        .flat_map(|(cards, families)| classes(cards, families))
        .collect();
    let mut covered = HashSet::new();
    for row in (0..corpus::corpus_len()).map(corpus::row) {
        if matches!(row.spec, corpus::RowSpec::Gated(_)) {
            continue;
        }
        let cards: Vec<&str> = row.cards.iter().map(|card| front(card)).collect();
        covered.extend(classes(&cards, &[row.family]));
        for (combo, families) in &combos {
            if combo.iter().all(|card| cards.contains(card)) {
                covered.extend(classes(combo, families));
            }
        }
    }
    assert!(
        !named.is_empty() && !named.is_disjoint(&covered),
        "reach-guard: the seed combos name classes the corpus covers"
    );
    let mut lacking: Vec<_> = named.difference(&covered).collect();
    lacking.sort_by_key(|class| format!("{class:?}"));
    assert!(
        lacking.is_empty(),
        "classes with no corpus row: {lacking:?}"
    );
}

/// One respond leg: the offered row, P1's response, and the row's board.
type RespondLeg = (
    &'static str,
    corpus::Response,
    fn(&CardDatabase, Option<&corpus::Response>) -> Option<corpus::Board>,
);

/// Murder ("Destroy target creature.") paid by three Swamps, at `target`.
const fn murder(target: &'static str) -> corpus::Response {
    corpus::Response {
        card: "Murder",
        land: "Swamp",
        lands: 3,
        target,
    }
}

/// One leg per offered family: P1 answers the row's combo piece with removal.
const RESPOND_LEGS: &[RespondLeg] = &[
    (
        "Heliod, Sun-Crowned + Walking Ballista",
        murder("Walking Ballista"),
        corpus::heliod_ballista_board,
    ),
    (
        "Kilo, Apogee Mind + Freed from the Real + Relic of Legends + Scheming Aspirant",
        murder("Kilo, Apogee Mind"),
        corpus::kilo_aspirant_board,
    ),
    (
        "Devoted Druid + Vizier of Remedies",
        murder("Devoted Druid"),
        corpus::druid_vizier_board,
    ),
    (
        "Niv-Mizzet, the Firemind + Curiosity",
        murder("Niv-Mizzet, the Firemind"),
        corpus::firemind_curiosity_board,
    ),
    (
        "Kiki-Jiki, Mirror Breaker + Zealous Conscripts",
        murder("Kiki-Jiki, Mirror Breaker"),
        corpus::kiki_conscripts_board,
    ),
    (
        "Time Sieve + Thopter Assembly",
        // Shatter: "Destroy target artifact."
        corpus::Response {
            card: "Shatter",
            land: "Mountain",
            lands: 2,
            target: "Time Sieve",
        },
        corpus::sieve_assembly_board,
    ),
    (
        "Ashaya, Soul of the Wild + Quirion Ranger + Lotus Cobra",
        murder("Ashaya, Soul of the Wild"),
        corpus::ashaya_ranger_board,
    ),
    (
        "Tidespout Tyrant + Sol Ring + Ornithopter",
        murder("Tidespout Tyrant"),
        corpus::tyrant_sol_ring_board,
    ),
    (
        "Karmic Guide + Reveillark + Viscera Seer + Blood Artist",
        murder("Viscera Seer"),
        corpus::guide_reveillark_board,
    ),
    (
        "Spike Feeder + Archangel of Thune",
        murder("Archangel of Thune"),
        corpus::spike_archangel_board,
    ),
    (
        "Luminous Broodmoth + Solemnity + Altar of Dementia",
        murder("Luminous Broodmoth"),
        corpus::broodmoth_solemnity_dementia_board,
    ),
    (
        "Combat Celebrant + Helm of the Host",
        murder("Combat Celebrant"),
        corpus::celebrant_helm_board,
    ),
    (
        "Narset's Reversal + Twinning Staff + Archmage Emeritus",
        murder("Archmage Emeritus"),
        corpus::reversal_staff_emeritus_board,
    ),
];

/// CR 117.7: on each offered family's board, P1 holding its removal still sees the offer, and P1
/// casting it in response at the combo piece leaves nothing offered.
#[test]
fn every_offered_family_is_answered_by_a_response() {
    use std::collections::HashSet;
    let db = card_db();
    let offered: HashSet<corpus::ResourceFamily> = (0..corpus::corpus_len())
        .map(corpus::row)
        .filter(|row| {
            matches!(
                row.spec,
                corpus::RowSpec::Driven {
                    expect: corpus::Expect::Offer(_),
                    ..
                }
            )
        })
        .map(|row| row.family)
        .collect();
    let legs: Vec<corpus::ResourceFamily> = RESPOND_LEGS
        .iter()
        .map(|(name, ..)| named(name).family)
        .collect();
    let leg_families: HashSet<_> = legs.iter().copied().collect();
    assert_eq!(
        legs.len(),
        leg_families.len(),
        "one leg per family: {legs:?}"
    );
    assert_eq!(leg_families, offered);

    let named_in = |state: &GameState, ids: &im::Vector<ObjectId>, name: &str| {
        ids.iter().any(|id| state.objects[id].name == name)
    };
    for (name, response, board) in RESPOND_LEGS {
        let (row, expect) = declared(name);
        assert!(matches!(expect, corpus::Expect::Offer(_)), "{name}");

        let (held, state) = board(db, Some(response))
            .unwrap_or_else(|| panic!("{name}: board"))
            .against(response, corpus::Stance::Holds);
        let status = corpus::judge(row, expect, held.ok());
        assert!(
            matches!(status, corpus::RowStatus::Confirmed { .. }),
            "{name} held: {status:?}"
        );
        assert!(
            named_in(&state, &state.players[1].hand, response.card),
            "{name}: P1 still holds {}",
            response.card
        );

        let (cast, state) = board(db, Some(response))
            .unwrap_or_else(|| panic!("{name}: board"))
            .against(response, corpus::Stance::Casts);
        match &cast {
            Err(failure) => panic!("{name} cast: {failure:?}"),
            Ok(corpus::Driven::Offered { .. } | corpus::Driven::SpanConfirmed) => {
                panic!("{name} cast: {cast:?}")
            }
            Ok(
                corpus::Driven::Refused(_)
                | corpus::Driven::NoSpanNamed
                | corpus::Driven::Resolved
                | corpus::Driven::GameOver { .. },
            ) => {}
        }
        assert!(
            named_in(&state, &state.players[1].graveyard, response.card)
                && !named_in(&state, &state.battlefield, response.target),
            "reach-guard: {name}'s {} resolved and {} left the battlefield",
            response.card,
            response.target
        );
    }
}

/// CR 733.2a: beside Wedding Announcement ("If you attacked with two or more creatures this
/// turn, draw a card."), which reads the turn's attack declarations each repetition grows, Combat
/// Celebrant + Helm of the Host keeps that history in its remainder and is refused, where the bare
/// board is offered.
#[test]
fn a_read_attack_history_stays_in_the_celebrant_loops_remainder() {
    use crate::analysis::resource::FodderCoverRefusal::NonObjectRemainder;
    use crate::analysis::resource::ObjectGrowthVerdict::FodderGrowth;
    use crate::game::period_confirm::OfferRefusal::Cover;
    let db = card_db();
    let bare = corpus::celebrant_helm_board_beside(db, None, &[])
        .expect("board")
        .played();
    assert!(
        matches!(bare, Some(corpus::Driven::Offered { .. })),
        "{bare:?}"
    );
    let beside = corpus::celebrant_helm_board_beside(db, None, &["Wedding Announcement"])
        .expect("board")
        .played();
    assert!(
        matches!(
            &beside,
            Some(corpus::Driven::Refused(Cover(FodderGrowth(pairs))))
                if *pairs == [vec![NonObjectRemainder], vec![NonObjectRemainder]]
        ),
        "{beside:?}"
    );
}

/// CR 121.1: the draw family's falling library is the proposer's, not an opponent's.
#[test]
fn the_draw_family_admits_the_proposers_library_only() {
    let draw = corpus::ResourceFamily::Draw;
    assert!(corpus::family_matches_axis(
        draw,
        &ResourceAxis::LibraryDelta(P0),
        P0
    ));
    assert!(!corpus::family_matches_axis(
        draw,
        &ResourceAxis::LibraryDelta(P1),
        P0
    ));
}

/// Kilo's untap loop without Scheming Aspirant proliferates nothing: refused for no progress
/// (CR 701.34a), where the row with Aspirant is offered.
#[test]
fn kilo_bare_loop_is_refused_no_axis() {
    use crate::game::period_confirm::OfferRefusal;
    let (row, _) =
        declared("Kilo, Apogee Mind + Freed from the Real + Relic of Legends + Scheming Aspirant");
    let bare = corpus::Expect::Deferred(corpus::Deferral::Refused(OfferRefusal::NoAxis));
    let status = corpus::judge(row, &bare, corpus::drive_kilo(card_db(), &[], 40));
    assert!(
        matches!(status, corpus::RowStatus::Deferred { .. }),
        "{status:?}"
    );
}
/// REVERT-PROBE (the discriminating core): `classify_status` compares the driven
/// certificate against the row spec; it must NOT rubber-stamp any `Some(cert)`.
/// Each `Failed` assertion below flips to `Confirmed` under a specific reverted
/// predicate (named inline), and the positive control proves the `Failed` cases
/// are discriminating rather than vacuously always-Failed.
#[test]
fn classify_status_compares_against_spec_not_rubber_stamp() {
    let row = named("Devoted Druid + Vizier of Remedies"); // Mana, Advantage.

    // Wrong win_kind ⇒ Failed. Revert "classify any Some(cert) as Confirmed" flips this.
    let wrong_win = LoopCertificate {
        unbounded: vec![ResourceAxis::DamageDealt(P1)],
        rising: vec![ResourceAxis::DamageDealt(P1)],
        win_kind: Some(WinKind::LethalDamage),
        win_kind_at: None,
        mandatory: false,
        residual_board_delta: BoardDelta::default(),
        per_cycle: None,
        period_objects: Default::default(),
    };
    assert!(
        matches!(
            corpus::classify_status(row, Some(wrong_win)),
            corpus::RowStatus::Failed { .. }
        ),
        "a wrong-win_kind certificate must be Failed"
    );

    // Right win_kind but wrong family ⇒ Failed. Revert "drop the family check" flips this.
    let wrong_family = LoopCertificate {
        unbounded: vec![ResourceAxis::TokensCreated],
        rising: vec![ResourceAxis::TokensCreated],
        win_kind: Some(WinKind::Advantage),
        win_kind_at: None,
        mandatory: false,
        residual_board_delta: BoardDelta::default(),
        per_cycle: None,
        period_objects: Default::default(),
    };
    assert!(
        matches!(
            corpus::classify_status(row, Some(wrong_family)),
            corpus::RowStatus::Failed { .. }
        ),
        "a right-win_kind / wrong-family certificate must be Failed"
    );

    // No certificate ⇒ Failed. Revert "treat None as Confirmed" flips this.
    assert!(
        matches!(
            corpus::classify_status(row, None),
            corpus::RowStatus::Failed { .. }
        ),
        "no certificate must be Failed"
    );

    // POSITIVE CONTROL: a correct (mana + Advantage) certificate Confirms — proving
    // the three Failed assertions above are discriminating, not always-Failed.
    let right = LoopCertificate {
        unbounded: vec![ResourceAxis::Mana(P0, ManaType::Green)],
        rising: vec![ResourceAxis::Mana(P0, ManaType::Green)],
        win_kind: Some(WinKind::Advantage),
        win_kind_at: None,
        mandatory: false,
        residual_board_delta: BoardDelta::default(),
        per_cycle: None,
        period_objects: Default::default(),
    };
    assert!(
        matches!(
            corpus::classify_status(row, Some(right)),
            corpus::RowStatus::Confirmed { .. }
        ),
        "a correct certificate must Confirm"
    );

    // A certificate naming no win kind reads as advantage: it confirms this Advantage row and
    // fails a LethalDamage one.
    let ends_nothing = |axis: ResourceAxis| LoopCertificate {
        unbounded: vec![axis],
        rising: vec![axis],
        win_kind: None,
        win_kind_at: None,
        mandatory: false,
        residual_board_delta: BoardDelta::default(),
        per_cycle: None,
        period_objects: Default::default(),
    };
    assert!(matches!(
        corpus::classify_status(
            row,
            Some(ends_nothing(ResourceAxis::Mana(P0, ManaType::Green)))
        ),
        corpus::RowStatus::Confirmed { .. }
    ));
    let drain = named("Hellkite Charger + Bear Umbra");
    assert_eq!(drain.win_kind, WinKind::LethalDamage, "reach-guard");
    assert!(matches!(
        corpus::classify_status(drain, Some(ends_nothing(ResourceAxis::Life(P1)))),
        corpus::RowStatus::Failed { .. }
    ));

    // CR 120.3a: a damage row's lethal certificate names the opponent's life, never the
    // proposer's.
    let damage = named("Heliod, Sun-Crowned + Walking Ballista");
    assert_eq!(damage.family, corpus::ResourceFamily::Damage, "reach-guard");
    for (seat, confirms) in [(P1, true), (P0, false)] {
        let status = corpus::classify_status(
            damage,
            Some(certificate(
                Some(WinKind::LethalDamage),
                vec![ResourceAxis::Life(seat)],
            )),
        );
        assert_eq!(
            matches!(status, corpus::RowStatus::Confirmed { .. }),
            confirms,
            "Life({seat:?}): {status:?}"
        );
    }

    // CR 733.2a: an offer of one repetition names no unbounded axis, so its row is judged by what
    // that repetition moves: a falling library confirms the draw row and fails this mana row.
    let one_repetition = || LoopCertificate {
        per_cycle: Some(PeriodSignature {
            period: PeriodicDelta {
                delta: ResourceVector {
                    library_delta: [(P0, -1)].into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            scope: SignatureScope::OneRepetition,
        }),
        ..certificate(None, vec![])
    };
    assert!(matches!(
        corpus::classify_status(named(RESERVOIR_CITADEL), Some(one_repetition())),
        corpus::RowStatus::Confirmed { .. }
    ));
    assert!(matches!(
        corpus::classify_status(row, Some(one_repetition())),
        corpus::RowStatus::Failed { .. }
    ));
}

// ===========================================================================
// Per-combo driven acceptance tests (thin wrappers over the shared drivers).
// Each asserts a confirmed `LoopCertificate` of the documented family + win_kind
// via `assert_combo`, and skips (returns early) if the card-data export is absent.
// ===========================================================================

/// Assert a combo's driven certificate names the row's expected resource family
/// and classifies the expected `win_kind`.
fn assert_combo(family: corpus::ResourceFamily, win_kind: WinKind, cert: &LoopCertificate) {
    assert!(
        cert.unbounded
            .iter()
            .any(|a| corpus::family_matches_axis(family, a, P0)),
        "certificate {:?} must name a {family:?}-family axis",
        cert.unbounded,
    );
    assert_eq!(cert.win_kind, Some(win_kind), "win_kind");
}

/// HELIOD, SUN-CROWNED + WALKING BALLISTA — the canonical driving combo.
/// DISCRIMINATION: the `expect` flips if either `detect_loop` gate is reverted.
#[test]
fn drive_heliod_ballista_certificate() {
    let cert = corpus::drive_offline_heliod_ballista(card_db()).expect(
        "Heliod + Ballista must be confirmed: board identical modulo life/damage, +1 damage/cycle",
    );
    assert_eq!(cert.win_kind, Some(WinKind::LethalDamage));
    assert!(
        cert.covers(&[ResourceAxis::DamageDealt(P1)]),
        "certificate must name unbounded damage to the opponent (got {:?})",
        cert.unbounded
    );
}

/// #4 DEVOTED DRUID + VIZIER OF REMEDIES — infinite green mana.
#[test]
fn drive_combo_04_devoted_vizier() {
    let cert = corpus::drive_offline_devoted_vizier(card_db())
        .expect("Devoted Druid + Vizier must confirm infinite green mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// #2 GRIM MONOLITH + POWER ARTIFACT — infinite colorless mana.
#[test]
fn drive_combo_02_grim_power() {
    let cert = corpus::drive_offline_grim_power(card_db())
        .expect("Grim Monolith + Power Artifact must confirm infinite colorless mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// #47 SPIKE FEEDER + ARCHANGEL OF THUNE — infinite +1/+1 counters + life.
#[test]
fn drive_combo_47_spike_archangel() {
    let cert = corpus::drive_offline_spike_archangel(card_db())
        .expect("Spike Feeder + Archangel must confirm infinite counters + life");
    assert_combo(corpus::ResourceFamily::Counters, WinKind::Advantage, &cert);
}

/// #7 BLOOM TENDER + FREED FROM THE REAL — infinite mana.
#[test]
fn drive_combo_07_bloom_freed() {
    let cert = corpus::drive_offline_bloom_freed(card_db())
        .expect("Bloom Tender + Freed must confirm infinite mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// #11 FAEBURROW ELDER + PEMMIN'S AURA — infinite mana.
#[test]
fn drive_combo_11_faeburrow_pemmin() {
    let cert = corpus::drive_offline_faeburrow_pemmin(card_db())
        .expect("Faeburrow Elder + Pemmin's Aura must confirm infinite mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// #11 SELVALA, HEART OF THE WILDS + STAFF OF DOMINATION — infinite mana.
#[test]
fn drive_combo_11_selvala_staff() {
    let cert = corpus::drive_offline_selvala_staff(card_db())
        .expect("Selvala + Staff of Domination must confirm infinite mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// BASALT MONOLITH + RINGS OF BRIGHTHEARTH — infinite colorless mana: Rings copies the untap
/// (CR 707.10), so a steady cycle taps Monolith twice ({C}x6) for one {3} untap and one {2}
/// copy, +{C} net.
#[test]
fn drive_combo_basalt_rings() {
    let cert = corpus::drive_offline_basalt_rings(card_db())
        .expect("Basalt Monolith + Rings must confirm infinite colorless mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
    assert!(
        cert.unbounded
            .contains(&ResourceAxis::Mana(P0, ManaType::Colorless)),
        "the certificate must name colorless mana (got {:?})",
        cert.unbounded
    );
    // The steady cycle's yield, measured the same way: +{C} per copied untap.
    let (mut board, cycle) =
        corpus::basalt_rings_board(card_db()).expect("reach: the Basalt + Rings board builds");
    let mut probe = LoopProbe::new(&mut board.runner);
    assert_eq!(
        cycle.run(&mut probe, true),
        Some(true),
        "reach: first cycle"
    );
    let _ = probe.iteration_delta();
    assert_eq!(
        cycle.run(&mut probe, true),
        Some(true),
        "reach: steady cycle"
    );
    assert_eq!(
        probe.iteration_delta().mana[&(P0, ManaType::Colorless)],
        1,
        "{{C}}x6 in for {{3}} + {{2}} out nets one colorless mana"
    );
}

/// Control: declining Rings' {2} leaves one tap ({C}x3) per {3} untap, a net-zero cycle, so the
/// copy is what makes the loop net-positive and no certificate stands without it. The declined
/// path is driven first with reach guards, so a broken setup or action fails here rather than
/// passing as "no loop".
#[test]
fn drive_combo_basalt_rings_requires_the_copy() {
    let (mut board, cycle) =
        corpus::basalt_rings_board(card_db()).expect("reach: the Basalt + Rings board builds");
    let mut probe = LoopProbe::new(&mut board.runner);
    // The first cycle taps Monolith from untapped; steady cycles start and end with it tapped.
    assert_eq!(
        cycle.run(&mut probe, false),
        Some(true),
        "reach: the first declined cycle completes after Rings' prompt"
    );
    let _ = probe.iteration_delta();
    assert_eq!(
        cycle.run(&mut probe, false),
        Some(true),
        "reach: a steady declined cycle reaches and declines Rings' prompt, then completes"
    );
    let delta = probe.iteration_delta();
    let state = probe.runner().state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty(),
        "reach: the cycle ends at an empty-stack priority window"
    );
    assert!(
        state.objects[&cycle.monolith].tapped,
        "reach: Monolith ends the cycle tapped"
    );
    assert_eq!(
        delta.mana.get(&(P0, ManaType::Colorless)),
        None,
        "one {{3}} untap for one {{C}}x3 tap nets no colorless mana"
    );
    assert!(
        corpus::drive_basalt_rings(card_db(), false).is_none(),
        "without the copied untap the cycle is net-zero, so no loop is certified"
    );
}

/// D2 KILO, APOGEE MIND + FREED + RELIC OF LEGENDS — infinite proliferate triggers.
#[test]
fn drive_combo_d2_kilo_freed_relic() {
    let cert = corpus::drive_offline_kilo_freed_relic(card_db())
        .expect("Kilo + Freed + Relic must confirm infinite proliferate triggers");
    assert_combo(
        corpus::ResourceFamily::Proliferate,
        WinKind::Advantage,
        &cert,
    );
}

/// DISPLACER KITTEN + BLAZING FIRESINGER — the prepared Seething Song copy nets {R}{R} a cycle
/// while Kitten re-prepares Firesinger (CR 723.3c), offered through `apply()`.
#[test]
fn drive_combo_61_kitten_firesinger() {
    let Some(corpus::Driven::Offered {
        certificate: cert, ..
    }) = corpus::drive_kitten_firesinger_offer(card_db())
    else {
        panic!("Kitten + Firesinger must be offered as an unbounded red-mana loop");
    };
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
    assert!(
        cert.unbounded
            .contains(&ResourceAxis::Mana(P0, ManaType::Red)),
        "the certificate must name red mana (got {:?})",
        cert.unbounded
    );
}

/// PR-7 #8 (offline acceptance): a REAL Pentad Prism seeded with ≥1 charge counter,
/// under the Kilo/Freed/Relic proliferate engine, is certified as an infinite
/// preserved-`Generic` charge-counter growth loop — `WinKind::Advantage` (CR 104.4b:
/// an optional loop is never a draw) naming the counter axis
/// `Counter(Other, Other)` (Pentad is a non-creature artifact ⇒ `ObjectClass::Other`;
/// charge is a `Generic` counter ⇒ `CounterClass::Other`, CR 122.1).
///
/// A2 (measured, not assumed): the cert being `Some` proves `detect_loop`'s
/// recurrence gate matched — the constant-depth `loop_states_equal_modulo_resources`
/// FAILS on the growing charge (Generic is preserved), so this certification depends
/// on the new `loop_states_cover_modulo_counter_growth` disjunct. Reverting that
/// disjunct flips this `expect` to a panic (no cert).
#[test]
fn drive_pentad_prism_charge_growth_certificate() {
    let cert = corpus::drive_offline_pentad_prism(card_db()).expect(
        "Pentad Prism (seeded ≥1 charge) under the proliferate engine must confirm an \
         infinite charge-counter growth loop",
    );
    assert_eq!(
        cert.win_kind,
        Some(WinKind::Advantage),
        "a charge-counter growth loop is a CR 104.4b optional advantage engine, not a win"
    );
    assert!(
        cert.covers(&[ResourceAxis::Counter(
            CounterClass::Other,
            ObjectClass::Other
        )]),
        "certificate must name the unbounded charge counter axis (got {:?})",
        cert.unbounded
    );
}

/// PR-7 #5 (Sunburst 0-charge dead-loop CONTROL, paired with #8): a Pentad Prism
/// seeded with ZERO charge counters (a generic-mana Sunburst cast ⇒ 0 charge) has no
/// counter for proliferate to grow, so the cycle degrades to the pure Kilo proliferate
/// loop — the cert is still `Some` (certified via the constant-depth equality path on
/// the identical board) but carries NO counter axis. The seed is thus load-bearing:
/// #8's `Counter(Other, Other)` axis appears ONLY because a charge counter was present
/// to grow.
#[test]
fn drive_pentad_prism_zero_charge_has_no_counter_axis() {
    let cert = corpus::drive_offline_pentad_prism_seeded(card_db(), 0).expect(
        "a 0-charge Pentad still rides the pure Kilo proliferate loop (board identical) \
         and must confirm via the equality path",
    );
    assert!(
        !cert
            .unbounded
            .iter()
            .any(|a| matches!(a, ResourceAxis::Counter(..))),
        "a 0-charge Pentad has no counter to grow ⇒ the cert must NOT name a counter axis \
         (got {:?})",
        cert.unbounded
    );
}

/// PR-7 54th (offline acceptance): a REAL Walking Ballista seeded with ≥1 +1/+1
/// counter, under the Kilo/Freed/Relic proliferate engine, is certified as an
/// infinite-DAMAGE loop — `WinKind::LethalDamage` (CR 704.5a / CR 120.3a: each ping is
/// 1 life loss on the opponent) naming the `DamageDealt(P1)` axis. The +1/+1 counter is
/// MONOTONE (CR 122.1a), so `project_object_for_loop` strips it and the EXISTING
/// constant-depth gate-1 (`loop_states_equal_modulo_resources`) covers the growth — no
/// new predicate (contrast the 53rd Pentad's non-monotone `Generic` charge).
///
/// DISCRIMINATION: the paired X=0 control below (same driver, only the seed differs)
/// loses the damage axis, so this `covers` is not vacuously "any cert". The `expect`
/// flips to a panic if `detect_loop`'s recurrence gate is reverted; `covers` proves the ping
/// actually reached the opponent (a mis-answered `TargetSelection` prompt would leave no
/// `DamageDealt(P1)` axis).
#[test]
fn drive_kilo_freed_relic_ballista_certificate() {
    let cert = corpus::drive_offline_kilo_freed_relic_ballista(card_db(), 2, P1, None).expect(
        "Walking Ballista (seeded ≥1 +1/+1) under the proliferate engine must confirm an \
         infinite damage loop: board identical modulo the monotone +1/+1, +1 damage/cycle",
    );
    assert_eq!(
        cert.win_kind,
        Some(WinKind::LethalDamage),
        "a +1 damage/cycle ping on the opponent is an unbounded CR 704.5a lethal-damage loop"
    );
    assert!(
        cert.covers(&[ResourceAxis::DamageDealt(P1)]),
        "certificate must name unbounded damage to the opponent (got {:?})",
        cert.unbounded
    );
    assert!(
        !cert.mandatory,
        "an activated-ability loop is optional (CR 602.1), so mandatory == false"
    );
}

/// CR 704.5a + CR 704.5c + CR 702.90b: a loop's win kind is the loss axis its damage reaches,
/// and only an opponent's loss is a win. Walking Ballista ("Remove a +1/+1 counter from this
/// creature: It deals 1 damage to any target.") wearing Grafted Exoskeleton ("Equipped creature
/// gets +2/+2 and has infect.") has infect, so its pings give poison instead of life loss.
#[test]
fn kilo_freed_relic_ballista_win_kind_follows_the_loss_axis() {
    for (equipment, victim, expected, loss) in [
        (
            Some("Grafted Exoskeleton"),
            P1,
            WinKind::PoisonLoss,
            Some(ResourceAxis::Poison(P1)),
        ),
        (Some("Grafted Exoskeleton"), P0, WinKind::Advantage, None),
        (
            None,
            P1,
            WinKind::LethalDamage,
            Some(ResourceAxis::Life(P1)),
        ),
    ] {
        let leg = format!("[{equipment:?} → {victim:?}]");
        let cert = corpus::drive_offline_kilo_freed_relic_ballista(card_db(), 2, victim, equipment)
            .unwrap_or_else(|| panic!("{leg} the ping loop certifies"));
        assert!(
            cert.covers(&[ResourceAxis::DamageDealt(victim)]),
            "{leg} reach: the ping reached its victim (got {:?})",
            cert.unbounded
        );
        if equipment.is_some() {
            assert!(
                cert.covers(&[ResourceAxis::Poison(victim)])
                    && !cert.covers(&[ResourceAxis::Life(victim)]),
                "{leg} infect damage gives poison, not life loss (got {:?})",
                cert.unbounded
            );
        }
        if let Some(loss) = loss {
            assert!(cert.covers(&[loss]), "{leg} {:?}", cert.unbounded);
        }
        assert_eq!(cert.win_kind, Some(expected), "{leg}");
    }
}

/// CR 704.3 + CR 704.5a + CR 704.5c: Scheming Aspirant drains 2 life per proliferate while the
/// proliferate adds a poison counter, so the win kind is the threshold crossed first. From 20
/// life and 1 poison, poison reaches ten a repetition before life reaches zero; from 18 both fall
/// in the same repetition, which whole repetitions cannot order, so the label is neutral; from 12
/// life crosses first; with no poison only life moves.
#[test]
fn kilo_freed_relic_aspirant_win_kind_is_the_first_threshold_crossed() {
    for (life, poison, expected) in [
        (20, 1, WinKind::PoisonLoss),
        (18, 1, WinKind::ImmediateWin),
        (12, 1, WinKind::LethalDamage),
        (12, 0, WinKind::LethalDamage),
    ] {
        let leg = format!("[life {life}, poison {poison}]");
        let cert = corpus::drive_offline_kilo_freed_relic_aspirant(card_db(), life, poison)
            .unwrap_or_else(|| panic!("{leg} the drain loop certifies"));
        assert!(
            cert.covers(&[ResourceAxis::Life(P1)]),
            "{leg} reach: the drain reached P1 (got {:?})",
            cert.unbounded
        );
        assert_eq!(
            cert.covers(&[ResourceAxis::Poison(P1)]),
            poison > 0,
            "{leg} proliferate grows poison only once P1 has some (got {:?})",
            cert.unbounded
        );
        assert_eq!(cert.win_kind, Some(expected), "{leg}");
    }
}

/// PR-7 54th (X=0 dead-loop CONTROL, paired with the acceptance above): a Walking
/// Ballista seeded with ZERO +1/+1 counters is a 0/0 that dies to the SBA (CR 704.5f)
/// with no counter to remove, so the ping activation is rejected and the cycle degrades
/// to the pure Kilo/Freed/Relic proliferate loop — the cert is still `Some` (board
/// identical) but names NO damage axis and classifies `Advantage`. The seed is thus
/// load-bearing: the acceptance's `LethalDamage` + `DamageDealt(P1)` appear ONLY because
/// a +1/+1 counter was present to remove (mirrors
/// `drive_pentad_prism_zero_charge_has_no_counter_axis`). This also pins the corrected
/// wiring: `drive_ballista_ping` would `.expect()`-panic on the dead activation, whereas
/// the driver's `activate_and_resolve` degrades gracefully.
#[test]
fn drive_kilo_freed_relic_ballista_x0_no_damage_axis() {
    let cert = corpus::drive_offline_kilo_freed_relic_ballista(card_db(), 0, P1, None).expect(
        "a 0-counter Ballista still rides the pure Kilo proliferate loop (board identical) \
         and must confirm via the equality path",
    );
    assert_eq!(
        cert.win_kind,
        Some(WinKind::Advantage),
        "with a dead Ballista the only unbounded axis is the proliferate trigger — an \
         advantage engine, not a lethal win"
    );
    assert!(
        !cert
            .unbounded
            .iter()
            .any(|a| matches!(a, ResourceAxis::DamageDealt(_))),
        "a 0-counter Ballista deals no damage ⇒ the cert must NOT name a damage axis \
         (got {:?})",
        cert.unbounded
    );
}

/// PR-7 "One-Ring" (offline acceptance): a REAL The One Ring on the OPPONENT (P1),
/// seeded ≥1 burden, under the Kilo/Freed/Relic proliferate engine, certifies an
/// infinite preserved-`Generic` burden-growth loop — `WinKind::Advantage`
/// (CR 104.4b) naming `Counter(Other, Other)`.
///
/// A2 (analytic non-vacuity, not asserted directly): the cert being `Some` proves
/// the recurrence gate matched; the constant-depth `loop_states_equal_modulo_resources`
/// FAILS on the growing burden (Generic is preserved), so this rides the
/// `loop_states_cover_modulo_counter_growth` disjunct. The RUNNABLE discriminator is
/// the seed=0 control below (Counter axis appears ONLY with seeded burden). Do NOT
/// overclaim "no burden ⇒ no cert": the loop stays `Some` via `Trigger(Proliferate)`.
#[test]
fn one_ring_burden_growth_certificate() {
    let cert = corpus::drive_offline_kilo_freed_relic_one_ring(card_db(), 1).expect(
        "The One Ring (seeded ≥1 burden) under the proliferate engine must confirm an \
         infinite burden-counter growth loop",
    );
    assert_eq!(
        cert.win_kind,
        Some(WinKind::Advantage),
        "a burden-counter growth loop is a CR 104.4b optional advantage engine, not a win"
    );
    assert!(
        cert.covers(&[ResourceAxis::Counter(
            CounterClass::Other,
            ObjectClass::Other
        )]),
        "certificate must name the unbounded burden counter axis (got {:?})",
        cert.unbounded
    );
    assert!(
        !cert.mandatory,
        "an activated-ability loop is optional (CR 602.1), so mandatory == false"
    );
}

/// PR-7 "One-Ring" (seed=0 CONTROL, paired): a 0-burden Ring has no counter for
/// proliferate to grow, so the cycle degrades to the pure Kilo loop — cert still
/// `Some` (equality path, board identical) but names NO counter axis. The seed is
/// thus load-bearing: the `Counter(Other, Other)` axis appears ONLY because burden
/// was present to grow (mirrors `drive_pentad_prism_zero_charge_has_no_counter_axis`).
#[test]
fn one_ring_zero_burden_has_no_counter_axis() {
    let cert = corpus::drive_offline_kilo_freed_relic_one_ring(card_db(), 0).expect(
        "a 0-burden Ring still rides the pure Kilo proliferate loop (board identical) \
         and must confirm via the equality path",
    );
    assert!(
        !cert
            .unbounded
            .iter()
            .any(|a| matches!(a, ResourceAxis::Counter(..))),
        "a 0-burden Ring has no counter to grow ⇒ cert must NOT name a counter axis (got {:?})",
        cert.unbounded
    );
}

/// #10 PRIEST OF TITANIA + UMBRAL MANTLE — infinite green mana.
#[test]
fn drive_combo_10_priest_umbral() {
    let cert = corpus::drive_offline_priest_umbral(card_db())
        .expect("Priest of Titania + Umbral Mantle must confirm infinite green mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// REVERT-PROBE for [`drive_combo_10_priest_umbral`]: omit the Umbral untap step ⇒
/// Priest stays tapped after the first cycle, so the second cycle's tap-for-mana
/// fails and the board is NOT identical ⇒ `run_combo` finds no certificate.
#[test]
fn drive_combo_10_priest_umbral_requires_untap() {
    let mut board =
        corpus::build_board_green(card_db(), row_cards("Priest of Titania + Umbral Mantle"))
            .expect("Priest of Titania board must build from the fixture");
    let priest = board.ids[0];
    let umbral = board.ids[1];
    corpus::seed_subtype_creatures(board.runner.state_mut(), "Elf", 4);
    corpus::attach_aura(board.runner.state_mut(), umbral, priest);
    let cert = corpus::run_combo(board, |probe| {
        if let Some(tap_idx) =
            corpus::ability_index_where(probe.runner().state(), priest, corpus::is_mana_effect)
        {
            corpus::activate_and_resolve(probe, priest, tap_idx, None);
        }
        // No untap: Priest stays tapped, so this is not a repeatable loop.
    });
    assert!(
        cert.is_none(),
        "without the Umbral untap, Priest stays tapped — no loop"
    );
}

/// #14 MARWYN, THE NURTURER + SWORD OF THE PARUNS — infinite green mana.
#[test]
fn drive_combo_14_marwyn_sword() {
    let cert = corpus::drive_offline_marwyn_sword(card_db())
        .expect("Marwyn + Sword of the Paruns must confirm infinite green mana");
    assert_combo(corpus::ResourceFamily::Mana, WinKind::Advantage, &cert);
}

/// REVERT-PROBE for [`drive_combo_14_marwyn_sword`]: omit the Sword untap step ⇒
/// Marwyn stays tapped, the next cycle's tap-for-mana fails, and the board is not
/// identical ⇒ no certificate. Proves the modal untap is load-bearing.
#[test]
fn drive_combo_14_marwyn_sword_requires_untap() {
    let mut board = corpus::build_board_green(
        card_db(),
        row_cards("Marwyn, the Nurturer + Sword of the Paruns"),
    )
    .expect("Marwyn board must build from the fixture");
    let marwyn = board.ids[0];
    let sword = board.ids[1];
    {
        let state = board.runner.state_mut();
        if let Some(o) = state.objects.get_mut(&marwyn) {
            o.counters_mut(Reader::Outside)
                .insert(crate::types::counter::CounterType::Plus1Plus1, 6);
        }
        corpus::settle_layers(state);
    }
    corpus::attach_aura(board.runner.state_mut(), sword, marwyn);
    let cert = corpus::run_combo(board, |probe| {
        if let Some(tap_idx) =
            corpus::ability_index_where(probe.runner().state(), marwyn, corpus::is_mana_effect)
        {
            corpus::activate_and_resolve(probe, marwyn, tap_idx, None);
        }
        // No untap: Marwyn stays tapped, so this is not a repeatable loop.
    });
    assert!(
        cert.is_none(),
        "without the Sword untap, Marwyn stays tapped — no loop"
    );
}

// ===========================================================================
// Synthetic loop pipeline tests (no export): board-neutral pinger + negatives.
// ===========================================================================

/// Build a battlefield creature with a board-neutral repeatable activated
/// ability (no cost) that deals `amount` damage to any target. Each activation
/// returns the board to an identical configuration while pumping the damage axis.
fn pinger_scenario(amount: i32) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 40); // survive many pings without an SBA loss mid-test
    let ability = AbilityDefinition::new(
        // CR 602.1: an activated ability ("[cost]: [effect]"); a costless ability
        // is board-neutral, so repeating it is the simplest faithful net-progress
        // loop (each iteration is board-identical).
        AbilityKind::Activated,
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        },
    );
    let pinger = scenario
        .add_creature(P0, "Test Pinger", 1, 1)
        .with_ability_definition(ability)
        .id();
    (scenario, pinger)
}

/// Drive one full activation cycle of the pinger at the opponent through the real
/// pipeline: activate → select target (opponent) → resolve to stack-empty.
fn drive_one_ping(probe: &mut LoopProbe, pinger: ObjectId) {
    // CR 602.1 / CR 601.2: activate the (costless) ability — it goes on the stack.
    let activated = probe
        .act(GameAction::ActivateAbility {
            source_id: pinger,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate pinger");
    assert!(
        matches!(activated.waiting_for, WaitingFor::TargetSelection { .. }),
        "pinger must prompt for a target"
    );
    // CR 601.2c: target the opponent.
    probe
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target opponent");
    // CR 608: resolve by passing priority until the stack empties.
    for _ in 0..8 {
        if probe.runner().state().stack.is_empty() {
            break;
        }
        if probe.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
}

/// END-TO-END DRIVING TEST (the Heliod-shaped damage acceptance): a board-neutral
/// repeatable ping loop, driven through the real `apply()` pipeline via
/// [`LoopProbe`], is confirmed by [`detect_loop`] as a `LethalDamage` net-progress
/// loop whose unbounded axis is damage to the opponent.
///
/// DISCRIMINATION: this is the assertion that flips if the detector is reverted.
#[test]
fn drive_damage_loop_certificate() {
    let (scenario, pinger) = pinger_scenario(1);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
    }

    let mut probe = crate::analysis::LoopProbe::new(&mut runner);

    // WARMUP: drive one full ping cycle first to saturate per-turn bookkeeping so
    // two subsequent steady-state iterations differ only by the monotone resource.
    drive_one_ping(&mut probe, pinger);
    let _ = probe.iteration_delta(); // discard warmup; roll the boundary forward

    // STEADY ITERATION N: snapshot the loop point, drive one cycle, snapshot again.
    let cycle_start = probe.runner().state().clone();
    drive_one_ping(&mut probe, pinger);
    let delta = probe.iteration_delta();
    let cycle_end = probe.runner().state().clone();

    let cert = detect_loop(&cycle_start, &cycle_end, &delta, P0, true)
        .expect("board-identical +damage cycle must be confirmed as a net-progress loop");

    assert_eq!(cert.win_kind, Some(WinKind::LethalDamage));
    assert!(
        cert.covers(&[ResourceAxis::DamageDealt(P1)]),
        "the certificate must name unbounded damage to the opponent (got {:?})",
        cert.unbounded
    );
}

/// END-TO-END SOUNDNESS NEGATIVE: an action that changes the board (cast a
/// creature from hand) yields differing start/end states ⇒ no certificate.
#[test]
fn drive_board_change_is_not_a_loop() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_bolt_to_hand(P0); // a card that leaves hand on cast
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
    }
    let bolt_card = runner.state().objects[&bolt].card_id;

    let start = runner.state().clone();
    let mut probe = crate::analysis::LoopProbe::new(&mut runner);

    // Cast the bolt: it moves Hand -> Stack -> Graveyard, a genuine board change.
    probe
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id: bolt_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast bolt");
    probe
        .act(GameAction::SelectTargets {
            targets: vec![crate::types::ability::TargetRef::Player(P1)],
        })
        .expect("target opponent");
    for _ in 0..8 {
        if probe.runner().state().stack.is_empty() {
            break;
        }
        if probe.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
    let delta = probe.iteration_delta();
    let end = probe.runner().state().clone();

    // Even though damage advanced, the board changed (the bolt is now in the
    // graveyard, not the hand) — NOT a repeatable loop.
    assert!(
        detect_loop(&start, &end, &delta, P0, true).is_none(),
        "a cast that moves a card between zones is a board change, not a loop"
    );
}

/// END-TO-END SOUNDNESS NEGATIVE: an idle board with NO driven progress yields no
/// certificate. Revert-probe for the net-progress gate at the driven level.
#[test]
fn drive_idle_board_is_not_a_loop() {
    let (scenario, _pinger) = pinger_scenario(1);
    let mut runner = scenario.build();
    let start = runner.state().clone();
    let mut probe = crate::analysis::LoopProbe::new(&mut runner);
    // Drive nothing; close the iteration. State-readable delta is empty and no
    // events were fed.
    let delta = probe.iteration_delta();
    let end = probe.runner().state().clone();
    assert!(
        detect_loop(&start, &end, &delta, P0, true).is_none(),
        "an idle cycle with no progress is not a loop"
    );
}

// ===========================================================================
// PR-3 (Option C) live drain-cascade tests. These drive the REAL per-beat
// `apply(PassPriority)` reducer (not the offline `detect_loop` harness) so the
// reconcile-seam loop outcomes are exercised end-to-end. Each names its revert-fail line. Board install +
// cascade seeding + per-beat drive use the shared `corpus::` toolkit.
// ===========================================================================

/// C-L1: the loop detector wins idx 18 (Marauding Blight-Priest +
/// Bloodthirsty Conqueror) LIVE under the default per-beat `apply(PassPriority)`
/// drive. P1 starts at 200 life so a natural CR 704.5a death cannot be the cause;
/// the live `GameOver{Some(P0)}` fires early from the reconcile seam.
///
/// REVERT-FAIL (the named discriminators, each flips this assertion):
///  (a) remove the §3 block in `reconcile_terminal_result` ⇒ the cascade grinds,
///      no early `GameOver` ⇒ `expect` fails.
#[test]
fn drive_drain_idx18_wins_live() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent (CI / fresh checkout): skip, never fail spuriously
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    let (beat, winner) = corpus::first_gameover_beat(&trace)
        .expect("idx18 drain cascade must win LIVE via the reconcile seam");
    assert_eq!(
        winner, P0,
        "the single non-falling player (P0) must be the winner"
    );
    assert!(
        beat <= 12,
        "the live win must fire from the detector, not the ~400-beat 704.5a death; got beat {beat}"
    );
    assert!(
        trace.iter().all(|t| t.stack_len >= 1),
        "a self-refilling cascade keeps the stack non-empty at every beat"
    );
    // Drain direction: the victim P1 drained (and is well above 0 — the win is the
    // SHORTCUT, not a real CR 704.5a death), while the controller P0 gained.
    let last = trace.last().expect("at least one beat");
    assert!(
        last.min_opponent_life() > 100 && last.min_opponent_life() < 200,
        "P1 must have drained but still be at high life when shortcut-eliminated (got {})",
        last.min_opponent_life()
    );
    assert!(
        last.lives[0] >= 41,
        "controller P0 gained life across the cascade"
    );
}

/// C-L2 (a genuinely SECOND loop shape — idx 17, Sanguine Bond + Exquisite Blood,
/// the TARGETED `LoseLife` variant). The per-beat drive auto-resolves the "target
/// opponent loses that much life" trigger to the sole legal target (opponent P1)
/// with NO target-selection stop, so this targeted shape also wins live.
///
/// REVERT-FAIL: same as C-L1 — removing the §3 block drops the early `GameOver`.
#[test]
fn drive_drain_idx17_targeted_wins_live() {
    let Some(mut board) = corpus::build_drain_board(card_db(), row_cards(SANGUINE_EXQUISITE), 200)
    else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    // The targeted trigger auto-resolves: no target window appears at any beat.
    assert!(
        trace.iter().all(|t| !matches!(
            t.wf,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        )),
        "idx17's targeted trigger must auto-resolve (no target-selection stop) under the per-beat drive"
    );
    let (beat, winner) = corpus::first_gameover_beat(&trace)
        .expect("idx17 targeted drain cascade must win LIVE (auto-resolved target)");
    assert_eq!(winner, P0);
    assert!(
        beat <= 12,
        "live win from the detector, not the 704.5a death; got beat {beat}"
    );
    // P1 (the targeted opponent) is the faller — the auto-resolved target is correct.
    assert!(
        board.runner.state().players[1].life < 200,
        "the auto-resolved target must be the opponent P1 (its life drained)"
    );
}

/// Issue #4787: Bloodthirsty Conqueror + Enduring Tenacity is the reported
/// targeted drain/refill loop. It is structurally close to idx17 (Sanguine Bond +
/// Exquisite Blood), but the report names this concrete card pair, so keep a
/// direct live witness pinned to the actual parsed cards.
#[test]
fn drive_bloodthirsty_conqueror_enduring_tenacity_wins_live() {
    let Some(mut board) = corpus::build_drain_board(
        card_db(),
        &["Bloodthirsty Conqueror", "Enduring Tenacity"],
        200,
    ) else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    assert!(
        trace.iter().all(|t| !matches!(
            t.wf,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        )),
        "Enduring Tenacity's targeted trigger must auto-resolve to the sole opponent"
    );
    let (beat, winner) = corpus::first_gameover_beat(&trace)
        .expect("Bloodthirsty Conqueror + Enduring Tenacity must win LIVE via the reconcile seam");
    assert_eq!(
        winner, P0,
        "the single non-falling player (P0) must be the winner"
    );
    assert!(
        beat <= 12,
        "the live win must fire from the detector, not the natural 704.5a death; got beat {beat}"
    );
}

/// C-L1-probe — Defect-2 BOUNDED-TERMINATION regression guard. At the live drive's
/// RESOLVING `Priority{non-active}` window (stack≠∅, BEFORE any `GameOver`), call
/// `legal_actions` directly. The legality
/// probe clones-and-applies `PassPriority`, which resolves the top and re-enters
/// `reconcile_terminal_result` §3 — the seam the Defect-2 recursion concern is about.
/// This asserts the call TERMINATES with a bounded, non-empty action list.
#[test]
fn drive_drain_idx18_legal_actions_terminates_bounded() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    // Drive to the RESOLVING priority window — `Priority{non-active}` (the last passer),
    // where the NEXT all-pass resolves the top.
    let active = board.runner.state().active_player;
    let mut reached = false;
    for _ in 0..40 {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
        if board.runner.act(GameAction::PassPriority).is_err() {
            break;
        }
        let s = board.runner.state();
        if !s.stack.is_empty()
            && matches!(s.waiting_for, WaitingFor::Priority { player } if player != active)
        {
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "must reach a RESOLVING priority window before GameOver"
    );
    // The decisive call: with the guard, this terminates and returns a bounded list.
    // Without the guard it would stack-overflow (SIGABRT) and the test could not pass.
    let actions = crate::ai_support::legal_actions(board.runner.state());
    assert!(
        !actions.is_empty(),
        "legal_actions must return a bounded, non-empty action list (no recursion)"
    );
    // The immutable probe must not have ended the live game.
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ),
        "legal_actions takes &state — it must not mutate the live game to GameOver"
    );
}

/// Install a board-neutral artifact on `player` with a costless "draw 1" activated
/// ability — a meaningful (loop-ending) priority action.
fn add_meaningful_action_artifact(state: &mut GameState, player: PlayerId) -> ObjectId {
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;
    let id = crate::game::zones::create_object(
        state,
        CardId(state.next_object_id),
        player,
        "Loop-Ending Artifact".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).expect("just created");
    obj.card_types.core_types.push(CoreType::Artifact);
    obj.summoning_sick = false;
    std::sync::Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    ));
    id
}

/// C-neg-A (+ the live face of the all-players §9 probe): a victim that holds a
/// MEANINGFUL loop-ending action is NEVER shortcut-eliminated. The victim P1 holds
/// a costless "draw 1" ability, so `no_living_player_has_meaningful_priority_action`
/// finds the out ⇒ the §3 shortcut is refused and no early `GameOver` fires.
///
/// REVERT-FAIL:
///  - remove the §9 gate call at the §3 site ⇒ `GameOver{Some(P0)}` fires while P1
///    had an out (unsound) — this assertion (`no early GameOver`) flips.
///  - swap §9 for the current-holder-only probe ⇒ it misses P1's masked out and the
///    shortcut wrongly fires.
#[test]
fn drive_drain_idx18_victim_with_out_is_not_eliminated() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    add_meaningful_action_artifact(board.runner.state_mut(), P1);
    corpus::settle_layers(board.runner.state_mut());
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    assert!(
        corpus::first_gameover_beat(&trace).is_none(),
        "P1 holds a loop-ending action — the §9 gate must refuse the shortcut (no GameOver)"
    );
}

/// G2 non-regression + driver-equivalence: idx18 (Marauding Blight-Priest + Bloodthirsty
/// Conqueror) is the SINGLE-trigger drain path — only Blight-Priest triggers on life
/// gain, so no simultaneous-trigger group and no `OrderTriggers` window ever forms.
/// Driving it through the new trigger-ordering driver must therefore behave exactly like
/// `drive_pass_priority`: ZERO OrderTriggers beats, and it still wins LIVE.
#[test]
fn drive_drain_idx18_single_trigger_has_no_order_beat() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_with_trigger_ordering(&mut board, 40);
    assert!(
        trace
            .iter()
            .all(|t| !matches!(t.wf, WaitingFor::OrderTriggers { .. })),
        "idx18 is single-trigger — no OrderTriggers window must ever form"
    );
    let (_, winner) = corpus::first_gameover_beat(&trace)
        .expect("idx18 still wins LIVE under the trigger-ordering driver (single-trigger path)");
    assert_eq!(winner, P0);
}

/// G2 false-positive control: the SAME two distinguishable drainers WITHOUT the refiller
/// (drop Bloodthirsty Conqueror). The seed life-gain still fires both drainers → a real
/// OrderTriggers beat occurs — but with no refill the cascade is FINITE (P1 loses a
/// couple of life from 200 and stops). The detector must NOT manufacture a false
/// loop: no `GameOver` fires within the window.
#[test]
fn drive_multi_trigger_no_refiller_is_finite() {
    const FIXTURE_NO_REFILL: &[&str] = &["Marauding Blight-Priest", "Vito, Thorn of the Dusk Rose"];
    let Some(mut board) = corpus::build_drain_board(card_db(), FIXTURE_NO_REFILL, 200) else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_with_trigger_ordering(&mut board, 60);
    // Reach-guard: the OrderTriggers window still forms (both drainers fire off the seed
    // gain) — so the finite-ness assertion below is exercised past the OrderTriggers beat,
    // not vacuous on a board that never triggered.
    assert!(
        trace
            .iter()
            .any(|t| matches!(t.wf, WaitingFor::OrderTriggers { .. })),
        "both drainers must fire off the seed gain, forcing an OrderTriggers beat"
    );
    assert!(
        corpus::first_gameover_beat(&trace).is_none(),
        "with no refiller the cascade is finite — the detector must not manufacture \
         a false loop/GameOver"
    );
}

// ===========================================================================
// Combo-detector OPT-IN gate (PR #4603): `GameState::loop_detection`.
// The live detector (reconcile-seam shortcut + `∞` producer) is gated behind a
// user-controllable toggle, default OFF. These tests pin the gate end-to-end on the
// SAME idx18 drain loop the tests above drive: ON wins + marks `∞`; OFF restores
// exact pre-detector behavior (no shortcut, no `∞`).
// ===========================================================================

/// PR6-GATE-1 (LIVE PRODUCER): with the detector ON, the idx18 drain loop both wins
/// LIVE (CR 704.5a via the §3 shortcut) AND marks `GameState::unbounded_resources`
/// for the winner, so `derive_views` projects ≥1 `∞` HUD row. This is the maintainer's
/// requested live producer — before this fix the only writer of `unbounded_resources`
/// was the debug `SetInfiniteMana` toggle.
///
/// REVERT-FAIL: delete the `mark_unbounded_loop(winner, …)` call at the §3 site ⇒
/// `unbounded_resources` stays empty ⇒ both the map and the `∞`-row assertions flip.
#[test]
fn pr6_gate_on_drain_marks_unbounded_resources() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    // build_drain_board opts the detector ON; assert that precondition explicitly so
    // a future change to the harness default cannot silently make this test vacuous.
    assert!(
        board.runner.state().loop_detection.samples(),
        "the live-detector harness must run with loop_detection ON"
    );
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    let (_, winner) = corpus::first_gameover_beat(&trace)
        .expect("idx18 must win LIVE with the detector ON (§3 shortcut)");
    assert_eq!(winner, P0, "the non-falling player wins");

    let state = board.runner.state();
    // The live producer recorded the confirmed loop's unbounded axes for the winner.
    let winner_axes = state
        .unbounded_resources
        .get(&winner)
        .expect("the live producer must mark unbounded_resources for the winning controller");
    assert!(
        !winner_axes.is_empty(),
        "the producer must name ≥1 unbounded axis for the confirmed drain loop"
    );
    // The `∞` HUD projection sees it: derive_views emits ≥1 row attributed to the winner.
    let views = derive_views(state, None);
    assert!(
        views
            .unbounded_resources
            .iter()
            .any(|row| row.player == winner),
        "derive_views must project an ∞ row for the winner (got {:?})",
        views.unbounded_resources
    );
}

/// PR6-GATE-2 (OFF == PRE-FEATURE + PERF GATE): the SAME idx18 drain loop with the
/// detector OFF must behave exactly as it did before the combo-detector existed —
/// (a) NO early `GameOver` (the natural ~400-beat CR 704.5a death is far outside the
/// 40-beat window), and (b) NO `∞` marked. The reconcile gate is pinned by PR6-GATE-3
/// below.
#[test]
fn pr6_gate_off_drain_is_pre_feature() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    // Opt the detector OFF (the engine default; build_drain_board flips it ON).
    board.runner.state_mut().loop_detection = LoopDetectionMode::Off;
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    assert!(
        corpus::first_gameover_beat(&trace).is_none(),
        "with the detector OFF the loop must NOT be shortcut to a win (pre-feature behavior)"
    );
    assert!(
        board.runner.state().unbounded_resources.is_empty(),
        "OFF must never mark ∞ (the detector producer is gated; the debug toggle is untouched)"
    );
}

/// PR6-GATE-3 (SHORTCUT GUARD, flag A/B from an identical pre-state): drive the idx18
/// loop ON until the exact pre-win state, then re-apply the SINGLE winning beat twice
/// from clones that differ ONLY in `loop_detection`: ON ends the game, OFF does not.
///
/// REVERT-FAIL: remove the `state.loop_detection.samples()` conjunct at the reconcile
/// gate ⇒ the OFF probe also ends the game ⇒ the `OFF must not GameOver` flips.
#[test]
fn pr6_gate_shortcut_guard_isolated_by_flag() {
    let Some(mut board) =
        corpus::build_drain_board(card_db(), row_cards(BLIGHT_PRIEST_CONQUEROR), 200)
    else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    // Capture the state from the beat immediately BEFORE the ON drive's GameOver — the
    // exact state whose next `PassPriority` fires the shortcut.
    let mut pre_win: Option<GameState> = None;
    for _ in 0..40 {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
        let snapshot = board.runner.state().clone();
        if board.runner.act(GameAction::PassPriority).is_err() {
            break;
        }
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            pre_win = Some(snapshot);
            break;
        }
    }
    let pre = pre_win.expect("idx18 ON must reach a §3-shortcut GameOver within 40 beats");
    assert!(
        pre.loop_detection.samples(),
        "the captured pre-win state must carry the detector ON"
    );

    // ON probe: re-applying the winning beat from a clone ends the game (deterministic).
    let on_res = GameRunner::from_state(pre.clone())
        .act(GameAction::PassPriority)
        .expect("re-applying the winning beat must dispatch");
    assert!(
        matches!(on_res.waiting_for, WaitingFor::GameOver { winner: Some(_) }),
        "with loop_detection ON, the captured beat shortcuts the loop to a win"
    );

    // OFF probe: same pre-state, only the flag flipped (set directly on the clone so
    // the recorded play is RETAINED — this isolates the flag gate).
    let mut off_state = pre;
    off_state.loop_detection = LoopDetectionMode::Off;
    let off_res = GameRunner::from_state(off_state)
        .act(GameAction::PassPriority)
        .expect("re-applying the winning beat must dispatch");
    assert!(
        !matches!(off_res.waiting_for, WaitingFor::GameOver { .. }),
        "with loop_detection OFF, the SAME beat must NOT shortcut the game — only the flag \
         gate differs between the two probes"
    );
}

/// PR6-GATE-4 (CONFIG PROVENANCE + IMMUTABILITY): the combo-detector opt-in is a
/// match-creation setting on `MatchConfig`, projected onto the runtime
/// `GameState::loop_detection` flag by `set_match_config`, and IMMUTABLE during play.
/// The mid-game `SetLoopDetection` action was REMOVED as a security fix — previously
/// any networked seat could flip the whole table's game-ending detector mid-match
/// (PR #4603 review). There is now no `GameAction` that mutates the flag.
///
/// REVERT-FAIL: delete the `self.loop_detection = config.loop_detection` line in
/// `GameState::set_match_config` ⇒ the ON-projection assertion flips (the detector can
/// never be enabled), proving the projection is the sole provenance.
#[test]
fn pr6_gate_config_provenance_and_immutability() {
    let mut state = GameScenario::new().build().state().clone();

    // Default config leaves the detector OFF (pre-feature; opt-in invariant #4603).
    state.set_match_config(MatchConfig::default());
    assert_eq!(
        state.loop_detection,
        LoopDetectionMode::Off,
        "default MatchConfig must leave the detector OFF"
    );

    // Opting in via config projects ON onto the runtime gate.
    state.set_match_config(MatchConfig {
        loop_detection: LoopDetectionMode::Interactive,
        ..MatchConfig::default()
    });
    assert!(
        state.loop_detection.samples(),
        "set_match_config must project MatchConfig.loop_detection onto the runtime flag"
    );

    // Immutability: no `GameAction` mutates the flag, so driving a beat leaves it at
    // the value set at creation. (PassPriority may be a no-op/illegal from this state;
    // either way the flag must be invariant.)
    let before = state.loop_detection;
    let mut runner = GameRunner::from_state(state);
    let _ = runner.act(GameAction::PassPriority);
    assert_eq!(
        runner.state().loop_detection,
        before,
        "loop_detection is immutable during play (set only at creation by set_match_config)"
    );
}

/// PR6-GATE-5 (LOOP-EQUALITY EXCLUSION): `loop_detection` is control state, excluded
/// from `impl PartialEq for GameState` (and therefore from `loop_states_equal`), like
/// `unbounded_resources`. Two states identical except for the flag must compare EQUAL,
/// or CR 733.2a loop detection / AI-search dedup would see spurious differences.
///
/// REVERT-FAIL: add `&& self.loop_detection == other.loop_detection` to the manual
/// `PartialEq` ⇒ `a == b` becomes false ⇒ both assertions flip.
#[test]
fn pr6_gate_loop_detection_excluded_from_equality() {
    let base = GameScenario::new().build().state().clone();
    let mut a = base.clone();
    let mut b = base;
    a.loop_detection = LoopDetectionMode::Interactive;
    b.loop_detection = LoopDetectionMode::Off;
    assert_ne!(
        a.loop_detection, b.loop_detection,
        "fixture must actually differ in loop_detection"
    );
    assert_eq!(
        a, b,
        "manual PartialEq must EXCLUDE loop_detection (control state)"
    );
    assert!(
        crate::types::game_state::loop_states_equal(&a, &b),
        "CR 733.2a loop_states_equal must EXCLUDE loop_detection"
    );
}

/// PR6-GATE-6 (SERDE BACK-COMPAT): a serialized `GameState` predating this field must
/// deserialize with `loop_detection == Off` (the `#[serde(default)]`), so existing
/// wire/saved states load as pre-feature. Non-vacuous: dropping `#[serde(default)]`
/// makes the deserialize fail.
#[test]
fn pr6_gate_loop_detection_serde_defaults_off() {
    let state = GameScenario::new().build().state().clone();
    let mut json = serde_json::to_value(&state).expect("serialize");
    // Simulate a pre-field wire state by removing the key.
    json.as_object_mut()
        .expect("state serializes as an object")
        .remove("loop_detection");
    let restored: GameState = serde_json::from_value(json).expect("deserialize without the field");
    assert_eq!(
        restored.loop_detection,
        LoopDetectionMode::Off,
        "a state without `loop_detection` must default to Off (pre-feature)"
    );
}

/// MP-B (CR 104.2a last-standing): a 4-player table where P0 runs an UNTARGETED
/// "whenever you gain life, each opponent loses life" drain (Marauding Blight-Priest +
/// Bloodthirsty Conqueror), all three opponents at 1 life. One drain cycle takes all
/// three to 0; the CR 704.5a state-based actions eliminate them in ONE simultaneous
/// batch and CR 104.2a leaves P0 the sole survivor → `GameOver { winner: Some(P0) }`.
/// This is the NATURAL win (real SBA deaths), not a loop shortcut.
///
/// DISCRIMINATION (the audit's revert-probe, run inline): swapping to a TARGETED
/// "target opponent loses life" drain (Sanguine Bond) drains only ONE chosen opponent
/// per cycle, so it cannot eliminate all three at once — it stops for an opponent
/// choice and never reaches a GameOver. If the untargeted assertion were vacuous, this
/// contrast (same life totals, different drain shape) would not diverge.
#[test]
fn mp_each_opponent_drain_natural_win_continues_to_sole_survivor() {
    let db = card_db();
    let Some(mut board) = corpus::build_drain_board_n(
        db,
        &["Marauding Blight-Priest", "Bloodthirsty Conqueror"],
        4,
        &[1, 1, 1],
        40,
    ) else {
        return; // export absent (CI / fresh checkout): skip, never fail spuriously
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 40);
    let (_, winner) = corpus::first_gameover_beat(&trace)
        .expect("untargeted each-opponent drain must eliminate every opponent → a winner");
    assert_eq!(winner, P0, "the sole surviving player P0 wins (CR 104.2a)");
    let eliminated: Vec<bool> = board
        .runner
        .state()
        .players
        .iter()
        .map(|p| p.is_eliminated)
        .collect();
    assert_eq!(
        eliminated,
        vec![false, true, true, true],
        "all three opponents eliminated in one simultaneous SBA batch; P0 survives"
    );

    // DISCRIMINATION: a targeted single-opponent drain at the same life totals cannot
    // auto-eliminate the whole table — it stops for an opponent choice, no auto-win.
    let Some(mut targeted) =
        corpus::build_drain_board_n(db, &["Sanguine Bond", "Exquisite Blood"], 4, &[1, 1, 1], 40)
    else {
        return;
    };
    corpus::seed_lifegain_cascade(&mut targeted);
    let ttrace = corpus::drive_pass_priority(&mut targeted, 40);
    assert!(
        corpus::first_gameover_beat(&ttrace).is_none(),
        "a targeted single-opponent drain cannot auto-eliminate all opponents — no auto-win"
    );
}

/// MP-D (CR 601/608 targeted resolution): a 4-player table where P0 runs a TARGETED
/// "whenever you gain life, target opponent loses that much life" drain (Sanguine Bond +
/// Exquisite Blood) with THREE legal opponents. `auto_select_targets` refuses to choose
/// among 2+ legal targets, so the trigger STOPS at a target-selection window — it never
/// silently auto-resolves into a game-ending drain.
///
/// DISCRIMINATION: the SAME cards with a SINGLE legal opponent (2-player) auto-resolve
/// to the sole target with no selection window. So the stop is caused by 2+ legal
/// opponents, not by the card — proving the assertion is not vacuous.
#[test]
fn mp_targeted_drain_stops_for_opponent_choice() {
    let db = card_db();
    let Some(mut board) = corpus::build_drain_board_n(
        db,
        &["Sanguine Bond", "Exquisite Blood"],
        4,
        &[20, 20, 20],
        40,
    ) else {
        return; // export absent: skip
    };
    corpus::seed_lifegain_cascade(&mut board);
    let trace = corpus::drive_pass_priority(&mut board, 30);
    assert!(
        corpus::first_gameover_beat(&trace).is_none(),
        "a targeted drain with 3 legal opponents must not auto-resolve to a GameOver"
    );
    let last = trace.last().expect("at least one beat");
    match &last.wf {
        WaitingFor::TriggerTargetSelection { target_slots, .. } => {
            assert_eq!(
                target_slots[0].legal_targets.len(),
                3,
                "all three opponents are legal targets (got {:?})",
                target_slots[0].legal_targets
            );
        }
        other => panic!("expected a target-selection stop, got {other:?}"),
    }

    // DISCRIMINATION: with a SINGLE legal opponent (2-player), the trigger auto-resolves
    // to the sole target — no selection window ever appears.
    let Some(mut duel) =
        corpus::build_drain_board_n(db, &["Sanguine Bond", "Exquisite Blood"], 2, &[20], 40)
    else {
        return;
    };
    corpus::seed_lifegain_cascade(&mut duel);
    let dtrace = corpus::drive_pass_priority(&mut duel, 30);
    assert!(
        dtrace
            .iter()
            .all(|t| !matches!(t.wf, WaitingFor::TriggerTargetSelection { .. })),
        "with a single legal opponent the targeted drain auto-resolves — no selection stop"
    );
}

/// MP-A (CR 104.4b mandatory DRAW): the live mandatory-loop draw gate fires
/// `GameOver { winner: None }` when a mandatory iteration repeats a prior NORMALIZED
/// state — a cycle that made NO net progress. That decision hinges on the exact
/// predicate `loop_states_equal(normalize_for_loop(a), normalize_for_loop(b))` (the
/// engine `apply`-loop CR 104.4b block). At a 4-player (Commander, no range-of-influence)
/// table a true net-ZERO unbreakable loop is a WHOLE-GAME DRAW — never a single winner:
/// every seat is alive and no resource changed, so the repeat must compare EQUAL (→ the
/// gate draws) AND no faller can be named (→ not a win). The complementary net-PROGRESS
/// cycle (one opponent's life fell) must NOT compare equal (→ the gate does not fire and
/// the game continues — no wrongful draw of a still-advancing loop).
///
/// Scope: this asserts the draw gate's equality predicate and `live_mandatory_loop_winner`'s
/// `None` at four players. A full live auto-resolve of a net-zero loop to
/// `GameOver{winner:None}` needs a specific net-zero mandatory combo, which the
/// committed card fixture does not contain (every corpus loop is net-progress).
///
/// REVERT-FAIL: the net-progress half — were `loop_states_equal` to ignore life totals,
/// the faller state would compare EQUAL and a still-progressing loop would wrongly draw;
/// the `assert!(!loop_states_equal(...))` flips.
#[test]
fn mp_unbreakable_net_zero_mandatory_loop_whole_game_draw() {
    let base = GameState::new(crate::types::format::FormatConfig::standard(), 4, 7);
    assert_eq!(
        base.players.iter().filter(|p| !p.is_eliminated).count(),
        4,
        "fixture sanity: four living players (no range-of-influence)"
    );

    // NET-ZERO repeat ⇒ byte-identical normalized state ⇒ the CR 104.4b gate draws.
    assert!(
        crate::types::game_state::loop_states_equal(
            &base.normalize_for_loop(),
            &base.normalize_for_loop(),
        ),
        "a net-zero 4-player repeat must compare EQUAL — the gate then draws (winner:None)"
    );
    // A net-zero cycle has no life faller ⇒ no player is named a winner (it is a draw).
    let zero = crate::analysis::resource::ResourceVector::default();
    assert_eq!(
        crate::analysis::loop_check::live_mandatory_loop_winner(&base, &base, &zero),
        None,
        "a net-zero loop is a draw, never a single winner — no faller to lose"
    );

    // NET-PROGRESS contrast (the revert-probe): one opponent's life fell, so the cycle
    // did NOT return to the same state — the equality is FALSE and the draw gate must
    // not fire.
    let mut progressed = base.clone();
    progressed.players[1].life -= 1;
    assert!(
        !crate::types::game_state::loop_states_equal(
            &base.normalize_for_loop(),
            &progressed.normalize_for_loop(),
        ),
        "a net-progress repeat (an opponent's life fell) must NOT compare equal — \
         the draw gate must not fire on a still-advancing loop"
    );
}

/// CR 500.7 + CR 514.1 + CR 733.2a: the Time Sieve row's carried extra-turn span is first offered
/// at the first extra turn's precombat main, over a 23-card library; each repetition draws one
/// card and its cleanup discard is answered, so the library bounds the count: 23.
#[test]
fn the_time_sieve_rows_carried_span_is_offered_its_library_term() {
    use crate::analysis::decision_template::IterationCount;
    use crate::game::play_trace::{play_trace_view, SpanSource};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::zones::Zone;
    let db = card_db();
    let sieve_row = row_idx("Time Sieve + Thopter Assembly");
    assert!(matches!(
        corpus::drive_row(db, sieve_row).status,
        corpus::RowStatus::Confirmed {
            win_kind: WinKind::Advantage,
            ..
        }
    ));

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..25 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    scenario.with_library_top(P1, &["Island"; 25]);
    let sieve = scenario.add_real_card(P0, "Time Sieve", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let assembly = scenario.add_real_card(P0, "Thopter Assembly", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let start = runner.state().turn_number;
    while corpus::offered_or_over(runner.state()).is_none()
        && runner.state().turn_number <= start + 6
    {
        let state = runner.state();
        let priority = matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
            && state.stack.is_empty();
        let main = priority && state.active_player == P0 && state.phase == Phase::PreCombatMain;
        let untapped_islands = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Island" && !state.objects[id].tapped)
            .count();
        let thopters = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].is_token)
            .count();
        let action = match &state.waiting_for {
            _ if main && state.players[0].hand.contains(&assembly) && untapped_islands >= 6 => {
                GameAction::CastSpell {
                    object_id: assembly,
                    card_id: state.objects[&assembly].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::default(),
                }
            }
            _ if main && thopters >= 5 && !state.objects[&sieve].tapped => {
                GameAction::ActivateAbility {
                    source_id: sieve,
                    ability_index: state.objects[&sieve]
                        .abilities
                        .iter()
                        .position(|a| !crate::game::mana_abilities::is_mana_ability(a))
                        .expect("the Sieve's ability"),
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                cards: choices
                    .iter()
                    .copied()
                    .filter(|id| state.objects[id].is_token)
                    .take(*count)
                    .collect(),
            },
            WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                cards: cards.iter().copied().take(*count).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("the Sieve drive's action");
    }
    let state = runner.state();
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer by turn {}", state.turn_number);
    };
    assert_eq!(
        (state.turn_number, state.phase, &schema.iteration_count),
        (start + 3, Phase::PreCombatMain, &IterationCount::Fixed(23))
    );
    assert_eq!(state.players[0].library.len(), 23);
    assert!(
        play_trace_view(state)
            .and_then(|view| view.offered)
            .is_some_and(|span| matches!(span.source, SpanSource::Carried(_))),
        "the offered span is the carried one"
    );
}

/// CR 733.1b: Triskelion's second undying return names its activations from the first one since
/// the return before, ahead of the last activation's span, and that whole cycle is the offer; its
/// first return names only the last activation's span.
#[test]
fn a_restored_node_is_named_from_its_first_play_since_it_was_last_restored() {
    use crate::game::play_trace::{play_trace_view, NamingCause};
    let (reading, state) = corpus::mikaeus_triskelion_board(card_db())
        .expect("the Mikaeus board")
        .played_to();
    let view = play_trace_view(&state).expect("the window's trace");
    let restored: Vec<_> = view
        .named
        .iter()
        .filter(|span| span.cause == NamingCause::Restored)
        .collect();
    let mut returns: Vec<usize> = restored.iter().map(|span| span.end).collect();
    returns.dedup();
    assert!(returns.len() >= 2, "two returns reached: {restored:?}");
    let starts = |end: usize| -> Vec<usize> {
        restored
            .iter()
            .filter(|span| span.end == end)
            .map(|span| span.start)
            .collect()
    };
    assert_eq!(starts(returns[0]).len(), 1, "{restored:?}");
    let second = starts(returns[1]);
    assert!(
        second.len() == 2 && second[0] < second[1],
        "the whole cycle, then its last activation: {restored:?}"
    );
    assert_eq!(
        view.offered.map(|span| (span.start, span.end)),
        Some((second[0], returns[1]))
    );
    assert!(matches!(reading, Ok(corpus::Driven::Offered { .. })));
}

/// CR 701.17a + CR 603.2: on Emiel the Blessed + Su-Chi + Kiki-Jiki, Mirror Breaker + Altar of
/// Dementia's board with P1's library of Grizzly Bears, Altar of Dementia's mill is offered with
/// P1's library; beside Sidisi, Brood Tyrant ("Whenever one or more creature cards are put into
/// your graveyard from your library, create a 2/2 black Zombie creature token."), which reads each
/// mill, no offer carries P1's library.
#[test]
fn a_mill_an_observer_reads_is_not_offered_with_its_library() {
    let db = card_db();
    let library_offered = |reading: &Result<corpus::Driven, corpus::DriveFailure>| match reading {
        Ok(corpus::Driven::Offered { certificate, .. }) => certificate
            .unbounded
            .contains(&ResourceAxis::LibraryDelta(P1)),
        other => panic!("the drive ends offered: {other:?}"),
    };
    let (bare, _) = corpus::emiel_kiki_dementia_board(db, "Grizzly Bears", &[])
        .expect(
            "Emiel the Blessed + Su-Chi + Kiki-Jiki, Mirror Breaker + Altar of Dementia's board",
        )
        .played_to();
    assert!(library_offered(&bare), "{bare:?}");

    let (watched, state) =
        corpus::emiel_kiki_dementia_board(db, "Grizzly Bears", &["Sidisi, Brood Tyrant"])
            .expect("Emiel the Blessed + Su-Chi + Kiki-Jiki, Mirror Breaker + Altar of Dementia's board beside Sidisi")
            .played_to();
    assert!(
        state
            .battlefield
            .iter()
            .any(|id| state.objects[id].controller == P1 && state.objects[id].is_token),
        "reach: Sidisi made a Zombie"
    );
    assert!(!library_offered(&watched), "{watched:?}");
}

/// CR 603.3b: under Vedalken Orrery + Omniscience, Shrieking Drake recast over one Soul's
/// Attendant's trigger puts its own trigger and a second Attendant trigger on the stack in one
/// batch, apart from the first Attendant trigger, put on the stack before a player received
/// priority.
#[test]
fn triggers_put_on_the_stack_together_share_a_placement_apart_from_an_earlier_one() {
    use crate::types::game_state::StackEntryKind;
    let state = corpus::drake_attendants_board(card_db(), 1)
        .expect("Vedalken Orrery + Omniscience + Soul's Attendant + Shrieking Drake's board")
        .played_until(|s| s.stack.len() == 3);
    let names: Vec<&str> = state
        .stack
        .iter()
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { source_name, .. } => source_name.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(
        names,
        ["Soul's Attendant", "Soul's Attendant", "Shrieking Drake"],
        "reach"
    );
    let placed: Vec<_> = state
        .stack
        .iter()
        .map(|entry| state.trigger_placements.of(entry.id))
        .collect();
    assert!(placed.iter().all(Option::is_some), "{placed:?}");
    assert_eq!(
        placed[1], placed[2],
        "the second Attendant and Drake's trigger"
    );
    assert_ne!(placed[0], placed[1], "the first and second Attendant");
}

/// CR 603.3b + CR 117.3c: Young Pyromancer's "Whenever you cast an instant or sorcery spell,
/// create a 1/1 red Elemental creature token" triggers from two Lightning Bolts cast while P0
/// holds priority go on the stack in separate batches.
#[test]
fn triggers_from_casts_at_one_held_priority_are_placed_apart() {
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::game_state::StackEntryKind;
    use crate::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Young Pyromancer", Zone::Battlefield, db);
    let bolts = [(); 2].map(|()| scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db));
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let mut first = runner.cast(bolts[0]).target_player(P1).commit();
    let second = first.cast(bolts[1]).target_player(P1).commit();
    let state = second.state();
    let names: Vec<&str> = state
        .stack
        .iter()
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { source_name, .. } => source_name.as_str(),
            _ => state.objects[&entry.id].name.as_str(),
        })
        .collect();
    assert_eq!(
        names,
        [
            "Lightning Bolt",
            "Young Pyromancer",
            "Lightning Bolt",
            "Young Pyromancer"
        ],
        "reach"
    );
    let placed = [1, 3].map(|at| state.trigger_placements.of(state.stack[at].id));
    assert!(placed.iter().all(Option::is_some), "{placed:?}");
    assert_ne!(placed[0], placed[1], "the two Young Pyromancer triggers");
}

/// Shrieking Drake's loop under Vedalken Orrery + Omniscience with `attendants` Soul's Attendants,
/// played to its offer.
fn drake_offer(attendants: usize) -> Box<LoopCertificate> {
    let (reading, _) = corpus::drake_attendants_board(card_db(), attendants)
        .expect("Vedalken Orrery + Omniscience + Soul's Attendant + Shrieking Drake's board")
        .played_to();
    let Ok(corpus::Driven::Offered { certificate, .. }) = reading else {
        panic!("{attendants} Soul's Attendants offered: {reading:?}");
    };
    certificate
}

/// P0's life change over one repetition of `certificate`'s period.
fn life_per_repetition(certificate: &LoopCertificate) -> Option<i64> {
    certificate
        .per_cycle
        .as_ref()
        .and_then(|signature| signature.period.delta.life.get(&P0).copied())
}

/// CR 603.3b + CR 733.2a: two Soul's Attendants' triggers put on the stack together by each
/// Shrieking Drake entry are one point of the repetition, so the loop is offered with both
/// resolving inside it.
#[test]
fn co_stacked_attendant_triggers_are_one_point_of_the_offered_repetition() {
    let certificate = drake_offer(2);
    assert!(
        certificate.unbounded.contains(&ResourceAxis::Life(P0)),
        "{certificate:?}"
    );
    assert_eq!(
        life_per_repetition(&certificate),
        Some(2),
        "{certificate:?}"
    );
}

/// CR 603.3b + CR 733.2a: one Soul's Attendant's triggers, put on the stack at separate
/// priorities, keep the repetition's boundary between them, so the loop is offered with life and
/// casts unbounded, gaining 1 life a repetition.
#[test]
fn separately_placed_attendant_triggers_keep_the_offered_repetition() {
    let certificate = drake_offer(1);
    for axis in [ResourceAxis::Life(P0), ResourceAxis::Casts] {
        assert!(certificate.unbounded.contains(&axis), "{certificate:?}");
    }
    assert_eq!(
        life_per_repetition(&certificate),
        Some(1),
        "{certificate:?}"
    );
}

/// CR 701.54a + CR 733.2a: Boromir, Warden of the Tower's loop under Ratadrabik of Urborg tempts P0
/// once a repetition and nothing runs out. Beside Nazgûl ("Whenever the Ring tempts you, put a
/// +1/+1 counter on each Wraith you control.") it is offered at the cap and its take is applied.
/// Beside Faramir, Field Commander ("Whenever the Ring tempts you, if you chose a creature other
/// than Faramir as your Ring-bearer, create a 1/1 white Human Soldier creature token.") Boromir's
/// "Creatures you control gain indestructible until end of turn." starts one effect more each time,
/// so a take would perform every repetition and the loop is refused, an engine limit, unless Blood
/// Artist ("target player loses 1 life") ends it at P1's life.
#[test]
fn a_payoff_that_watches_the_ring_is_offered_only_where_its_take_is_applied() {
    use crate::analysis::corpus::ResourceFamily;
    use crate::analysis::resource::ObjectGrowthVerdict;
    use crate::analysis::IterationCount;
    use crate::game::engine::MAX_SHORTCUT_CYCLES;
    use crate::game::perf_counters::period_batch_counters;
    use crate::game::period_confirm::OfferRefusal;
    /// P0's temptations, and the +1/+1 counters and Human Soldiers they made.
    fn progress(state: &GameState) -> (u32, usize) {
        let made = state
            .battlefield
            .iter()
            .map(|id| &state.objects[id])
            .map(|object| match object.name.as_str() {
                "Nazgûl" => object.counters(Reader::Outside).values().sum::<u32>() as usize,
                "Human Soldier" => 1,
                _ => 0,
            })
            .sum();
        (state.ring_tempt_count.get(&P0).copied().unwrap_or(0), made)
    }
    let board = |payoffs: &[&'static str]| {
        corpus::ratadrabik_boromir_board(card_db(), payoffs)
            .expect("Ratadrabik of Urborg + Boromir, Warden of the Tower's board")
    };
    let (reading, offer) = board(&["Nazgûl"]).played_to();
    let Ok(corpus::Driven::Offered { certificate, count }) = reading else {
        panic!("{reading:?}");
    };
    assert_eq!(count, IterationCount::Fixed(MAX_SHORTCUT_CYCLES));
    assert_combo(ResourceFamily::Counters, WinKind::Advantage, &certificate);
    let before = period_batch_counters();
    let taken = taken_from(&offer, MAX_SHORTCUT_CYCLES);
    let batch = period_batch_counters().since(before);
    assert!(batch.performed <= 5, "{batch:?}");
    let (temptations, made) = progress(&offer);
    assert_eq!(
        progress(&taken),
        (
            temptations + MAX_SHORTCUT_CYCLES,
            made + MAX_SHORTCUT_CYCLES as usize
        )
    );

    let (reading, refused) = board(&["Faramir, Field Commander"]).played_to();
    assert!(
        matches!(
            reading,
            Ok(corpus::Driven::Refused(OfferRefusal::Cover(
                ObjectGrowthVerdict::ResourceRecurrence(None)
            )))
        ),
        "{reading:?}"
    );
    let (temptations, made) = progress(&refused);
    assert!(
        temptations >= 3 && made as u32 >= temptations - 1,
        "reach: each temptation but one left a Human Soldier: {temptations}, {made}"
    );

    let (reading, offer) = board(&["Faramir, Field Commander", "Blood Artist"]).played_to();
    let Ok(corpus::Driven::Offered { count, .. }) = reading else {
        panic!("{reading:?}");
    };
    assert_eq!(
        (count, offer.players[1].life),
        (IterationCount::Fixed(18), 18)
    );
    assert!(matches!(
        taken_from(&offer, 18).waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

/// CR 121.4 + CR 733.2a: Sensei's Divining Top cast off the library under Bolas's Citadel draws one
/// card each repetition and moves nothing of an opponent's, so its row's offer is judged on P0's
/// library.
#[test]
fn the_reservoir_citadel_row_is_confirmed_on_its_library() {
    let row = named(RESERVOIR_CITADEL);
    let corpus::RowSpec::Driven { expect, driver } = &row.spec else {
        panic!("reach: a driven row");
    };
    let driven = driver(card_db()).expect("the row's board");
    let corpus::Driven::Offered { certificate, .. } = &driven else {
        panic!("{driven:?}");
    };
    let cycle = certificate.per_cycle.as_ref().expect("its repetition");
    assert_eq!(cycle.period.delta.library_delta.get(&P0), Some(&-1));
    let status = corpus::judge(row, expect, Some(driven.clone()));
    assert!(
        matches!(status, corpus::RowStatus::Confirmed { .. }),
        "{status:?}"
    );
}

/// CR 733.2a: loops in which nothing runs out are offered at the cap with no more repetitions
/// performed than check the arithmetic they are counted by.
#[test]
fn a_loop_nothing_ends_is_offered_after_a_few_checked_repetitions() {
    use crate::game::perf_counters::period_batch_counters;
    for (name, few) in [
        ("Scurry Oak + Ivy Lane Denizen", 5),
        (
            "Springheart Nantuko + Dryad Arbor + Lotus Cobra + Tireless Provisioner",
            5,
        ),
        ("Selvala, Heart of the Wilds + Staff of Domination", 99),
    ] {
        let before = period_batch_counters();
        let status = corpus::drive_row(card_db(), row_idx(name)).status;
        assert!(
            matches!(status, corpus::RowStatus::Confirmed { .. }),
            "{name}: {status:?}"
        );
        let batch = period_batch_counters().since(before);
        assert!(batch.performed <= few, "{name}: {batch:?}");
    }
}

/// `count` repetitions declared at `offer` and accepted.
fn taken_from(offer: &GameState, count: u32) -> GameState {
    use crate::analysis::decision_template::IterationCount;
    use crate::analysis::loop_check::ShortcutResponse;
    let mut runner = GameRunner::from_state(offer.clone());
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        })
        .expect("the count is declared");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("the seat accepts");
    }
    runner.state().clone()
}

/// CR 733.2a: a loop whose segment reads a condition it cannot state, or whose copies ask for new
/// targets, is applied by arithmetic too, and leaves the board performing every repetition does.
#[test]
fn a_take_that_reads_an_unstated_condition_or_a_copy_prompt_applies_what_playing_it_does() {
    use crate::analysis::repetition_delta::repetition_state_diff;
    use crate::game::perf_counters::period_batch_counters;
    use crate::game::period_batch::PerformEveryRepetition;
    type Build = fn(&CardDatabase) -> Option<corpus::Board>;
    let boards: [(&str, Build); 3] = [
        ("Springheart Nantuko", corpus::nantuko_arbor_board),
        ("Chain of Smog", corpus::witherbloom_smog_board),
        ("Dualcaster Mage", corpus::dualcaster_twinflame_board),
    ];
    for (name, build) in boards {
        let (_, offer) = build(card_db()).expect("the board").played_to();
        let before = period_batch_counters();
        let took = taken_from(&offer, 12);
        let applied = period_batch_counters().since(before).applied;
        assert!(applied >= 1, "{name}: {applied} applied");
        let _every = PerformEveryRepetition::enter();
        let diff: Vec<String> = repetition_state_diff(&taken_from(&offer, 12), &took)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(diff, Vec::<String>::new(), "{name}");
    }
}

/// CR 704.5b + CR 733.2a: Narset's Reversal, Twinning Staff and Archmage Emeritus over Opt: two
/// cards a repetition of 26, and what a count leaves draws eight more, so 9 is suggested. A take of
/// 10 is still performed whole, leaves six cards, and loses on the same answers.
#[test]
fn a_loop_that_draws_is_suggested_as_often_as_what_it_leaves_can_still_draw() {
    use crate::ai_support::legal_actions;
    use crate::analysis::decision_template::IterationCount;
    use crate::types::game_state::StackEntryKind;
    let (reading, offer) = corpus::reversal_staff_emeritus_board(card_db(), None)
        .expect("the board")
        .played_to();
    let Ok(corpus::Driven::Offered { count, .. }) = reading else {
        panic!("offered: {reading:?}");
    };
    assert_eq!(count, IterationCount::Fixed(9));
    let all = taken_from(&offer, 13);
    assert_eq!(all.players[0].library.len(), 0, "13 may be named");
    let draws = (offer.stack.iter()).filter(|entry| {
        matches!(&entry.kind, StackEntryKind::TriggeredAbility { source_name, .. }
            if source_name == "Archmage Emeritus")
    });
    assert_eq!(draws.count(), 2, "reach: two draws lie under the offer");
    let kept = |took: &GameState| {
        let mut runner = GameRunner::from_state(took.clone());
        runner.state_mut().loop_detection = LoopDetectionMode::Off;
        for _ in 0..200 {
            let state = runner.state();
            let action = match &state.waiting_for {
                WaitingFor::GameOver { .. } => break,
                WaitingFor::Priority { .. } if state.stack.is_empty() => break,
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
                _ => legal_actions(state).swap_remove(0),
            };
            runner.act(action).expect("the answer is taken");
        }
        runner.state().clone()
    };
    let end = kept(&taken_from(&offer, 9));
    assert!(end.stack.is_empty() && end.game_end.is_none());
    assert_eq!(end.players[0].library.len(), 0);
    let ten = taken_from(&offer, 10);
    assert_eq!(ten.players[0].library.len(), 6);
    assert_eq!(
        kept(&ten).waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
}

/// CR 104.4a: Earthquake ("Earthquake deals X damage to each creature without flying and each
/// player.") for 1 with both players at 1 life draws the game by the rules, which is no
/// detector-declared end, while Worldgorger Dragon + Animate Dead's declared draw is (CR 104.4b +
/// CR 733.4).
#[test]
fn a_simultaneous_loss_draw_is_no_detector_declared_end() {
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::game_state::{GameEnd, GameEndCause};
    use crate::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let quake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Island", Zone::Library, db);
        }
        scenario.with_life(seat, 1);
    }
    let mut runner = scenario.build();
    runner.cast(quake).x(1).resolve();
    let state = runner.state();
    assert_eq!(
        state.game_end,
        Some(GameEnd {
            winner: None,
            cause: GameEndCause::Rules,
        }),
        "reach: the game was drawn"
    );
    assert!(state.players.iter().all(|player| player.life <= 0));
    let (row, expect) = declared(WORLDGORGER_MANDATORY);
    let status = corpus::judge(row, expect, corpus::offered_or_over(state));
    assert!(
        matches!(status, corpus::RowStatus::Failed { .. }),
        "{status:?}"
    );
    let status = corpus::drive_row(db, row_idx(WORLDGORGER_MANDATORY)).status;
    assert!(
        matches!(
            status,
            corpus::RowStatus::Confirmed {
                by: corpus::Confirmation::DetectorDeclaredEnd { winner: None },
                ..
            }
        ),
        "{status:?}"
    );
}

/// CR 733.2b + CR 405.5: from every P0 priority of Worldgorger Dragon + Animate Dead's loop the
/// proposer can still perform it: each play waits for the entry it was made over, and a run
/// started at the taps' point comes round only once its own entries resolve.
#[test]
fn worldgorger_loop_is_performable_from_every_proposer_priority() {
    use crate::ai_support::{period_performability, DefuseBudget, PeriodVerdict};
    use crate::game::engine::apply;
    use crate::types::game_state::StackEntryKind;
    let (_, offer) = corpus::worldgorger_animate_board(card_db())
        .expect("Worldgorger Dragon + Animate Dead's board")
        .played_to();
    let Some(corpus::Driven::Offered { count, .. }) = corpus::offered_or_over(&offer) else {
        panic!(
            "Worldgorger Dragon + Animate Dead offered: {:?}",
            offer.waiting_for
        );
    };
    let mut window = offer.clone();
    apply(
        &mut window,
        P0,
        GameAction::DeclareShortcut {
            count,
            template: None,
        },
    )
    .expect("P0 declares the offer");
    let mut frame = offer.clone();
    apply(&mut frame, P0, GameAction::DeclineShortcut).expect("P0 declines the offer");
    frame.loop_detection = LoopDetectionMode::Off;
    let mut read = Vec::new();
    for _ in 0..60 {
        if read.len() == 8 {
            break;
        }
        if matches!(frame.waiting_for, WaitingFor::Priority { player } if player == P0) {
            let top = frame.stack.last().and_then(|entry| match &entry.kind {
                StackEntryKind::TriggeredAbility {
                    source_name,
                    description,
                    ..
                } => Some((source_name.clone(), description.clone())),
                _ => None,
            });
            let mut at = frame.clone();
            at.loop_detection = offer.loop_detection;
            let verdict = period_performability(&window, &at, &mut DefuseBudget::new(128))
                .expect("a responder window")
                .verdict;
            read.push((top.expect("a trigger on top"), verdict));
        }
        let seat = frame.waiting_for.acting_player().expect("a seat acts");
        apply(&mut frame, seat, GameAction::PassPriority).expect("the seat passes");
    }
    assert_eq!(read.len(), 8, "{read:?}");
    assert!(
        read.iter()
            .all(|(_, verdict)| *verdict == PeriodVerdict::Performs),
        "{read:#?}"
    );
    let (first, second) = read.split_at(4);
    let tops = |cycle: &[((String, Option<String>), PeriodVerdict)]| {
        cycle.iter().map(|(top, _)| top.clone()).collect::<Vec<_>>()
    };
    assert_eq!(tops(first), tops(second), "two loop cycles");
    let mut distinct = tops(first);
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 4, "four tops a cycle: {distinct:?}");
    for card in ["Worldgorger Dragon", "Animate Dead"] {
        assert_eq!(
            distinct.iter().filter(|(source, _)| source == card).count(),
            2,
            "{card}'s enters and leaves triggers: {distinct:?}"
        );
    }
}

/// P0's Phyrexian Altar, Gravecrawler, Zulaport Cutthroat, Walking Corpse and Leyline of
/// Anticipation on a three-seat board with P2 at 8 life, looped until the engine offers it; when
/// P2 casts Lightning Bolt at P1 first, P0 loops in response.
fn three_seat_drain_offer(db: &CardDatabase, bolt: corpus::Stance) -> Option<GameRunner> {
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::game_state::ManaChoice;
    use crate::types::zones::Zone;
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(p2, 8);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    for name in [
        "Zulaport Cutthroat",
        "Walking Corpse",
        "Leyline of Anticipation",
    ] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Battlefield, db);
    let bolt_id = scenario.add_real_card(p2, "Lightning Bolt", Zone::Hand, db);
    scenario.add_real_card(p2, "Mountain", Zone::Battlefield, db);
    for seat in 0..3 {
        for _ in 0..8 {
            scenario.add_real_card(PlayerId(seat), "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let floor = match bolt {
        corpus::Stance::Holds => 0,
        corpus::Stance::Casts => {
            runner.act(GameAction::PassPriority).ok()?;
            runner.act(GameAction::PassPriority).ok()?;
            runner.cast(bolt_id).target_player(P1).commit();
            runner.act(GameAction::PassPriority).ok()?;
            1
        }
    };
    // Passes until the engine offers or ends, or P0 holds priority with the stack at `floor`.
    let settle = |runner: &mut GameRunner| -> Option<bool> {
        for _ in 0..24 {
            let state = runner.state();
            if corpus::offered_or_over(state).is_some() {
                return Some(true);
            }
            if state.stack.len() <= floor
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
            {
                return Some(false);
            }
            runner.act(GameAction::PassPriority).ok()?;
        }
        None
    };
    for _ in 0..6 {
        runner
            .act(GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .ok()?;
        runner
            .act(GameAction::SelectCards {
                cards: vec![gravecrawler],
            })
            .ok()?;
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Black),
                count: 1,
            })
            .ok()?;
        if settle(&mut runner)? {
            return Some(runner);
        }
        runner.cast(gravecrawler).commit();
        if settle(&mut runner)? {
            return Some(runner);
        }
    }
    None
}

/// CR 405.2 + CR 800.4a: P0's loop in response to P2's Lightning Bolt stands on the Bolt, and its
/// plays at that depth stay due once P2 leaves the game at 0 life (CR 704.5a) and the Bolt leaves
/// with its owner, so the loop is offered until P1 dies and its take ends the game.
#[test]
fn a_loop_above_a_standing_spell_its_owner_takes_away_is_offered_and_taken() {
    use crate::analysis::decision_template::IterationCount;
    use crate::analysis::loop_check::ShortcutResponse;
    for bolt in [corpus::Stance::Holds, corpus::Stance::Casts] {
        let mut runner = three_seat_drain_offer(card_db(), bolt).expect("the loop is offered");
        let offer = runner.state().clone();
        let bolt_stands = offer.stack.iter().any(|entry| {
            offer
                .objects
                .get(&entry.id)
                .is_some_and(|object| object.name == "Lightning Bolt")
        });
        assert_eq!(
            bolt_stands,
            matches!(bolt, corpus::Stance::Casts),
            "{bolt:?}: the Bolt beneath the loop"
        );
        let Some(corpus::Driven::Offered { certificate, count }) = corpus::offered_or_over(&offer)
        else {
            panic!("{bolt:?}: offered: {:?}", offer.waiting_for);
        };
        assert_eq!(
            (count.clone(), certificate.win_kind),
            (IterationCount::Fixed(19), Some(WinKind::LethalDamage)),
            "{bolt:?}"
        );
        runner
            .act(GameAction::DeclareShortcut {
                count,
                template: None,
            })
            .expect("P0 declares the offer");
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            runner
                .act(GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                })
                .expect("the seat accepts");
        }
        let state = runner.state();
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(P0) },
            "{bolt:?}: lives {:?}",
            state.players.iter().map(|p| p.life).collect::<Vec<_>>()
        );
        for seat in [P1, PlayerId(2)] {
            assert!(
                state.eliminated_players.contains(&seat),
                "{bolt:?}: {seat:?}"
            );
        }
    }
}
