use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

// Fixtures are gzipped to keep the repo small; regenerating via
// scripts/cr733_mutation_census.py requires re-gzipping (`gzip -9 -n`).
fn gunzip(gz: &[u8]) -> String {
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    json
}

/// The phases of the engine one-route plan that finish a field: it then has one recorded writer
/// (`landed`), or it is gone.
const PHASES: &[&str] = &[
    "12d", "12f", "15a", "15b", "15d", "15e", "15f", "15g", "15h", "15i", "15j", "15k", "15l",
    "16b", "16c", "16d", "16e", "16g", "16h",
];

/// The phases that move paused work into a `ResolutionFrame`.
const PAUSE_PHASES: &[&str] = &[
    "12d", "15a", "15b", "15d", "15e", "15f", "15g", "15h", "15i", "15j", "15k", "15l",
];

/// Facts a field has at most once.
const SCALAR_FACTS: &[&str] = &[
    "authority_note",
    "authority_status",
    "blocker_reason",
    "census_site_count",
    "classification",
    "command_family",
    "composition_policy",
    "derivability",
    "final_authority",
    "owning_module",
    "pause",
    "phase",
    "provenance_ref",
    "reachable_site_count",
    "reason",
    "rebuild_entry",
];

/// Facts with one line per value; `-` is the empty list.
const LIST_FACTS: &[&str] = &[
    "clone_site_ids",
    "command_scopes",
    "excluded_clone_site_ids",
    "excluded_non_gamestate_site_ids",
    "note",
    "reroute_site_ids",
];

/// The file that holds a row: its command family, or its classification when it has none.
fn register_file(row: &Value) -> Option<String> {
    let family = row["command_family"]
        .as_str()
        .or_else(|| row["classification"].as_str())?;
    let words: Vec<_> = family
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    Some(format!("{}.txt", words.join("-")))
}

/// Reads the register: one sorted `field<TAB>fact<TAB>value` line per fact, one file per family.
fn parse_register(files: &BTreeMap<String, String>) -> Result<Vec<Value>, String> {
    let mut rows: BTreeMap<&str, (&str, Value)> = BTreeMap::new();
    for (file, text) in files {
        let file = file.as_str();
        let lines: Vec<&str> = text.lines().collect();
        if let Some(pair) = lines.windows(2).find(|pair| pair[0] >= pair[1]) {
            return Err(format!(
                "{file}: {:?} is out of order or repeated; run `LC_ALL=C sort -u -o {file} {file}`",
                pair[1]
            ));
        }
        for line in lines {
            let mut columns = line.splitn(3, '\t');
            let (Some(field), Some(fact), Some(value)) =
                (columns.next(), columns.next(), columns.next())
            else {
                return Err(format!("{file}: {line:?} is not field, fact, value"));
            };
            let (home, row) = rows
                .entry(field)
                .or_insert_with(|| (file, serde_json::json!({ "field": field })));
            if *home != file {
                return Err(format!("{field}: listed in both {home} and {file}"));
            }
            let seen = !row[fact].is_null();
            if LIST_FACTS.contains(&fact) {
                if !seen {
                    row[fact] = serde_json::json!([]);
                }
                let list = row[fact].as_array_mut().expect("a list fact is an array");
                match (fact, value.split_once('\t')) {
                    (_, None) if value == "-" => {}
                    ("command_scopes", Some((family, scope))) => {
                        list.push(serde_json::json!({ "family": family, "scope": scope }));
                    }
                    ("command_scopes", None) => {
                        return Err(format!("{field}: a command scope is a family and a scope"));
                    }
                    _ => list.push(value.into()),
                }
            } else if SCALAR_FACTS.contains(&fact) {
                if seen {
                    return Err(format!("{field}: two values for {fact}"));
                }
                row[fact] = value.into();
            } else {
                return Err(format!("{field}: unknown fact {fact:?}"));
            }
        }
    }
    for (field, (file, row)) in &rows {
        if register_file(row).as_deref() != Some(*file) {
            return Err(format!(
                "{field}: belongs in {:?}, not {file}",
                register_file(row)
            ));
        }
        match (row["authority_status"].as_str(), row["phase"].as_str()) {
            (Some("landed"), None) => {}
            (Some("landed"), Some(phase)) => {
                return Err(format!("{field}: landed, so delete its `phase` {phase}"));
            }
            (_, Some(phase)) if PHASES.contains(&phase) => {}
            (_, phase) => {
                return Err(format!(
                    "{field}: not landed, so `phase` must name the phase that finishes it, not {phase:?}"
                ));
            }
        }
        match row["pause"].as_str() {
            Some("no") => {}
            Some(phase) if PAUSE_PHASES.contains(&phase) => {}
            answer => {
                return Err(format!(
                    "{field}: `pause` must be `no`, or the phase that moves its paused work into a \
                     ResolutionFrame, not {answer:?}"
                ));
            }
        }
    }
    Ok(rows.into_values().map(|(_, row)| row).collect())
}

fn register_files() -> BTreeMap<String, String> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cr733/register");
    fs::read_dir(&directory)
        .expect("the CR733 register directory must exist")
        .map(|entry| {
            let path = entry.expect("read a CR733 register entry").path();
            let name = path
                .file_name()
                .expect("a register file has a name")
                .to_string_lossy()
                .into_owned();
            let text = fs::read_to_string(&path).expect("a register file is UTF-8 text");
            (name, text)
        })
        .collect()
}

/// The register's rows under `fields`, with the census totals pinned for strict mode.
fn authority_matrix() -> Value {
    let mut matrix = Value::Null;
    for line in include_str!("../fixtures/cr733/census-pins.txt").lines() {
        let mut path: Vec<&str> = line.split('\t').collect();
        let value = path.pop().expect("a census pin has a value");
        let mut slot = &mut matrix;
        for key in path {
            slot = &mut slot[key];
        }
        *slot = value
            .parse::<u64>()
            .map_or_else(|_| value.into(), Value::from);
    }
    matrix["fields"] = parse_register(&register_files())
        .unwrap_or_else(|error| panic!("CR733 register: {error}"))
        .into();
    matrix
}

fn write_site_classifications_json() -> String {
    gunzip(include_bytes!(
        "../fixtures/cr733/blocked_write_sites.json.gz"
    ))
}

fn rng_allocator_map_json() -> String {
    gunzip(include_bytes!(
        "../fixtures/cr733/rng_allocator_map.json.gz"
    ))
}

fn side_effect_map_json() -> String {
    gunzip(include_bytes!("../fixtures/cr733/side_effect_map.json.gz"))
}

fn write_site_identity(site: &Value) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        site["field"]
            .as_str()
            .expect("CR733 write site must name its field"),
        site["file"]
            .as_str()
            .expect("CR733 write site must name its file"),
        site["fn"]
            .as_str()
            .expect("CR733 write site must name its enclosing function"),
        site["line"]
            .as_u64()
            .expect("CR733 write site must name its line"),
        site["pattern"]
            .as_str()
            .expect("CR733 write site must name its pattern"),
        site["receiver"]
            .as_str()
            .expect("CR733 write site must name its receiver"),
        site["reachable"]
            .as_bool()
            .expect("CR733 write site must name its reachability"),
    )
}

fn non_write_site_identity(site: &Value) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        site["family"]
            .as_str()
            .expect("CR733 side-effect site must name its family"),
        site["file"]
            .as_str()
            .expect("CR733 side-effect site must name its file"),
        site["fn"]
            .as_str()
            .expect("CR733 side-effect site must name its enclosing function"),
        site["line"]
            .as_u64()
            .expect("CR733 side-effect site must name its line"),
        site["pattern"]
            .as_str()
            .expect("CR733 side-effect site must name its pattern"),
        site["variant"].as_str().unwrap_or(""),
        site["reachable"]
            .as_bool()
            .expect("CR733 side-effect site must name its reachability"),
    )
}

/// The function names a `final_authority` path names: its last segment, or each member of a
/// trailing `{a, b}` group; a parenthesised status suffix is dropped.
fn authority_fns(path: &str) -> BTreeSet<String> {
    let path = path.split(" (").next().unwrap_or(path);
    match path.split_once('{') {
        Some((_, group)) => group
            .trim_end_matches('}')
            .split(',')
            .map(|function| function.trim().to_owned())
            .collect(),
        None => path
            .rsplit("::")
            .next()
            .map(str::to_owned)
            .into_iter()
            .collect(),
    }
}

#[test]
fn cr733_authority_matrix_covers_the_fresh_write_census() {
    let matrix = authority_matrix();
    let matrix_fields = matrix["fields"]
        .as_array()
        .expect("CR733 authority matrix must contain a fields array");

    let site_classifications: Value = serde_json::from_str(&write_site_classifications_json())
        .expect("CR733 write-site classification fixture must be valid JSON");
    let classified_sites = site_classifications["sites"]
        .as_array()
        .expect("CR733 write-site classification fixture must contain a sites array");
    let clone_provenance = site_classifications["clone_provenance"]
        .as_array()
        .expect("CR733 write-site classification fixture must contain clone provenance");
    let clone_site_ids: BTreeSet<_> = clone_provenance
        .iter()
        .flat_map(|entry| {
            entry["site_ids"]
                .as_array()
                .expect("each clone-provenance entry must contain site IDs")
        })
        .map(|site_id| {
            site_id
                .as_str()
                .expect("each clone-provenance site ID must be a string")
                .to_owned()
        })
        .collect();
    let rng_allocator_map: Value = serde_json::from_str(&rng_allocator_map_json())
        .expect("CR733 RNG/allocator map fixture must be valid JSON");
    let rng_allocator_sites = rng_allocator_map["sites"]
        .as_array()
        .expect("CR733 RNG/allocator map must contain a sites array");
    let side_effect_map: Value = serde_json::from_str(&side_effect_map_json())
        .expect("CR733 side-effect map fixture must be valid JSON");
    let side_effect_sites = side_effect_map["sites"]
        .as_array()
        .expect("CR733 side-effect map must contain a sites array");

    let mut matrix_field_counts = BTreeMap::new();
    for entry in matrix_fields {
        let field = entry["field"]
            .as_str()
            .expect("each CR733 authority-matrix entry must name a field");
        *matrix_field_counts
            .entry(field.to_owned())
            .or_insert(0_usize) += 1;

        match entry["classification"]
            .as_str()
            .expect("each CR733 authority-matrix entry must have a classification")
        {
            "proposed_authority" => {
                assert!(
                    entry["final_authority"].as_str().is_some(),
                    "proposed authority {field:?} must name its final P2 seam"
                );
                assert!(
                    entry["command_family"].as_str().is_some(),
                    "proposed authority {field:?} must name its command family"
                );
                assert!(
                    entry["command_scopes"]
                        .as_array()
                        .is_some_and(|scopes| !scopes.is_empty()),
                    "proposed authority {field:?} must name at least one semantic scope"
                );
                assert!(
                    entry["composition_policy"].as_str().is_some(),
                    "proposed authority {field:?} must state its composition policy"
                );
            }
            "out_of_closure_clone" => {
                assert!(
                    entry["clone_site_ids"]
                        .as_array()
                        .is_some_and(|sites| !sites.is_empty()),
                    "out-of-closure field {field:?} must name its discarded clone sites"
                );
                assert!(
                    entry["provenance_ref"].as_str().is_some(),
                    "out-of-closure field {field:?} must point to clone provenance evidence"
                );
            }
            "derived" => {
                assert!(
                    entry["rebuild_entry"].as_str().is_some(),
                    "derived field {field:?} must name its rebuild entry"
                );
            }
            "blocked" => {
                assert!(
                    entry["blocker_reason"].as_str().is_some(),
                    "blocked field {field:?} must state its narrowed hard-stop reason"
                );
            }
            "out_of_reachable_closure" => {
                assert!(
                    entry["reason"].as_str().is_some(),
                    "out-of-reachable field {field:?} must state why it is outside the P0 closure"
                );
            }
            // The provenance journal (P1) is the recording sink itself: its
            // writes are the recording mechanism and must never receive a
            // command family (self-referential).
            "provenance_sink" => {
                assert!(
                    entry["reason"].as_str().is_some(),
                    "provenance-sink field {field:?} must state why it is never journaled"
                );
            }
            unexpected => panic!(
                "CR733 authority matrix field {field:?} has unsupported classification {unexpected:?}"
            ),
        }
    }

    for site in classified_sites {
        let field = site["field"]
            .as_str()
            .expect("each CR733 write-site record must name its field");
        match site["classification"]
            .as_str()
            .expect("each CR733 write-site record must have a classification")
        {
            "proposed_authority" => {
                assert!(
                    matrix_field_counts.contains_key(field),
                    "proposed write site for {field:?} must have a matrix field"
                );
            }
            "out_of_closure_clone" => {
                assert_eq!(
                    site["reroute_required"].as_bool(),
                    Some(false),
                    "discarded clone site for {field:?} must not be rerouted by P2"
                );
                let site_id = format!(
                    "{}:{}:{}:{}",
                    site["file"]
                        .as_str()
                        .expect("discarded clone site must name its file"),
                    site["line"]
                        .as_u64()
                        .expect("discarded clone site must name its line"),
                    site["fn"]
                        .as_str()
                        .expect("discarded clone site must name its enclosing function"),
                    site["pattern"]
                        .as_str()
                        .expect("discarded clone site must name its write pattern"),
                );
                assert!(
                    clone_site_ids.contains(&site_id),
                    "discarded clone site {site_id:?} must have source-read provenance"
                );
            }
            "derived" | "blocked" | "out_of_reachable_closure" | "provenance_sink" => {
                assert_eq!(
                    site["reroute_required"].as_bool(),
                    Some(false),
                    "non-rerouted write site for {field:?} must not be sent through P2"
                );
            }
            unexpected => panic!(
                "CR733 write-site record for {field:?} has unsupported classification {unexpected:?}"
            ),
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|path| path.parent())
        .expect("engine crate must be nested below the repository root");
    let output_path =
        std::env::temp_dir().join(format!("cr733-mutation-census-{}.json", std::process::id()));
    let _ = fs::remove_file(&output_path);

    let output = Command::new("python3")
        .arg(repo_root.join("scripts/cr733_mutation_census.py"))
        .arg("--json")
        .arg(&output_path)
        .current_dir(repo_root)
        .output()
        .expect("python3 must start the CR733 census generator");
    assert!(
        output.status.success(),
        "CR733 census generation failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    let census_text = fs::read_to_string(&output_path)
        .expect("successful CR733 census generation must produce its JSON output");
    fs::remove_file(&output_path).expect("remove temporary CR733 census output");
    let census: Value =
        serde_json::from_str(&census_text).expect("fresh CR733 census must be valid JSON");

    let mut census_fields = BTreeSet::new();
    let mut reachable_fields = BTreeSet::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
    {
        if site["family"].as_str() != Some("write") {
            continue;
        }
        let Some(field) = site["field"].as_str() else {
            continue;
        };
        census_fields.insert(field.to_owned());
        if site["reachable"].as_bool() == Some(true) {
            reachable_fields.insert(field.to_owned());
        }
    }

    let matrix_fields: BTreeSet<_> = matrix_field_counts.keys().cloned().collect();
    let missing: Vec<_> = census_fields.difference(&matrix_fields).cloned().collect();
    let nonexistent: Vec<_> = matrix_fields.difference(&census_fields).cloned().collect();
    assert!(
        missing.is_empty(),
        "fresh CR733 write-family fields missing from the authority matrix: {missing:?}"
    );
    assert!(
        nonexistent.is_empty(),
        "CR733 authority matrix references fields absent from the fresh census: {nonexistent:?}"
    );

    for field in &census_fields {
        assert_eq!(
            matrix_field_counts.get(field),
            Some(&1),
            "CR733 authority matrix must map write-family field {field:?} exactly once"
        );
    }
    for field in &reachable_fields {
        assert!(
            matrix_field_counts.contains_key(field),
            "new reachable CR733 write-family field {field:?} is unmapped"
        );
    }

    // A `landed` row's field is written, at every reachable site, only inside its final
    // authority or at one of its excluded clone sites, and the authority itself writes it.
    let mut landed_rows = 0;
    for entry in matrix["fields"]
        .as_array()
        .expect("CR733 authority matrix must contain a fields array")
        .iter()
        .filter(|entry| entry["authority_status"].as_str() == Some("landed"))
    {
        landed_rows += 1;
        let field = entry["field"].as_str().expect("landed row names its field");
        let authority = authority_fns(
            entry["final_authority"]
                .as_str()
                .expect("landed row names its final authority"),
        );
        let excluded: BTreeSet<(String, String)> = entry["excluded_clone_site_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| {
                let mut parts = id.as_str().expect("site ids are strings").splitn(4, ':');
                let file = parts.next().unwrap_or_default().to_owned();
                let function = parts.nth(1).unwrap_or_default().to_owned();
                (file, function)
            })
            .collect();
        // A row whose exclusions name receivers (`file:line:fn:receiver:pattern`) is checked at
        // every census site, keyed by `(file, fn, receiver)`; the rest at reachable `(file, fn)`.
        let receiver_excluded: BTreeSet<(String, String, String)> = entry
            ["excluded_non_gamestate_site_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| {
                let mut parts = id.as_str().expect("site ids are strings").splitn(5, ':');
                let file = parts.next().unwrap_or_default().to_owned();
                let function = parts.nth(1).unwrap_or_default().to_owned();
                let receiver = parts.next().unwrap_or_default().to_owned();
                (file, function, receiver)
            })
            .collect();
        let every_site = !receiver_excluded.is_empty();
        let sites: Vec<(String, String, String, bool)> = census["sites"]
            .as_array()
            .expect("fresh CR733 census must contain a sites array")
            .iter()
            .filter(|site| {
                site["family"].as_str() == Some("write")
                    && site["field"].as_str() == Some(field)
                    && (every_site || site["reachable"].as_bool() == Some(true))
            })
            .map(|site| {
                (
                    site["file"].as_str().unwrap_or_default().to_owned(),
                    site["fn"].as_str().unwrap_or_default().to_owned(),
                    site["receiver"].as_str().unwrap_or_default().to_owned(),
                    site["reachable"].as_bool() == Some(true),
                )
            })
            .collect();
        let stray: Vec<_> = sites
            .iter()
            .filter(|(file, function, receiver, _)| {
                !authority.contains(function)
                    && if every_site {
                        !receiver_excluded.contains(&(
                            file.clone(),
                            function.clone(),
                            receiver.clone(),
                        ))
                    } else {
                        !excluded.contains(&(file.clone(), function.clone()))
                    }
            })
            .map(|(file, function, receiver, _)| (file, function, receiver))
            .collect();
        assert!(
            stray.is_empty(),
            "landed field {field:?} is written outside its authority {authority:?}: {stray:?}"
        );
        assert!(
            sites
                .iter()
                .any(|(_, function, _, reachable)| *reachable && authority.contains(function)),
            "landed field {field:?} has no reachable write inside its authority {authority:?}"
        );
    }
    assert!(landed_rows > 0, "at least one CR733 matrix row is landed");

    // Everything below pins exact census counts and site identities (including
    // line numbers) for every scanned engine file. Running those pins
    // unconditionally would fail this test on any unrelated engine edit until
    // the fixtures are regenerated, red-locking shared CI. They are therefore
    // opt-in: the CR733 pipeline (and any future dedicated CI gate) sets
    // CR733_CENSUS_STRICT. The field-set ratchet above stays always-on — a new
    // reachable write-family field without a matrix row still fails everywhere.
    if std::env::var_os("CR733_CENSUS_STRICT").is_none() {
        return;
    }

    let summary = &census["summary"];
    assert_eq!(
        matrix["census"]["site_count"].as_u64(),
        Some(
            census["sites"]
                .as_array()
                .expect("fresh CR733 census must contain a sites array")
                .len() as u64
        ),
        "authority-matrix census site-count pin must match a fresh census"
    );
    for family in ["write", "rng", "allocator", "event_emission", "information"] {
        assert_eq!(
            matrix["census"]["family_counts"][family].as_u64(),
            summary["per_family_counts"][family].as_u64(),
            "authority-matrix census pin for {family:?} must match a fresh census"
        );
    }

    let mut expected_write_site_counts = BTreeMap::new();
    let mut classified_write_site_counts = BTreeMap::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
        .iter()
        .filter(|site| site["family"].as_str() == Some("write"))
    {
        *expected_write_site_counts
            .entry(write_site_identity(site))
            .or_insert(0_usize) += 1;
    }
    for site in classified_sites {
        *classified_write_site_counts
            .entry(write_site_identity(site))
            .or_insert(0_usize) += 1;
    }
    assert_eq!(
        classified_write_site_counts, expected_write_site_counts,
        "CR733 write-site classifications must mirror every fresh write-family census site exactly"
    );

    let mut expected_rng_allocator_counts = BTreeMap::new();
    let mut mapped_rng_allocator_counts = BTreeMap::new();
    let mut expected_side_effect_counts = BTreeMap::new();
    let mut mapped_side_effect_counts = BTreeMap::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
    {
        match site["family"].as_str() {
            Some("rng" | "allocator") => {
                *expected_rng_allocator_counts
                    .entry(non_write_site_identity(site))
                    .or_insert(0_usize) += 1;
            }
            Some("event_emission" | "information") => {
                *expected_side_effect_counts
                    .entry(non_write_site_identity(site))
                    .or_insert(0_usize) += 1;
            }
            Some("write") => {}
            other => panic!("unexpected CR733 census family {other:?}"),
        }
    }
    for entry in rng_allocator_sites {
        *mapped_rng_allocator_counts
            .entry(non_write_site_identity(&entry["site"]))
            .or_insert(0_usize) += 1;
    }
    for entry in side_effect_sites {
        *mapped_side_effect_counts
            .entry(non_write_site_identity(&entry["site"]))
            .or_insert(0_usize) += 1;
    }
    assert_eq!(
        mapped_rng_allocator_counts, expected_rng_allocator_counts,
        "CR733 RNG/allocator receipts must mirror every fresh census site exactly"
    );
    assert_eq!(
        mapped_side_effect_counts, expected_side_effect_counts,
        "CR733 event/information map must mirror every fresh census site exactly"
    );
}

/// One valid row, and the same row with one line changed or added.
#[test]
fn cr733_register_rejects_a_malformed_row() {
    let row = "monarch\tauthority_status\tproposed_p2_seam\n\
               monarch\tclassification\tproposed_authority\n\
               monarch\tcommand_family\tTurn/combat/game outcome\n\
               monarch\tcommand_scopes\tTurn transition\tset once\n\
               monarch\texcluded_clone_site_ids\t-\n\
               monarch\tpause\tno\n\
               monarch\tphase\t16c\n";
    let parse =
        |file: &str, text: String| parse_register(&BTreeMap::from([(file.to_owned(), text)]));
    let home = "turn-combat-game-outcome.txt";

    let rows = parse(home, row.to_owned()).expect("the unchanged row is valid");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["command_scopes"][0]["scope"], "set once");
    assert_eq!(rows[0]["excluded_clone_site_ids"], serde_json::json!([]));

    let landed = row.replace("proposed_p2_seam", "landed");
    assert!(parse(home, landed.replace("monarch\tphase\t16c\n", "")).is_ok());
    assert!(parse(home, row.replace("pause\tno", "pause\t15g")).is_ok());

    for (text, expected) in [
        (
            row.replace("monarch\tphase\t16c\n", ""),
            "`phase` must name",
        ),
        (row.replace("16c", "99z"), "`phase` must name"),
        (landed, "delete its `phase`"),
        (row.replace("monarch\tpause\tno\n", ""), "`pause` must be"),
        (row.replace("pause\tno", "pause\t16c"), "`pause` must be"),
        (row.replace("pause\tno", "pauses\tno"), "unknown fact"),
        (
            row.replace("\tphase\t16c", "\tpause\tyes"),
            "two values for pause",
        ),
        (row.replace("\tset once", ""), "a family and a scope"),
        (format!("{row}{row}"), "out of order or repeated"),
        (format!("{row}zones\n"), "is not field, fact, value"),
    ] {
        let error = parse(home, text).expect_err(expected);
        assert!(error.contains(expected), "{expected:?} not in {error:?}");
    }

    let error = parse("counters.txt", row.to_owned()).expect_err("the wrong file is rejected");
    assert!(error.contains("belongs in"), "{error}");
    let two_files = BTreeMap::from([
        (home.to_owned(), row.to_owned()),
        ("counters.txt".to_owned(), row.to_owned()),
    ]);
    let error = parse_register(&two_files).expect_err("a field has one file");
    assert!(error.contains("listed in both"), "{error}");
}
