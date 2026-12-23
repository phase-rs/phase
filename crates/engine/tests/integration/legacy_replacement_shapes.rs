use engine::database::card_db::CardDatabase;

#[path = "../fixtures/legacy_replacement_witnesses.rs"]
mod witnesses;
use witnesses::{legacy_export, replacement_export, ReplacementWitnesses};

#[test]
fn card_export_preserves_bruvacs_legacy_mill_execute() {
    // The reader the browser loads card data with (`install_card_database`).
    let db = CardDatabase::from_export_bytes(legacy_export(replacement_export()).into_bytes())
        .expect("read legacy card export");
    let (mut runner, witnesses) = ReplacementWitnesses::stage(&db);
    witnesses.assert_mill(&mut runner);
}

#[test]
fn card_export_preserves_lightnings_legacy_filterless_stagger() {
    // The reader the browser loads card data with (`install_card_database`).
    let db = CardDatabase::from_export_bytes(legacy_export(replacement_export()).into_bytes())
        .expect("read legacy card export");
    let (mut runner, witnesses) = ReplacementWitnesses::stage(&db);
    witnesses.assert_stagger(&mut runner);
}
