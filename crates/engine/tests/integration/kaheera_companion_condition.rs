//! Kaheera's printed restriction through raw MTGJSON loading and deck admission.

use std::path::Path;
use std::sync::OnceLock;

use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_loading::{
    load_deck_into_state, resolve_deck_list, DeckList, PlayerDeckList,
};
use engine::game::deck_validation::companion_eligibility_for_deck;
use engine::game::engine::EngineError;
use engine::game::scenario::GameRunner;
use engine::game::start_game_with_starting_player;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CompanionChoiceSource, CompanionDeclaration, CompanionRevealChoice, GameState, WaitingFor,
};
use engine::types::PlayerId;
use serde_json::Value;

const KAHEERA: &str = "Kaheera, the Orphanguard";
const GRIST: &str = "Grist, the Hunger Tide";
const HELIOD: &str = "Heliod, Sun-Crowned";
const OBOSH: &str = "Obosh, the Preypiercer";
const PLAINS: &str = "Plains";
const P0: PlayerId = PlayerId(0);
const CAT: &str = "Savannah Lions";
const SPELL: &str = "Giant Growth";
const OFF_TYPE: &str = "Llanowar Elves";
const CHANGELING: &str = "Universal Automaton";
const SUBTYPE_CDA: &str = "Mistform Ultimus";
const CONDITIONAL_GRANT: &str = "Omo, Queen of Vesuva";
const CAT_COMMANDER: &str = "Arahbo, Roar of the World";
const OFF_TYPE_COMMANDER: &str = "Saffi Eriksdotter";

fn database() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        let raw = CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("raw Oracle fixture");
        let parsed = raw.export_subset_json(&[KAHEERA, GRIST, PLAINS].map(str::to_owned).into());
        let fixtures = crate::support::shared_card_db().expect("integration card fixture");
        let exported = fixtures.export_subset_json(
            &[
                CAT,
                SPELL,
                OFF_TYPE,
                CHANGELING,
                SUBTYPE_CDA,
                CONDITIONAL_GRANT,
                CAT_COMMANDER,
                OFF_TYPE_COMMANDER,
                OBOSH,
                HELIOD,
            ]
            .map(str::to_owned)
            .into(),
        );
        let parsed: serde_json::Map<String, Value> = serde_json::from_str(&parsed).unwrap();
        let mut exported: serde_json::Map<String, Value> = serde_json::from_str(&exported).unwrap();
        exported.extend(parsed);
        CardDatabase::from_json_str(&Value::Object(exported).to_string()).unwrap()
    })
}

fn eligible(deck: &[&str], commander: Option<&str>) -> Option<bool> {
    let db = database();
    for name in deck.iter().copied().chain(commander) {
        assert!(
            db.get_face_by_name(name).is_some(),
            "missing fixture {name}"
        );
    }
    companion_eligibility_for_deck(
        db,
        &deck
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
        &commander.map(str::to_owned).into_iter().collect::<Vec<_>>(),
        commander.is_some(),
        KAHEERA,
        60,
    )
}

#[test]
fn kaheera_checks_only_creature_cards_against_the_allowed_types() {
    assert_eq!(eligible(&[CAT, SPELL], None), Some(true));
    assert_eq!(eligible(&[CAT, SPELL, OFF_TYPE], None), Some(false));
}

#[test]
fn kaheera_accepts_changeling_and_printed_all_creature_types_cdas() {
    assert_eq!(
        eligible(&[CAT, CHANGELING], None),
        Some(true),
        "{CHANGELING}"
    );
    assert_eq!(
        eligible(&[CAT, SUBTYPE_CDA], None),
        Some(true),
        "{SUBTYPE_CDA}"
    );
    assert_eq!(
        eligible(&[CAT, CONDITIONAL_GRANT], None),
        Some(false),
        "{CONDITIONAL_GRANT}"
    );
}

#[test]
fn kaheera_checks_the_commander_as_part_of_the_starting_deck() {
    let main = &[CAT, SPELL];
    assert_eq!(eligible(main, Some(CAT_COMMANDER)), Some(true));
    assert_eq!(eligible(main, Some(OFF_TYPE_COMMANDER)), Some(false));
}

fn start_modern_game(card: &str, sideboard: &[&str]) -> GameRunner {
    let mut main_deck = vec![PLAINS.to_owned(); 59];
    main_deck.push(card.to_owned());
    let list = DeckList {
        player: PlayerDeckList {
            main_deck,
            sideboard: sideboard.iter().map(|name| (*name).to_owned()).collect(),
            ..Default::default()
        },
        opponent: PlayerDeckList {
            main_deck: vec![PLAINS.to_owned(); 60],
            ..Default::default()
        },
        ..Default::default()
    };
    let payload = resolve_deck_list(database(), &ComboTable::default(), &list);
    assert_eq!(
        payload
            .player
            .main_deck
            .iter()
            .map(|entry| entry.count)
            .sum::<u32>(),
        60
    );
    assert!(payload
        .player
        .main_deck
        .iter()
        .any(|entry| entry.card.name == card));
    for name in sideboard {
        assert!(payload
            .player
            .sideboard
            .iter()
            .any(|entry| entry.card.name == *name));
    }
    let mut state = GameState::new(FormatConfig::modern(), 2, 42);
    load_deck_into_state(&mut state, &payload);
    start_game_with_starting_player(&mut state, P0);
    GameRunner::from_state(state)
}

fn kaheera_offer() -> CompanionRevealChoice {
    CompanionRevealChoice {
        name: KAHEERA.to_owned(),
        source: CompanionChoiceSource::Sideboard { index: 0 },
    }
}

// CR 113.6c + CR 702.139a: Grist is an Insect creature card before the
// game begins, so the starting deck fails Kaheera's condition.
#[test]
fn kaheera_offer_checks_grists_pregame_creature_type() {
    let cat_game = start_modern_game(CAT, &[KAHEERA]);
    assert_eq!(
        cat_game.state().waiting_for,
        WaitingFor::CompanionReveal {
            player: P0,
            eligible_companions: vec![kaheera_offer()],
        }
    );

    let grist_game = start_modern_game(GRIST, &[KAHEERA]);
    assert!(matches!(
        grist_game.state().waiting_for,
        WaitingFor::MulliganDecision { .. }
    ));
}

// CR 113.6: Heliod's type-changing static only functions on the battlefield.
#[test]
fn kaheera_offer_ignores_heliods_battlefield_only_type_change() {
    let heliod_game = start_modern_game(HELIOD, &[KAHEERA]);
    assert!(
        matches!(
            heliod_game.state().waiting_for,
            WaitingFor::MulliganDecision { .. }
        ),
        "Heliod is a God creature card in the starting deck, got {:?}",
        heliod_game.state().waiting_for
    );
}

#[test]
fn kaheera_declaration_checks_grists_pregame_creature_type() {
    let declare = || GameAction::DeclareCompanion {
        choice: CompanionDeclaration::Reveal(kaheera_offer()),
    };

    let mut cat_game = start_modern_game(CAT, &[KAHEERA]);
    let result = cat_game
        .act(declare())
        .expect("Kaheera is eligible with a Cat");
    assert!(matches!(
        result.waiting_for,
        WaitingFor::MulliganDecision { .. }
    ));
    assert!(cat_game.state().players[0]
        .companion
        .as_ref()
        .is_some_and(|companion| companion.card.card.name == KAHEERA));

    let mut grist_game = start_modern_game(GRIST, &[KAHEERA, OBOSH]);
    let WaitingFor::CompanionReveal {
        player,
        eligible_companions,
    } = &grist_game.state().waiting_for
    else {
        panic!("Obosh must trigger a companion offer");
    };
    assert_eq!(*player, P0);
    assert_eq!(eligible_companions.len(), 1);
    assert_eq!(eligible_companions[0].name, OBOSH);
    let kaheera_index = grist_game
        .state()
        .deck_pools
        .iter()
        .find(|pool| pool.player == P0)
        .unwrap()
        .current_sideboard
        .iter()
        .position(|entry| entry.card.name == KAHEERA)
        .unwrap();
    assert!(
        matches!(
            grist_game.act(GameAction::DeclareCompanion {
                choice: CompanionDeclaration::Reveal(CompanionRevealChoice {
                    name: KAHEERA.to_owned(),
                    source: CompanionChoiceSource::Sideboard { index: kaheera_index },
                }),
            }),
            Err(EngineError::InvalidAction(message)) if message == "Companion choice was not offered"
        ),
        "the declaration handler must reject Kaheera during Obosh's offer"
    );
    assert!(grist_game.state().players[0].companion.is_none());
}
