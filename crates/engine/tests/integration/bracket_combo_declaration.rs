use engine::database::{BracketLists, CardDatabase, ComboTable};
use engine::game::{
    estimate_bracket_for_request, Barometer, BarometerAuthority, BracketEstimateRequest,
    ComboDeclaration, ComboWindow, CommanderBracketTier, PlayerDeckList,
};
use engine::starter_decks::DeckData;

#[test]
fn legacy_deck_json_without_the_field_deserializes_as_unanswered() {
    let player_deck: PlayerDeckList =
        serde_json::from_str(r#"{"main_deck":[],"commander":["Cmdr"]}"#).unwrap();
    let deck_data: DeckData =
        serde_json::from_str(r#"{"main_deck":[],"commander":["Cmdr"]}"#).unwrap();

    assert_eq!(player_deck.combo_declaration, ComboDeclaration::Undeclared);
    assert_ne!(
        player_deck.combo_declaration,
        ComboDeclaration::NoneIntended
    );
    assert_eq!(deck_data.combo_declaration, ComboDeclaration::Undeclared);
    assert_ne!(deck_data.combo_declaration, ComboDeclaration::NoneIntended);
}

#[test]
fn declaration_survives_deck_data_to_player_deck_list() {
    // B1–B3 bar every two-card combo since 2026-12-14, so a declared combo floors
    // to B4 whatever window a saved deck still carries.
    for window in [
        None,
        Some(ComboWindow::EarlyGame),
        Some(ComboWindow::LateGame),
    ] {
        let deck_data = DeckData {
            commander: vec!["Cmdr".to_string()],
            combo_declaration: ComboDeclaration::Intended { window },
            ..Default::default()
        };
        let json = serde_json::to_string(&deck_data).unwrap();
        let player_deck: PlayerDeckList = serde_json::from_str(&json).unwrap();

        assert_eq!(player_deck.combo_declaration, deck_data.combo_declaration);

        let request = BracketEstimateRequest {
            deck: player_deck,
            declared_tier: None,
        };
        let db = CardDatabase::default().with_bracket_lists(BracketLists::from_pairs("t", &[]));
        let estimate = estimate_bracket_for_request(&request, &db, &ComboTable::default()).unwrap();

        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Optimized,
            "window {window:?}"
        );
        assert_eq!(
            estimate.barometers[&Barometer::TwoCardCombos],
            BarometerAuthority::DeckOwner
        );
    }
}
