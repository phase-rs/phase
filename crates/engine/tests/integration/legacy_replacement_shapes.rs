use engine::database::card_db::CardDatabase;

#[path = "../fixtures/legacy_replacement_witnesses.rs"]
mod witnesses;
use witnesses::{legacy_export, replacement_export, ReplacementWitnesses};

#[test]
fn card_export_preserves_bruvacs_legacy_mill_execute() {
    let db = CardDatabase::from_json_str(&legacy_export(replacement_export()))
        .expect("read legacy card export");
    let (mut runner, witnesses) = ReplacementWitnesses::stage(&db);
    witnesses.assert_mill(&mut runner);
}

#[test]
fn card_export_preserves_lightnings_legacy_filterless_stagger() {
    let db = CardDatabase::from_json_str(&legacy_export(replacement_export()))
        .expect("read legacy card export");
    let (mut runner, witnesses) = ReplacementWitnesses::stage(&db);
    witnesses.assert_stagger(&mut runner);
}
