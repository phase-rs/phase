//! `parse-card`: show how named cards parse, without compiling the engine.
//!
//! Parser output only. Engine synthesis and coverage checks have not run, so this does not
//! show that a card is supported. For that, export fresh card data with
//! `./scripts/gen-card-data.sh`, then run `cargo coverage`, which reads that export.
//!
//! `oracle_text` in the report is the text `parsed` came from. For a Cleave card that is the
//! prepared text: the bracket characters are dropped and the words inside them stay.
//! `cleave_parsed` is the parse of the text with the bracketed words removed, which is not
//! printed.
//!
//! `confirmed_misparse` is the face's row in `confirmed-misparses.toml`, a list of faces with
//! known parsing or runtime defects. It is reported apart from `unparsed`, which holds only the
//! parser's own markers.

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use phase_parser::card_input::prepare_oracle_parser_input;
use phase_parser::mtgjson::{
    export_layout, hidden_face_key, is_multi_face_group, load_atomic_cards, AtomicCard,
    AtomicCardsFile,
};
use phase_parser::parser::oracle::ParsedAbilities;
use phase_parser::types::ability::SolveCondition;
use phase_parser::types::confirmed_misparse::{ConfirmedMisparse, ConfirmedMisparses};
use serde::Serialize;
use serde_json::Value;

const DEFAULT_MTGJSON: &str = "data/mtgjson/AtomicCards.json";
const SCOPE: &str = "Parser output only. Engine synthesis and coverage checks have not run, so \
                     this does not show that a card is supported. For that, export fresh card \
                     data with `./scripts/gen-card-data.sh`, then run `cargo coverage`, which \
                     reads that export.";

#[derive(Serialize)]
struct Report {
    scope: &'static str,
    faces: Vec<FaceReport>,
}

#[derive(Serialize)]
struct FaceReport {
    card: String,
    face: String,
    /// Tells apart cards that share a name.
    oracle_id: Option<String>,
    oracle_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    confirmed_misparse: Option<&'static ConfirmedMisparse>,
    parsed: ParsedAbilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    cleave_parsed: Option<ParsedAbilities>,
    unparsed: Vec<Value>,
}

struct Args {
    mtgjson: PathBuf,
    names: Vec<String>,
}

fn main() -> ExitCode {
    let Some(args) = parse_args(std::env::args().skip(1)) else {
        eprintln!("Usage: parse-card [--mtgjson <path>] <card name>...\n\n{SCOPE}");
        return ExitCode::from(2);
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("parse-card: {error}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let mut mtgjson = PathBuf::from(DEFAULT_MTGJSON);
    let mut names = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--mtgjson" {
            mtgjson = args.next()?.into();
        } else if arg.starts_with('-') {
            return None;
        } else {
            names.push(arg);
        }
    }
    (!names.is_empty()).then_some(Args { mtgjson, names })
}

fn run(args: &Args) -> Result<(), Box<dyn Error>> {
    let atomic = load_cards(&args.mtgjson)?;
    let report = Report {
        scope: SCOPE,
        faces: face_reports(&atomic, &args.names)?,
    };
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", serde_json::to_string_pretty(&report)?)?;
    write_summary(&mut io::stderr().lock(), &report)?;
    Ok(())
}

fn load_cards(path: &Path) -> Result<AtomicCardsFile, String> {
    load_atomic_cards(path).map_err(|error| {
        let missing = error
            .downcast_ref::<io::Error>()
            .is_some_and(|error| error.kind() == io::ErrorKind::NotFound);
        let advice = if missing {
            format!(
                "\nRun `./scripts/gen-card-data.sh` in the repository root to download \
                 {DEFAULT_MTGJSON}, or name another copy with --mtgjson <path>."
            )
        } else {
            String::new()
        };
        format!("cannot load {}: {error}{advice}", path.display())
    })
}

/// Report every face of every group whose key or face name equals a requested name, ignoring
/// case. Fails if any name matches nothing.
fn face_reports(atomic: &AtomicCardsFile, names: &[String]) -> Result<Vec<FaceReport>, String> {
    // Each requested name in lowercase, with whether anything matched it.
    let mut requested: BTreeMap<String, bool> = names
        .iter()
        .map(|name| (name.to_lowercase(), false))
        .collect();
    let mut groups: BTreeMap<&str, &[AtomicCard]> = BTreeMap::new();
    for (key, faces) in &atomic.data {
        let face_names = faces.iter().filter_map(|face| face.face_name.as_deref());
        for name in std::iter::once(key.as_str()).chain(face_names) {
            if let Some(matched) = requested.get_mut(&name.to_lowercase()) {
                *matched = true;
                groups.insert(key, faces);
            }
        }
    }
    let missing: Vec<&str> = names
        .iter()
        .filter(|name| !requested[&name.to_lowercase()])
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("no card or face named: {}", missing.join("; ")));
    }

    let mut reports = Vec::new();
    for (card, faces) in groups {
        for face in faces {
            reports.push(
                face_report(atomic, card, faces, face)
                    .map_err(|error| format!("cannot serialize {card}: {error}"))?,
            );
        }
    }
    Ok(reports)
}

fn face_report(
    atomic: &AtomicCardsFile,
    card: &str,
    faces: &[AtomicCard],
    face: &AtomicCard,
) -> serde_json::Result<FaceReport> {
    let input = prepare_oracle_parser_input(face, is_multi_face_group(faces));
    let (parsed, cleave_parsed) = input.parse();
    let mut unparsed = Vec::new();
    for parse in std::iter::once(&parsed).chain(&cleave_parsed) {
        collect_markers(&serde_json::to_value(parse)?, &mut unparsed);
        // `ParsedAbilities` holds the only solve condition, so the typed field is matched
        // directly.
        if let Some(condition @ SolveCondition::Text { .. }) = &parse.solve_condition {
            unparsed.push(serde_json::to_value(condition)?);
        }
    }
    Ok(FaceReport {
        card: card.to_string(),
        confirmed_misparse: confirmed_misparse(
            ConfirmedMisparses::committed(),
            atomic,
            faces,
            &input.card_name,
        ),
        face: input.card_name,
        oracle_id: face.identifiers.scryfall_oracle_id.clone(),
        oracle_text: input.oracle_text,
        parsed,
        cleave_parsed,
        unparsed,
    })
}

/// The row listed for a face. Rows are keyed by export key: a face's lowercase name, or its
/// hidden key when it has a layout and a standalone card holds the name.
///
/// The export also ranks cards of the same kind that share a name, by printings and legalities.
/// That ranking is not repeated here, so a row for such a name shows for each of those cards.
fn confirmed_misparse<'a>(
    listed: &'a ConfirmedMisparses,
    atomic: &AtomicCardsFile,
    faces: &[AtomicCard],
    face_name: &str,
) -> Option<&'a ConfirmedMisparse> {
    let key = face_name.to_lowercase();
    let row = listed.get(&key);
    if export_layout(faces).is_none() {
        return row;
    }
    let oracle_id = faces[0].identifiers.scryfall_oracle_id.as_deref();
    let hidden_row = oracle_id.and_then(|id| listed.get(&hidden_face_key(&key, id)));
    let is_standalone_name = || {
        // The first face is enough: the export drops the others, unless the group holds separate
        // cards that share one name.
        atomic.data.values().any(|group| {
            export_layout(group).is_none()
                && group.first().is_some_and(|face| {
                    let name = face.face_name.as_deref().unwrap_or(&face.name);
                    name.to_lowercase() == key
                })
        })
    };
    hidden_row.or_else(|| row.filter(|_| !is_standalone_name()))
}

/// Collect every node that records text the parser could not read.
///
/// The list of shapes is maintained by hand. A new unparsed marker must be added here:
/// - `Effect::Unimplemented` and `AbilityCost::Unimplemented`: `"type": "Unimplemented"`
/// - `StaticCondition::Unrecognized` and `ReplacementCondition::Unrecognized`:
///   `"type": "Unrecognized"`
/// - `TriggerMode::Unknown` and `Keyword::Unknown`: an `Unknown` key
/// - `StaticMode::Other` holding printed text: an `Other` key in the value of a `mode` field
/// - `SolveCondition::Text`: matched on the typed field in `face_report`
fn collect_markers(value: &Value, found: &mut Vec<Value>) {
    match value {
        Value::Object(fields) => {
            let tag = fields.get("type").and_then(Value::as_str);
            if matches!(tag, Some("Unimplemented" | "Unrecognized"))
                || fields.contains_key("Unknown")
            {
                found.push(value.clone());
            }
            // `source_qualified_cant_be_targeted_gap` and `cant_be_targeted_gap` store the
            // printed clause in `StaticMode::Other`. A one-word value is a deliberate mode name
            // that the engine enforces, such as `CantPlayLand`.
            if let Some(mode) = fields.get("mode") {
                let text = mode.get("Other").and_then(Value::as_str);
                if text.is_some_and(|text| text.contains(char::is_whitespace)) {
                    found.push(mode.clone());
                }
            }
            for field in fields.values() {
                collect_markers(field, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_markers(item, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn write_summary(out: &mut impl Write, report: &Report) -> io::Result<()> {
    for face in &report.faces {
        let oracle_id = face.oracle_id.as_deref().unwrap_or("unknown");
        writeln!(out, "{} [{}] oracle id {oracle_id}", face.card, face.face)?;
        if let Some(row) = face.confirmed_misparse {
            writeln!(
                out,
                "  listed in confirmed-misparses.toml as {}: {}",
                row.class.tag(),
                row.clauses.join(" / ")
            )?;
        }
        for marker in &face.unparsed {
            writeln!(out, "  unparsed: {marker}")?;
        }
        let warnings: Vec<_> = std::iter::once(&face.parsed)
            .chain(&face.cleave_parsed)
            .flat_map(|parse| &parse.parse_warnings)
            .collect();
        if face.unparsed.is_empty() && face.confirmed_misparse.is_none() {
            writeln!(
                out,
                "  none of the known unparsed markers; parse warnings: {}",
                warnings.len()
            )?;
        }
        for warning in warnings {
            writeln!(out, "  {warning}")?;
        }
    }
    writeln!(out, "\n{}", report.scope)
}

#[cfg(test)]
mod tests {
    use phase_parser::mtgjson::load_atomic_cards_from_bytes;
    use phase_parser::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification, Effect,
        ReplacementCondition, ReplacementDefinition, StaticCondition, StaticDefinition,
    };
    use phase_parser::types::keywords::Keyword;
    use phase_parser::types::oracle_diagnostic::OracleDiagnostic;
    use phase_parser::types::replacements::ReplacementEvent;
    use phase_parser::types::statics::StaticMode;
    use phase_parser::types::triggers::TriggerMode;
    use serde_json::json;

    use super::*;

    const TEST_FIXTURE: &[u8] = include_bytes!("../../../../data/mtgjson/test_fixture.json");

    fn fixture() -> AtomicCardsFile {
        load_atomic_cards_from_bytes(TEST_FIXTURE).expect("fixture should load")
    }

    /// Load `faces` as one AtomicCards group per distinct `name`, adding the fields the parser
    /// input does not read.
    fn atomic(faces: Vec<Value>) -> AtomicCardsFile {
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for mut face in faces {
            let name = face["name"].as_str().expect("face name").to_string();
            let fields = face.as_object_mut().expect("face object");
            fields.insert("colors".into(), json!([]));
            fields.insert("colorIdentity".into(), json!([]));
            fields.insert("manaValue".into(), json!(0.0));
            groups.entry(name).or_default().push(face);
        }
        let bytes = serde_json::to_vec(&json!({ "data": groups })).expect("serialize cards");
        load_atomic_cards_from_bytes(&bytes).expect("cards should load")
    }

    fn reports(atomic: &AtomicCardsFile, name: &str) -> Vec<FaceReport> {
        face_reports(atomic, &[name.to_string()]).expect("card should be found")
    }

    fn only_report(atomic: &AtomicCardsFile, name: &str) -> FaceReport {
        let mut reports = reports(atomic, name);
        assert_eq!(reports.len(), 1, "{name} should have one face");
        reports.remove(0)
    }

    fn summary(faces: Vec<FaceReport>) -> String {
        let mut out = Vec::new();
        write_summary(
            &mut out,
            &Report {
                scope: SCOPE,
                faces,
            },
        )
        .expect("write summary");
        String::from_utf8(out).expect("utf-8 summary")
    }

    fn split_cards_sharing_fire() -> AtomicCardsFile {
        let fire = "Fire deals 2 damage divided as you choose among one or two targets.";
        let half = |name: &str, face: &str, side: &str, text: &str, oracle_id: &str| {
            json!({
                "name": name, "faceName": face, "side": side, "layout": "split", "text": text,
                "types": ["Instant"], "identifiers": { "scryfallOracleId": oracle_id }
            })
        };
        let (ice_id, start_id) = (
            "ae92942b-919c-4ea9-b693-85fcef765d5a",
            "48ba332b-36ce-4f1d-893c-a9ef77ffd482",
        );
        let ice = "Tap target permanent.\nDraw a card.";
        let start = "Create two 1/1 white Warrior creature tokens with vigilance.";
        atomic(vec![
            half("Start // Fire", "Start", "a", start, start_id),
            half("Start // Fire", "Fire", "b", fire, start_id),
            half("Fire // Ice", "Fire", "a", fire, ice_id),
            half("Fire // Ice", "Ice", "b", ice, ice_id),
            json!({
                "name": "Fireball", "layout": "normal", "types": ["Sorcery"],
                "text": "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.",
                "identifiers": { "scryfallOracleId": "aa7714b0-2bfb-458a-8ebf-37ec2c53383e" }
            }),
        ])
    }

    #[test]
    fn multi_face_cards_extract_the_keywords_mtgjson_lists() {
        let cards = fixture();
        let delver = reports(&cards, "Insectile Aberration");
        assert_eq!(delver.len(), 2);
        assert_eq!(delver[1].face, "Insectile Aberration");
        assert_eq!(delver[1].parsed.extracted_keywords, vec![Keyword::Flying]);

        // A single-face card keeps MTGJSON's keywords, so the parser does not repeat them.
        let angel = only_report(&cards, "Serra Angel");
        assert_eq!(angel.parsed.extracted_keywords, vec![]);
    }

    #[test]
    fn cleave_cards_report_both_parses() {
        let cards = atomic(vec![
            json!({
                "name": "Dig Up", "layout": "normal", "types": ["Sorcery"], "keywords": ["Cleave"],
                "text": "Cleave {1}{B}{B}{G} (You may cast this spell for its cleave cost. If you do, remove the words in square brackets.)\nSearch your library for a [basic land] card, [reveal it,] put it into your hand, then shuffle.",
                "identifiers": { "scryfallOracleId": "ae96fe7e-8d89-4f44-9cc4-3c9b124fdc4b" }
            }),
            json!({
                "name": "Jace, the Mind Sculptor", "layout": "normal",
                "types": ["Planeswalker"], "subtypes": ["Jace"], "supertypes": ["Legendary"],
                "text": "[+2]: Look at the top card of target player's library. You may put that card on the bottom of that player's library.\n[0]: Draw three cards, then put two cards from your hand on top of your library in any order.\n[−1]: Return target creature to its owner's hand.\n[−12]: Exile all cards from target player's library, then that player shuffles their hand into their library.",
                "identifiers": { "scryfallOracleId": "7f77a84e-5a4b-4834-aefa-3cecc175ae8e" }
            }),
        ]);

        let dig_up = only_report(&cards, "Dig Up");
        assert!(
            dig_up
                .oracle_text
                .contains("a basic land card, reveal it, put it"),
            "{}",
            dig_up.oracle_text
        );
        let cleave = dig_up.cleave_parsed.expect("Dig Up has Cleave");
        assert_ne!(cleave.abilities, dig_up.parsed.abilities);

        let jace = only_report(&cards, "Jace, the Mind Sculptor");
        assert!(jace.cleave_parsed.is_none());
        let loyalty_costs: Vec<_> = jace
            .parsed
            .abilities
            .iter()
            .map(|ability| ability.cost.clone())
            .collect();
        assert_eq!(
            loyalty_costs,
            [2, 0, -1, -12].map(|amount| Some(AbilityCost::Loyalty { amount }))
        );
    }

    /// Synthetic text: no printed Cleave card has a marker in its second parse only.
    #[test]
    fn a_marker_or_warning_only_in_the_cleave_parse_is_reported() {
        let cards = atomic(vec![json!({
            "name": "Synthetic Angler", "layout": "normal", "types": ["Sorcery"],
            "keywords": ["Cleave", "Gift"],
            "text": "Cleave {2}{B}\nGift a [tapped] Fish\nDraw a card.",
            "identifiers": {}
        })]);
        let mut report = only_report(&cards, "Synthetic Angler");
        assert_eq!(markers(&report.parsed), Vec::<Value>::new());
        assert_eq!(report.unparsed, vec![json!({ "Unknown": "Gift a Fish" })]);

        let warning = OracleDiagnostic::IgnoredRemainder {
            text: "Fish".to_string(),
            parser: "gift".to_string(),
            line_index: 1,
        };
        let line = format!("  {warning}\n");
        assert!(!summary(vec![only_report(&cards, "Synthetic Angler")]).contains(&line));
        let cleave = report.cleave_parsed.as_mut().expect("the card has Cleave");
        cleave.parse_warnings.push(warning);
        assert!(summary(vec![report]).contains(&line));
    }

    /// Adarkar Valkyrie is a listed misparse today. When its row is removed, use another listed
    /// card.
    #[test]
    fn a_listed_misparse_is_reported_and_does_not_read_as_clean() {
        let clause = "{T}: When target creature other than this creature dies this turn, return that card to the battlefield under your control.";
        let cards = atomic(vec![json!({
            "name": "Adarkar Valkyrie", "layout": "normal", "types": ["Creature"],
            "subtypes": ["Angel"], "supertypes": ["Snow"], "keywords": ["Flying", "Vigilance"],
            "text": format!("Flying, vigilance\n{clause}"),
            "identifiers": { "scryfallOracleId": "2932baae-bdf1-455a-9ac4-23ba1f83e7e1" }
        })]);
        let valkyrie = only_report(&cards, "Adarkar Valkyrie");
        assert_eq!(valkyrie.unparsed, Vec::<Value>::new());
        assert_eq!(
            json!(valkyrie)["confirmed_misparse"],
            json!({ "key": "adarkar valkyrie", "class": "target_wrong", "clauses": [clause] })
        );
        let text = summary(vec![valkyrie]);
        assert!(
            text.contains(&format!(
                "\n  listed in confirmed-misparses.toml as target_wrong: {clause}\n"
            )),
            "{text}"
        );
        assert!(
            !text.contains("none of the known unparsed markers"),
            "{text}"
        );

        let bolt = only_report(&fixture(), "Lightning Bolt");
        assert_eq!(json!(bolt).get("confirmed_misparse"), None);
        assert!(!summary(vec![bolt]).contains("confirmed-misparses.toml"));
    }

    #[test]
    fn misparse_rows_are_found_by_export_key() {
        let card = |name: &str, face: &str, layout: &str, side: &str, oracle_id: &str| {
            json!({
                "name": name, "faceName": face, "layout": layout, "side": side,
                "identifiers": { "scryfallOracleId": oracle_id }
            })
        };
        let lord_protector = "Urza, Lord Protector // Urza, Planeswalker";
        let weakstone = "The Mightstone and Weakstone // Urza, Planeswalker";
        let smelt_herd_saw = "Smelt // Herd // Saw";
        let (urza, split) = ("Urza, Planeswalker", "5db492f2-21c0-4eee-843a-509fa0d3a327");
        let adventure = "Bloomvine Regent // Claim Territory";
        let reversible =
            "Bloomvine Regent // Claim Territory // Bloomvine Regent // Claim Territory";
        let (regent, territory) = ("Bloomvine Regent", "Claim Territory");
        let regent_id = "da1e019c-2ffb-412d-90d7-f2e5e5c44c4b";
        let cards = atomic(vec![
            card(
                lord_protector,
                "Urza, Lord Protector",
                "meld",
                "a",
                "df2af646-3e5b-43a3-8f3e-50565889f456",
            ),
            card(
                weakstone,
                "The Mightstone and Weakstone",
                "meld",
                "a",
                "c396db03-bf11-4e20-b630-4f9aa8fd78da",
            ),
            card(
                urza,
                urza,
                "meld",
                "b",
                "759406d7-44ae-4260-9ef5-3bb2c92f751a",
            ),
            card(
                "Saw",
                "Saw",
                "normal",
                "a",
                "d88bfa98-6869-4d64-a9d2-07a308a67fe2",
            ),
            card(smelt_herd_saw, "Smelt", "split", "a", split),
            card(smelt_herd_saw, "Herd", "split", "b", split),
            card(smelt_herd_saw, "Saw", "split", "c", split),
            card(adventure, regent, "adventure", "a", regent_id),
            card(adventure, territory, "adventure", "b", regent_id),
            card(reversible, regent, "reversible_card", "a", regent_id),
            card(reversible, territory, "reversible_card", "b", regent_id),
        ]);
        let listed = ConfirmedMisparses::parse(
            r#"
            face = [
              { key = "bloomvine regent", class = "other", clauses = [] },
              { key = "claim territory", class = "wrong_count", clauses = [] },
              { key = "herd", class = "wrong_count", clauses = [] },
              { key = "saw", class = "cost_wrong", clauses = [] },
              { key = "urza, planeswalker", class = "other", clauses = [] },
              { key = "urza, planeswalker [df2af646-3e5b-43a3-8f3e-50565889f456]", class = "wrong_zone", clauses = [] },
            ]
            "#,
        )
        .expect("rows should parse");
        let row = |group: &str, face: &str| {
            confirmed_misparse(&listed, &cards, &cards.data[group], face).map(|row| &*row.key)
        };

        assert_eq!(row(urza, urza), Some("urza, planeswalker"));
        assert_eq!(
            row(lord_protector, urza),
            Some("urza, planeswalker [df2af646-3e5b-43a3-8f3e-50565889f456]")
        );
        // The standalone card holds the name, and this front's copy has no row of its own.
        assert_eq!(row(weakstone, urza), None);
        assert_eq!(row("Saw", "Saw"), Some("saw"));
        assert_eq!(row(smelt_herd_saw, "Saw"), None);
        // No other card is named Herd, so the face keeps its plain key.
        assert_eq!(row(smelt_herd_saw, "Herd"), Some("herd"));
        // The export keeps only the reversible reprint's first face, so that face holds its name
        // and the adventure card's second face keeps its plain key.
        assert_eq!(row(reversible, regent), Some("bloomvine regent"));
        assert_eq!(row(adventure, regent), None);
        assert_eq!(row(adventure, territory), Some("claim territory"));
    }

    #[test]
    fn cards_sharing_a_name_are_told_apart_by_oracle_id() {
        let ids = [
            "9af4a832-d634-47aa-91ed-79d44fe08864",
            "191634b4-42e5-499f-a1a8-1d0407626be8",
        ];
        let cards = atomic(
            ids.map(|id| {
                json!({
                    "name": "Pick Your Poison", "layout": "normal", "types": ["Sorcery"],
                    "identifiers": { "scryfallOracleId": id }
                })
            })
            .into(),
        );
        let reports = reports(&cards, "Pick Your Poison");
        assert_eq!(json!(reports[0])["oracle_id"], ids[0]);
        assert_eq!(json!(reports[1])["oracle_id"], ids[1]);
        let text = summary(reports);
        for id in ids {
            let heading = format!("Pick Your Poison [Pick Your Poison] oracle id {id}\n");
            assert!(text.contains(&heading), "{text}");
        }
    }

    #[test]
    fn a_missing_card_file_error_says_how_to_download_it() {
        let error = load_cards(Path::new("no-such-dir/AtomicCards.json")).err();
        let error = error.expect("the file does not exist");
        for part in [
            "no-such-dir/AtomicCards.json",
            "./scripts/gen-card-data.sh",
            "--mtgjson",
        ] {
            assert!(error.contains(part), "{error}");
        }
    }

    /// Dense Foliage is a gap today. When it is supported, use another card whose clause is
    /// kept as printed text in `StaticMode::Other`.
    #[test]
    fn printed_text_in_a_static_mode_is_unparsed_but_a_mode_name_is_not() {
        let cards = atomic(vec![
            json!({
                "name": "Dense Foliage", "layout": "normal", "types": ["Enchantment"],
                "text": "Creatures can't be the targets of spells.",
                "identifiers": { "scryfallOracleId": "fb1369aa-25a2-4e2a-9cbe-6cfe7e238b1b" }
            }),
            json!({
                "name": "Aggressive Mining", "layout": "normal", "types": ["Enchantment"],
                "text": "You can't play lands.\nSacrifice a land: Draw two cards. Activate only once each turn.",
                "identifiers": { "scryfallOracleId": "ff321c13-03ae-4cb9-b371-1242290f8433" }
            }),
        ]);

        assert_eq!(
            only_report(&cards, "Dense Foliage").unparsed,
            vec![json!({ "Other": "Creatures can't be the targets of spells." })]
        );

        let mining = only_report(&cards, "Aggressive Mining");
        let mode = StaticMode::Other("CantPlayLand".to_string());
        assert!(mining.parsed.statics.iter().any(|def| def.mode == mode));
        assert_eq!(mining.unparsed, Vec::<Value>::new());
    }

    /// Case of the Market Melee is a gap today. When its solve condition is supported, use
    /// another Case whose condition is kept as `SolveCondition::Text`.
    #[test]
    fn printed_solve_condition_is_unparsed() {
        let cards = atomic(vec![json!({
            "name": "Case of the Market Melee", "layout": "case",
            "types": ["Enchantment"], "subtypes": ["Case"], "keywords": ["Solved"],
            "text": "When this Case enters, it deals 1 damage to any target.\nDamage isn't removed from creatures during cleanup steps.\nTo solve — Three or more creatures are damaged.\nSolved — Whenever you attack with one or more creatures, this Case deals that much damage divided as you choose among any number of targets.",
            "identifiers": { "scryfallOracleId": "d9233055-44d3-49ee-8926-ced8e042f043" }
        })]);
        assert_eq!(
            only_report(&cards, "Case of the Market Melee").unparsed,
            vec![json!({
                "type": "Text", "description": "three or more creatures are damaged."
            })]
        );
        assert_eq!(
            only_report(&fixture(), "Lightning Bolt").unparsed,
            Vec::<Value>::new()
        );
    }

    fn markers(value: impl Serialize) -> Vec<Value> {
        let mut found = Vec::new();
        collect_markers(&serde_json::to_value(value).expect("serialize"), &mut found);
        found
    }

    fn granting(mode: StaticMode) -> StaticDefinition {
        StaticDefinition::new(StaticMode::Continuous).modifications(vec![
            ContinuousModification::GrantStaticAbility {
                definition: Box::new(StaticDefinition::new(mode)),
            },
        ])
    }

    #[test]
    fn each_marker_type_is_found_once_inside_its_definition() {
        let clause = "Creatures can't be the targets of spells.";
        let gap = || Effect::unimplemented("unknown", clause);
        let ability = AbilityDefinition::new(AbilityKind::Activated, gap());
        assert_eq!(markers(&ability), vec![json!(gap())]);

        let cost = AbilityCost::Unimplemented {
            description: clause.to_string(),
        };
        assert_eq!(markers(vec![Some(&cost)]), vec![json!(cost)]);

        let condition = StaticCondition::Unrecognized {
            text: clause.to_string(),
        };
        assert_eq!(
            markers(StaticDefinition::new(StaticMode::Continuous).condition(condition.clone())),
            vec![json!(condition)]
        );

        let condition = ReplacementCondition::Unrecognized {
            text: clause.to_string(),
        };
        assert_eq!(
            markers(
                ReplacementDefinition::new(ReplacementEvent::Draw).condition(condition.clone())
            ),
            vec![json!(condition)]
        );

        let trigger = TriggerMode::Unknown(clause.to_string());
        assert_eq!(markers([&trigger]), vec![json!({ "Unknown": clause })]);

        let keyword = Keyword::Unknown(clause.to_string());
        assert_eq!(markers([&keyword]), vec![json!({ "Unknown": clause })]);

        assert_eq!(
            markers(granting(StaticMode::Other(clause.to_string()))),
            vec![json!({ "Other": clause })]
        );
    }

    #[test]
    fn other_is_a_marker_only_for_printed_text_in_a_mode_field() {
        let mode = StaticMode::Other("CantPlayLand".to_string());
        assert_eq!(markers(granting(mode)), Vec::<Value>::new());

        let clause = json!({ "Other": "Creatures can't be the targets of spells." });
        assert_eq!(markers(json!({ "mode": clause })), vec![clause.clone()]);
        assert_eq!(markers(json!({ "filter": clause })), Vec::<Value>::new());
    }

    #[test]
    fn names_match_exactly_and_ignore_case() {
        let cards = split_cards_sharing_fire();
        let faces: Vec<(String, String)> = reports(&cards, "fIRE")
            .into_iter()
            .map(|report| (report.card, report.face))
            .collect();
        let expected = [
            ("Fire // Ice", "Fire"),
            ("Fire // Ice", "Ice"),
            ("Start // Fire", "Start"),
            ("Start // Fire", "Fire"),
        ];
        assert_eq!(
            faces,
            expected.map(|(card, face)| (card.to_string(), face.to_string()))
        );
        assert_eq!(reports(&cards, "start // fire").len(), 2);
        assert_eq!(only_report(&cards, "Fireball").face, "Fireball");
    }

    #[test]
    fn an_unknown_name_is_an_error_even_beside_a_known_one() {
        let names = ["Fireball", "Fireba"].map(str::to_string);
        let error = face_reports(&split_cards_sharing_fire(), &names).err();
        assert_eq!(error.as_deref(), Some("no card or face named: Fireba"));
    }

    /// The words are checked here without `SCOPE`, so changing that text to claim support fails.
    #[test]
    fn a_face_without_markers_is_not_called_supported() {
        let text = summary(vec![only_report(&fixture(), "Lightning Bolt")]);
        let clean = "\n  none of the known unparsed markers; parse warnings: 0\n";
        assert!(text.contains(clean), "{text}");

        let disclaimer = "does not show that a card is supported";
        for text in [text.as_str(), SCOPE] {
            assert!(text.contains(disclaimer), "{text}");
            assert!(text.contains("export fresh card data"), "{text}");
            let rest = text.replace(disclaimer, "").to_lowercase();
            for claim in ["support", "pass", "success", "correct"] {
                assert!(!rest.contains(claim), "{claim:?} in {text}");
            }
        }
    }
}
