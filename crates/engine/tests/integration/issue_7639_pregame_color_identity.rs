//! Regression for phase-rs/phase#7639: a commander that chooses its color before the game
//! begins counts that color in its color identity, during deck construction and in the game.
//!
//! CR 903.4b, in full: "If a commander has a static ability that causes a player to choose its
//! color before the game begins, that choice applies during deck construction and throughout
//! the game, even as the commander changes zones. That choice affects the commander's color
//! identity. The player reveals that choice as they put their commander into the command zone
//! before the game begins. See rules 103.2c and 607.2p." Clara Oswald, The Prismatic Piper and
//! Faceless One print that ability: "If ~ is your commander, choose a color before the game
//! begins. ~ is the chosen color."
//!
//! The deck's own cards fix the choice. The colors a deck needs beyond its commanders' printed
//! identity are the colors those commanders chose, when they fit the number of choices. A deck
//! that needs more colors than its commanders choose is illegal. Which choice its report then
//! assumes is this engine's reporting policy, not a rule: the choice that admits the most card
//! copies, ties going to the earlier WUBRG color list. Every row that pins that policy says so.
//! A choice the deck leaves open adds no color; asking the player for it is phase-rs/phase#5819.
//!
//! The starting deck fixes the choice first, since every card in it must fit (CR 903.5c). A
//! companion is a card outside the game (CR 702.139a), so it joins the choice only when one
//! choice covers it and the starting deck together; otherwise it is neither offered nor
//! accepted (CR 903.11a). Deck construction, the deck-load latch and the pre-game companion
//! offer all apply that rule. A starting deck no choice makes legal leaves no choice open: the
//! choice its report assumes admits no companion that needs a chosen color.
//!
//! Every card is built here through the card-data build (`build_oracle_face`) from its verbatim
//! MTGJSON `AtomicCards.json` 5.3.0+20261129 record, with that record's legalities. The shared
//! integration fixture is neither read nor written: its rows for the three choosers predate the
//! `pregame_color_choice` marker.

use std::collections::BTreeSet;
use std::num::NonZeroU8;
use std::sync::OnceLock;

use engine::ai_support::legal_actions;
use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::database::{CardDatabase, ComboTable};
use engine::game::commander::commander_color_identity;
use engine::game::companion::{
    check_companion_reveal, companion_starting_deck, companion_starting_deck_from_decklist,
    validate_companion_condition,
};
use engine::game::deck_loading::{
    load_deck_into_state, resolve_deck_list, resolve_player_deck_list, DeckList, PlayerDeckList,
};
use engine::game::deck_validation::{
    companion_candidates, evaluate_deck_compatibility, evaluate_deck_format_gate,
    DeckCompatibilityRequest, DeckCompatibilityResult, DeckFormatGateResult,
};
use engine::game::match_flow::{handle_choose_play_draw, handle_submit_sideboard};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::game::{
    apply, filter_state_for_viewer, rehydrate_game_from_card_db, start_game_with_starting_player,
};
use engine::types::actions::GameAction;
use engine::types::format::{FormatConfig, GameFormat, PregameColorChoice, SelectedFormat};
use engine::types::game_state::{
    CompanionChoiceSource, CompanionDeclaration, CompanionRevealChoice, GameState, PlayerDeckPool,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::CompanionCondition;
use engine::types::mana::ManaColor::{self, Black, Blue, Green, Red, White};
use engine::types::match_config::{DeckCardCount, MatchPhase, MatchType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};

const CLARA: &str = "Clara Oswald";
const PIPER: &str = "The Prismatic Piper";
const FACELESS_ONE: &str = "Faceless One";
const SECOND_DOCTOR: &str = "The Second Doctor";
const SARAH_JANE: &str = "Sarah Jane Smith";
const GUILD_ARTISAN: &str = "Guild Artisan";
const WALL_OF_BLOSSOMS: &str = "Wall of Blossoms";
const GRIZZLY_BEARS: &str = "Grizzly Bears";
const ARCADES: &str = "Arcades, the Strategist";
const DURESS: &str = "Duress";
const PUTREFY: &str = "Putrefy";
const LIGHTNING_BOLT: &str = "Lightning Bolt";
const LIGHTNING_HELIX: &str = "Lightning Helix";
const DIMIR_CHARM: &str = "Dimir Charm";
const GYRUDA: &str = "Gyruda, Doom of Depths";
const OBOSH: &str = "Obosh, the Preypiercer";
const WASTES: &str = "Wastes";
const FOREST: &str = "Forest";
const ARCANE_SIGNET: &str = "Arcane Signet";
const LLANOWAR_ELVES: &str = "Llanowar Elves";

/// CR 702.124m: Clara Oswald's Doctor's companion pairs her with The Second Doctor, a legendary
/// Time Lord Doctor with no other creature types.
const DOCTOR_AND_CLARA: [&str; 2] = [SECOND_DOCTOR, CLARA];
/// The same pairing with Sarah Jane Smith, a Doctor's companion that chooses no color.
const DOCTOR_AND_SARAH_JANE: [&str; 2] = [SECOND_DOCTOR, SARAH_JANE];
/// CR 702.124k: Faceless One chooses a Background, and Guild Artisan is one.
const FACELESS_ONE_AND_GUILD_ARTISAN: [&str; 2] = [FACELESS_ONE, GUILD_ARTISAN];
/// CR 903.13e: a Commander Draft player may have two The Prismatic Piper as commanders.
const TWO_PIPERS: [&str; 2] = [PIPER, PIPER];
/// Cards whose only color outside The Second Doctor's white-blue identity is green. Arcades is
/// green, white and blue, so a choice that counted all its colors would need three.
const GREEN_CARDS: [&str; 3] = [WALL_OF_BLOSSOMS, GRIZZLY_BEARS, ARCADES];

/// The CR 903.5c reason the commander validators give for a card outside the identity.
const IDENTITY_REASON: &str = "Cards outside commander's color identity";

/// Every card the rows use, built through the card-data build from its MTGJSON record. Each
/// record's `legalities` sit beside its serialized face, as the card-data export writes them,
/// so the validators read each format's real legality.
fn card_db() -> &'static CardDatabase {
    static DATABASE: OnceLock<CardDatabase> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let mut export = Map::new();
        for record in mtgjson_records() {
            let legalities = record["legalities"].clone();
            let atomic: AtomicCard =
                serde_json::from_value(record).expect("an MTGJSON-shaped record deserializes");
            let face = build_oracle_face(&atomic, None);
            let mut entry = serde_json::to_value(&face).expect("a card face serializes");
            entry["legalities"] = legalities;
            export.insert(face.name.to_lowercase(), entry);
        }
        CardDatabase::from_json_str(&Value::Object(export).to_string())
            .expect("the test card export loads")
    })
}

/// The verbatim MTGJSON `AtomicCards.json` 5.3.0+20261129 record of every card the rows use.
/// `identifiers` is emptied: the build reads none of it here.
fn mtgjson_records() -> Vec<Value> {
    vec![
        json!({
            "name": "Clara Oswald",
            "manaCost": "{6}",
            "manaValue": 6.0,
            "colors": [],
            "colorIdentity": [],
            "type": "Legendary Creature — Human Advisor",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Human", "Advisor"],
            "keywords": ["Doctor's companion", "Impossible Girl"],
            "power": "2",
            "toughness": "6",
            "text": "Impossible Girl — If Clara Oswald is your commander, choose a color before the game begins. Clara Oswald is the chosen color.\nIf a triggered ability of a Doctor you control triggers, that ability triggers an additional time.\nDoctor's companion (You can have two commanders if the other is the Doctor.)",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "The Prismatic Piper",
            "manaCost": "{5}",
            "manaValue": 5.0,
            "colors": [],
            "colorIdentity": [],
            "type": "Legendary Creature — Shapeshifter",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Shapeshifter"],
            "keywords": ["Partner"],
            "power": "3",
            "toughness": "3",
            "text": "If The Prismatic Piper is your commander, choose a color before the game begins. The Prismatic Piper is the chosen color.\nPartner (You can have two commanders if both have partner.)",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Faceless One",
            "manaCost": "{5}",
            "manaValue": 5.0,
            "colors": [],
            "colorIdentity": [],
            "type": "Legendary Enchantment Creature — Background",
            "supertypes": ["Legendary"],
            "types": ["Enchantment", "Creature"],
            "subtypes": ["Background"],
            "keywords": ["Choose a background"],
            "power": "3",
            "toughness": "3",
            "text": "If Faceless One is your commander, choose a color before the game begins. Faceless One is the chosen color.\nChoose a Background (You can have a Background as a second commander.)",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "The Second Doctor",
            "manaCost": "{2}{W}{U}",
            "manaValue": 4.0,
            "colors": ["U", "W"],
            "colorIdentity": ["U", "W"],
            "type": "Legendary Creature — Time Lord Doctor",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Time Lord", "Doctor"],
            "keywords": ["How Civil of You"],
            "power": "2",
            "toughness": "4",
            "text": "Players have no maximum hand size.\nHow Civil of You — At the beginning of your end step, each player may draw a card. Each opponent who does can't attack you or permanents you control during their next turn.",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Sarah Jane Smith",
            "manaCost": "{1}{W}",
            "manaValue": 2.0,
            "colors": ["W"],
            "colorIdentity": ["W"],
            "type": "Legendary Creature — Human Detective",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Human", "Detective"],
            "keywords": ["Doctor's companion", "Investigate"],
            "power": "2",
            "toughness": "1",
            "text": "Whenever you cast a historic spell, investigate. This ability triggers only once each turn. (Artifacts, legendaries, and Sagas are historic. To investigate, create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")\nDoctor's companion (You can have two commanders if the other is the Doctor.)",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Guild Artisan",
            "manaCost": "{1}{R}",
            "manaValue": 2.0,
            "colors": ["R"],
            "colorIdentity": ["R"],
            "type": "Legendary Enchantment — Background",
            "supertypes": ["Legendary"],
            "types": ["Enchantment"],
            "subtypes": ["Background"],
            "keywords": ["Treasure"],
            "text": "Commander creatures you own have \"Whenever this creature attacks a player, if no opponent has more life than that player, you create two Treasure tokens.\" (They're artifacts with \"{T}, Sacrifice this token: Add one mana of any color.\")",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal",
                "oathbreaker": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Wall of Blossoms",
            "manaCost": "{1}{G}",
            "manaValue": 2.0,
            "colors": ["G"],
            "colorIdentity": ["G"],
            "type": "Creature — Plant Wall",
            "supertypes": [],
            "types": ["Creature"],
            "subtypes": ["Plant", "Wall"],
            "keywords": ["Defender"],
            "power": "0",
            "toughness": "4",
            "text": "Defender\nWhen this creature enters, draw a card.",
            "leadershipSkills": {
                "brawl": false, "commander": false, "oathbreaker": false,
                "pauper_commander": true, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "predh": "Legal",
                "premodern": "Legal", "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Grizzly Bears",
            "manaCost": "{1}{G}",
            "manaValue": 2.0,
            "colors": ["G"],
            "colorIdentity": ["G"],
            "type": "Creature — Bear",
            "supertypes": [],
            "types": ["Creature"],
            "subtypes": ["Bear"],
            "power": "2",
            "toughness": "2",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "oldschool": "Legal",
                "pauper": "Legal", "paupercommander": "Legal", "predh": "Legal",
                "premodern": "Legal", "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Arcades, the Strategist",
            "manaCost": "{1}{G}{W}{U}",
            "manaValue": 4.0,
            "colors": ["G", "U", "W"],
            "colorIdentity": ["G", "U", "W"],
            "type": "Legendary Creature — Elder Dragon",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Elder", "Dragon"],
            "keywords": ["Flying", "Vigilance"],
            "power": "3",
            "toughness": "5",
            "text": "Flying, vigilance\nWhenever a creature you control with defender enters, draw a card.\nEach creature you control with defender assigns combat damage equal to its toughness rather than its power and can attack as though it didn't have defender.",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "penny": "Legal", "pioneer": "Legal",
                "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Duress",
            "manaCost": "{B}",
            "manaValue": 1.0,
            "colors": ["B"],
            "colorIdentity": ["B"],
            "type": "Sorcery",
            "supertypes": [],
            "types": ["Sorcery"],
            "subtypes": [],
            "text": "Target opponent reveals their hand. You choose a noncreature, nonland card from it. That player discards that card.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "alchemy": "Legal", "brawl": "Legal", "commander": "Legal",
                "competitivebrawl": "Legal", "duel": "Legal", "future": "Legal",
                "gladiator": "Legal", "historic": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "pauper": "Legal", "paupercommander": "Legal",
                "penny": "Legal", "pioneer": "Legal", "predh": "Legal", "premodern": "Legal",
                "standard": "Legal", "standardbrawl": "Legal", "timeless": "Legal",
                "vintage": "Legal"
            }
        }),
        json!({
            "name": "Putrefy",
            "manaCost": "{1}{B}{G}",
            "manaValue": 3.0,
            "colors": ["B", "G"],
            "colorIdentity": ["B", "G"],
            "type": "Instant",
            "supertypes": [],
            "types": ["Instant"],
            "subtypes": [],
            "text": "Destroy target artifact or creature. It can't be regenerated.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "penny": "Legal", "pioneer": "Legal",
                "predh": "Legal", "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Lightning Bolt",
            "manaCost": "{R}",
            "manaValue": 1.0,
            "colors": ["R"],
            "colorIdentity": ["R"],
            "type": "Instant",
            "supertypes": [],
            "types": ["Instant"],
            "subtypes": [],
            "text": "Lightning Bolt deals 3 damage to any target.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Banned", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "oldschool": "Legal",
                "pauper": "Legal", "paupercommander": "Legal", "predh": "Legal",
                "premodern": "Legal", "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Lightning Helix",
            "manaCost": "{R}{W}",
            "manaValue": 2.0,
            "colors": ["R", "W"],
            "colorIdentity": ["R", "W"],
            "type": "Instant",
            "supertypes": [],
            "types": ["Instant"],
            "subtypes": [],
            "text": "Lightning Helix deals 3 damage to any target and you gain 3 life.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "pioneer": "Legal", "predh": "Legal",
                "standard": "Legal", "standardbrawl": "Legal", "timeless": "Legal",
                "vintage": "Legal"
            }
        }),
        json!({
            "name": "Dimir Charm",
            "manaCost": "{U}{B}",
            "manaValue": 2.0,
            "colors": ["B", "U"],
            "colorIdentity": ["B", "U"],
            "type": "Instant",
            "supertypes": [],
            "types": ["Instant"],
            "subtypes": [],
            "text": "Choose one —\n• Counter target sorcery spell.\n• Destroy target creature with power 2 or less.\n• Look at the top three cards of target player's library. Put one back and the rest into that player's graveyard.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "commander": "Legal", "duel": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "penny": "Legal", "pioneer": "Legal",
                "vintage": "Legal"
            }
        }),
        json!({
            "name": "Gyruda, Doom of Depths",
            "manaCost": "{4}{U/B}{U/B}",
            "manaValue": 6.0,
            "colors": ["B", "U"],
            "colorIdentity": ["B", "U"],
            "type": "Legendary Creature — Demon Kraken",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Demon", "Kraken"],
            "keywords": ["Companion", "Mill"],
            "power": "6",
            "toughness": "6",
            "text": "Companion — Your starting deck contains only cards with even mana values. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nWhen Gyruda enters, each player mills four cards. Put a creature card with an even mana value from among the milled cards onto the battlefield under your control.",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "penny": "Legal", "pioneer": "Legal",
                "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Wastes",
            "manaValue": 0.0,
            "colors": [],
            "colorIdentity": [],
            "type": "Basic Land",
            "supertypes": ["Basic"],
            "types": ["Land"],
            "subtypes": [],
            "text": "{T}: Add {C}.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "alchemy": "Legal", "brawl": "Legal", "commander": "Legal",
                "competitivebrawl": "Legal", "duel": "Legal", "future": "Legal",
                "gladiator": "Legal", "historic": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "pauper": "Legal", "paupercommander": "Legal",
                "pioneer": "Legal", "standard": "Legal", "standardbrawl": "Legal",
                "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Arcane Signet",
            "manaCost": "{2}",
            "manaValue": 2.0,
            "colors": [],
            "colorIdentity": [],
            "type": "Artifact",
            "supertypes": [],
            "types": ["Artifact"],
            "subtypes": [],
            "text": "{T}: Add one mana of any color in your commander's color identity.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "alchemy": "Legal", "brawl": "Legal", "commander": "Legal",
                "competitivebrawl": "Legal", "duel": "Legal", "gladiator": "Legal",
                "historic": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "pauper": "Legal", "paupercommander": "Legal",
                "pioneer": "Legal", "standardbrawl": "Legal", "timeless": "Legal",
                "vintage": "Legal"
            }
        }),
        json!({
            "name": "Llanowar Elves",
            "manaCost": "{G}",
            "manaValue": 1.0,
            "colors": ["G"],
            "colorIdentity": ["G"],
            "type": "Creature — Elf Druid",
            "supertypes": [],
            "types": ["Creature"],
            "subtypes": ["Elf", "Druid"],
            "power": "1",
            "toughness": "1",
            "text": "{T}: Add {G}.",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "alchemy": "Legal", "brawl": "Legal", "commander": "Legal",
                "competitivebrawl": "Legal", "duel": "Legal", "future": "Legal",
                "gladiator": "Legal", "historic": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "oldschool": "Legal", "pauper": "Legal",
                "paupercommander": "Legal", "pioneer": "Legal", "predh": "Legal",
                "premodern": "Legal", "standard": "Legal", "standardbrawl": "Legal",
                "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Obosh, the Preypiercer",
            "manaCost": "{3}{B/R}{B/R}",
            "manaValue": 5.0,
            "colors": ["B", "R"],
            "colorIdentity": ["B", "R"],
            "type": "Legendary Creature — Hellion Horror",
            "supertypes": ["Legendary"],
            "types": ["Creature"],
            "subtypes": ["Hellion", "Horror"],
            "keywords": ["Companion", "Double"],
            "power": "3",
            "toughness": "5",
            "text": "Companion — Your starting deck contains only cards with odd mana values and land cards. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nIf a source you control with an odd mana value would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.",
            "leadershipSkills": {
                "brawl": false, "commander": true, "oathbreaker": false,
                "pauper_commander": false, "predh": false
            },
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "brawl": "Legal", "commander": "Legal", "competitivebrawl": "Legal",
                "duel": "Legal", "gladiator": "Legal", "historic": "Legal", "legacy": "Legal",
                "modern": "Legal", "oathbreaker": "Legal", "penny": "Legal", "pioneer": "Legal",
                "timeless": "Legal", "vintage": "Legal"
            }
        }),
        json!({
            "name": "Forest",
            "manaValue": 0.0,
            "colors": [],
            "colorIdentity": ["G"],
            "type": "Basic Land — Forest",
            "supertypes": ["Basic"],
            "types": ["Land"],
            "subtypes": ["Forest"],
            "text": "({T}: Add {G}.)",
            "layout": "normal",
            "identifiers": {},
            "legalities": {
                "alchemy": "Legal", "brawl": "Legal", "commander": "Legal",
                "competitivebrawl": "Legal", "duel": "Legal", "future": "Legal",
                "gladiator": "Legal", "historic": "Legal", "legacy": "Legal", "modern": "Legal",
                "oathbreaker": "Legal", "oldschool": "Legal", "pauper": "Legal",
                "paupercommander": "Legal", "penny": "Legal", "pioneer": "Legal",
                "predh": "Legal", "premodern": "Legal", "standard": "Legal",
                "standardbrawl": "Legal", "timeless": "Legal", "vintage": "Legal"
            }
        }),
    ]
}

/// One seat's decklist. The validator rows submit it as a request, and the game rows load it
/// through the production name-list path.
struct Deck {
    commanders: Vec<&'static str>,
    main: Vec<String>,
    companion: Vec<&'static str>,
}

impl Deck {
    /// `commanders` with `cards` in order, padded with Wastes to `size` main-deck cards.
    fn new(commanders: &[&'static str], cards: &[&'static str], size: usize) -> Self {
        let mut main: Vec<String> = cards.iter().map(|name| name.to_string()).collect();
        main.resize(size, WASTES.to_string());
        Self {
            commanders: commanders.to_vec(),
            main,
            companion: Vec::new(),
        }
    }

    /// This deck as a deck-construction request for `format`.
    fn request(&self, format: GameFormat) -> DeckCompatibilityRequest {
        DeckCompatibilityRequest {
            main_deck: self.main.clone(),
            commander: self
                .commanders
                .iter()
                .map(|name| name.to_string())
                .collect(),
            companion: self.companion.iter().map(|name| name.to_string()).collect(),
            selected_format: Some(SelectedFormat::Tag(format)),
            ..Default::default()
        }
    }

    /// This deck as one seat's name list, the shape a game is created from.
    fn list(&self) -> PlayerDeckList {
        PlayerDeckList {
            main_deck: self.main.clone(),
            commander: self
                .commanders
                .iter()
                .map(|name| name.to_string())
                .collect(),
            companion: self.companion.iter().map(|name| name.to_string()).collect(),
            ..Default::default()
        }
    }
}

/// A request's three verdicts: the full validator, its summary twin and the game-creation gate.
struct Verdicts {
    full: DeckCompatibilityResult,
    summary: DeckCompatibilityResult,
    gate: DeckFormatGateResult,
}

impl Verdicts {
    /// Runs `request` through all three.
    fn of(request: &DeckCompatibilityRequest) -> Self {
        let summary_request = DeckCompatibilityRequest {
            summary_only: true,
            ..request.clone()
        };
        Self {
            full: evaluate_deck_compatibility(card_db(), request),
            summary: evaluate_deck_compatibility(card_db(), &summary_request),
            gate: evaluate_deck_format_gate(card_db(), request),
        }
    }

    /// Asserts that every verdict admits the deck.
    fn assert_compatible(&self, context: &str) {
        assert_eq!(
            self.full.selected_format_compatible,
            Some(true),
            "{context}: the full validator refused it: {:?}",
            self.full.selected_format_reasons
        );
        assert_eq!(
            self.summary.selected_format_compatible,
            Some(true),
            "{context}: the summary twin refused it: {:?}",
            self.summary.selected_format_reasons
        );
        assert!(
            self.gate.compatible,
            "{context}: the game-creation gate refused it: {:?}",
            self.gate.reasons
        );
    }

    /// Asserts that every verdict refuses the deck: the full validator and the gate for exactly
    /// `full_reasons`, and the summary twin for its first violation, `summary_reason`.
    fn assert_refused(&self, context: &str, full_reasons: &[&str], summary_reason: &str) {
        assert_eq!(
            self.full.selected_format_compatible,
            Some(false),
            "{context}"
        );
        assert_eq!(
            self.full.selected_format_reasons, full_reasons,
            "{context}: the full validator"
        );
        assert_eq!(
            self.summary.selected_format_compatible,
            Some(false),
            "{context}"
        );
        assert_eq!(
            self.summary.selected_format_reasons,
            [summary_reason],
            "{context}: the summary twin"
        );
        assert!(!self.gate.compatible, "{context}: the game-creation gate");
        assert_eq!(
            self.gate.reasons, full_reasons,
            "{context}: the game-creation gate"
        );
    }
}

/// Loads `player`, `opponent` and then `ai_decks` through the production name-list path:
/// `resolve_deck_list`, then `load_deck_into_state`. Every seat after the first two loads as
/// an AI deck, as a session seats the third and fourth players of a Commander pod.
fn loaded(format: FormatConfig, player: &Deck, opponent: &Deck, ai_decks: &[&Deck]) -> GameState {
    let list = DeckList {
        player: player.list(),
        opponent: opponent.list(),
        ai_decks: ai_decks.iter().map(|deck| deck.list()).collect(),
        ..Default::default()
    };
    let payload = resolve_deck_list(card_db(), &ComboTable::default(), &list);
    let player_count =
        u8::try_from(2 + ai_decks.len()).expect("a test table seats at most four players");
    let mut state = GameState::new(format, player_count, 42);
    load_deck_into_state(&mut state, &payload);
    state
}

/// `player`'s deck pool.
fn pool_of(state: &GameState, player: PlayerId) -> &PlayerDeckPool {
    state
        .deck_pools
        .iter()
        .find(|pool| pool.player == player)
        .expect("every seat in these games holds its own deck pool")
}

/// `player`'s commander color identity, as every in-game reader receives it: Arcane Signet,
/// Command Tower and Commander's Plate among them.
fn identity(state: &GameState, player: PlayerId) -> BTreeSet<ManaColor> {
    commander_color_identity(state, player)
        .into_iter()
        .collect()
}

/// Whether the engine offers to cast `spell` as its legal actions stand.
fn cast_offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// P0 in its precombat main phase with Arcane Signet in play and Llanowar Elves in hand. The
/// deck pools are the ones `load_deck_into_state` wrote for `deck`, copied over the scenario's
/// wholesale, so the latch is the value the deck load computed and none is written by hand.
/// Returns the runner, the Signet and the Elves.
fn signet_board(deck: &Deck) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let signet = scenario.add_real_card(P0, ARCANE_SIGNET, Zone::Battlefield, card_db());
    let elves = scenario.add_real_card(P0, LLANOWAR_ELVES, Zone::Hand, card_db());
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), card_db());
    let empty_seat = Deck::new(&[], &[], 0);
    runner.state_mut().deck_pools =
        loaded(FormatConfig::commander(), deck, &empty_seat, &[]).deck_pools;
    (runner, signet, elves)
}

/// The card-data build stamps the CR 903.4b marker on the three choosers, so every row below
/// reaches the production card-data build. The Doctor's companion that chooses nothing, and
/// the Doctor, carry none.
#[test]
fn test_database_builds_the_class_faces_with_their_marker() {
    let one_color = Some(PregameColorChoice::Colors(NonZeroU8::MIN));
    for name in [CLARA, PIPER, FACELESS_ONE] {
        let face = card_db()
            .get_face_by_name(name)
            .expect("the chooser is in the test database");
        assert_eq!(face.pregame_color_choice, one_color, "{name}");
    }
    for name in [SECOND_DOCTOR, SARAH_JANE] {
        let face = card_db()
            .get_face_by_name(name)
            .expect("the card is in the test database");
        assert_eq!(face.pregame_color_choice, None, "{name}");
    }
}

/// CR 903.4b + CR 903.5c + CR 702.124c: a chooser's deck whose cards need one color beyond its
/// commanders' printed identity is legal on the full validator, its summary twin and the
/// game-creation gate, in every variant that shares the commander validator. The same deck with
/// Sarah Jane Smith in Clara Oswald's place is refused for exactly those cards, so the identity
/// check decides each format.
///
/// Horde survivors reach the same two functions with Commander's rules, skipping only card
/// legality, so the Commander cells stand for them.
#[test]
fn a_deck_fixed_color_is_legal_on_every_shared_commander_variant() {
    let control_reason =
        format!("{IDENTITY_REASON}: {ARCADES}, {GRIZZLY_BEARS}, {WALL_OF_BLOSSOMS}");
    let control_summary = format!("{IDENTITY_REASON}: {WALL_OF_BLOSSOMS}");
    // CR 903.13f(1): a Commander Draft deck holds at least 60 cards; the others hold 100.
    let formats = [
        (GameFormat::Commander, 98),
        (GameFormat::DuelCommander, 98),
        (GameFormat::TwoHeadedGiantCommander, 98),
        (GameFormat::ArchenemyCommander, 98),
        (GameFormat::PlanechaseCommander, 98),
        // StarCommander is intentionally omitted here because this fixture deck
        // is multicolor (violates Star's mono-colour rule).
        (GameFormat::EmperorCommander, 98),
        (GameFormat::FreeformCommander, 98),
        (GameFormat::CommanderDraft, 58),
    ];
    for (format, size) in formats {
        let label = format.label();
        let chooser = Deck::new(&DOCTOR_AND_CLARA, &GREEN_CARDS, size);
        Verdicts::of(&chooser.request(format)).assert_compatible(&label);

        let control = Deck::new(&DOCTOR_AND_SARAH_JANE, &GREEN_CARDS, size);
        Verdicts::of(&control.request(format)).assert_refused(
            &format!("{label}: Sarah Jane Smith chooses nothing"),
            &[control_reason.as_str()],
            &control_summary,
        );
    }

    // The Prismatic Piper alone, and Faceless One beside Guild Artisan (CR 702.124k), whose red
    // is printed and so needs no choice.
    let commander_decks = [
        Deck::new(&DOCTOR_AND_CLARA, &GREEN_CARDS, 98),
        Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS, GRIZZLY_BEARS], 99),
        Deck::new(
            &FACELESS_ONE_AND_GUILD_ARTISAN,
            &[LIGHTNING_BOLT, WALL_OF_BLOSSOMS],
            98,
        ),
    ];
    for deck in &commander_decks {
        let context = format!("{:?}", deck.commanders);
        let verdicts = Verdicts::of(&deck.request(GameFormat::Commander));
        verdicts.assert_compatible(&context);
        assert!(
            verdicts.full.commander.compatible,
            "{context}: the CMD badge column refused it: {:?}",
            verdicts.full.commander.reasons
        );
    }
}

/// CR 903.4b + CR 903.5c: Clara Oswald chooses one color, so a deck that needs two is illegal.
/// Which cards the report names is policy, not a rule: it assumes the choice that admits the
/// most copies, so the report names the fewest cards to remove.
#[test]
fn an_over_constrained_deck_reports_the_cards_outside_the_best_fit_choice() {
    // Three green copies outweigh one black copy: the choice is green, and Duress is reported.
    let duress_reason = format!("{IDENTITY_REASON}: {DURESS}");
    let green_and_black = Deck::new(
        &DOCTOR_AND_CLARA,
        &[WALL_OF_BLOSSOMS, GRIZZLY_BEARS, ARCADES, DURESS],
        98,
    );
    Verdicts::of(&green_and_black.request(GameFormat::Commander)).assert_refused(
        "green outweighs black",
        &[duress_reason.as_str()],
        &duress_reason,
    );

    // Putrefy needs both black and green, so no single choice fits it.
    let putrefy_reason = format!("{IDENTITY_REASON}: {PUTREFY}");
    let putrefy = Deck::new(
        &DOCTOR_AND_CLARA,
        &[WALL_OF_BLOSSOMS, GRIZZLY_BEARS, ARCADES, PUTREFY],
        98,
    );
    Verdicts::of(&putrefy.request(GameFormat::Commander)).assert_refused(
        "a card that fits no choice",
        &[putrefy_reason.as_str()],
        &putrefy_reason,
    );

    // Policy: one green copy ties one black copy, and black is the earlier WUBRG color.
    let wall_reason = format!("{IDENTITY_REASON}: {WALL_OF_BLOSSOMS}");
    let tied = Deck::new(&DOCTOR_AND_CLARA, &[WALL_OF_BLOSSOMS, DURESS], 98);
    Verdicts::of(&tied.request(GameFormat::Commander)).assert_refused(
        "a tie at one choice",
        &[wall_reason.as_str()],
        &wall_reason,
    );
}

/// Policy, not a rule: at two choices a tie goes to the earlier WUBRG color list. Two The
/// Prismatic Piper (CR 903.13e) choose two colors. Dimir Charm needs blue and black, Lightning
/// Helix red and white, so no choice fits both: [White, Red] and [Blue, Black] each admit one
/// copy, and [White, Red] is the earlier list. Subset masks visit {Blue, Black} first, so a pick
/// in mask order would report Lightning Helix instead.
#[test]
fn two_choosers_break_a_tie_by_the_earlier_wubrg_color_list() {
    let dimir_reason = format!("{IDENTITY_REASON}: {DIMIR_CHARM}");
    let tied = Deck::new(&TWO_PIPERS, &[DIMIR_CHARM, LIGHTNING_HELIX], 58);
    Verdicts::of(&tied.request(GameFormat::CommanderDraft)).assert_refused(
        "a tie at two choices",
        &[dimir_reason.as_str()],
        &dimir_reason,
    );
}

/// `deck`'s Commander request with `card` in the maybeboard, the request's sideboard slot,
/// from which the deck builder offers companions before one is registered. A Commander game
/// uses no sideboard (CR 903.5f), so the maybeboard never joins the starting deck.
fn maybeboard_request(deck: &Deck, card: &str) -> DeckCompatibilityRequest {
    DeckCompatibilityRequest {
        sideboard: vec![card.to_string()],
        ..deck.request(GameFormat::Commander)
    }
}

/// Reach guard for the Gyruda rows: every card in `deck`'s starting deck has an even mana
/// value, so Gyruda's own condition holds and color is what decides it.
fn assert_starting_deck_has_even_mana_values(deck: &Deck) {
    let payload = resolve_player_deck_list(card_db(), &ComboTable::default(), &deck.list());
    let starting =
        companion_starting_deck_from_decklist(&payload.main_deck, &payload.commander, true);
    assert!(validate_companion_condition(
        &CompanionCondition::EvenManaValues,
        &starting
    ));
}

/// CR 903.11a + CR 702.139a + CR 903.5c: a companion must fit its commanders' color identity,
/// which includes a color a commander chose. The starting deck fixes the choice first, so a
/// companion that needs a chosen color fits only when one choice covers it and the starting
/// deck together.
#[test]
fn a_companion_takes_only_a_choice_the_starting_deck_leaves_open() {
    // Gyruda is blue and black. Nothing in the starting deck is outside the Doctor's white and
    // blue, so Clara Oswald's choice is open and Gyruda fixes it as black, whether it is
    // registered or still in the maybeboard.
    let open_choice = Deck::new(&DOCTOR_AND_CLARA, &[], 98);
    let registered = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(&DOCTOR_AND_CLARA, &[], 98)
    };
    let request = registered.request(GameFormat::Commander);
    Verdicts::of(&request).assert_compatible("Gyruda fixes the choice");
    assert_eq!(companion_candidates(card_db(), &request), [GYRUDA]);
    assert_eq!(
        companion_candidates(card_db(), &maybeboard_request(&open_choice, GYRUDA)),
        [GYRUDA]
    );

    // Wall of Blossoms needs green, so the starting deck fixes Clara Oswald's one choice as
    // green, and the deck is legal. Gyruda's black would need a second choice, so it is neither
    // offered nor accepted. The choice the validators would report against for the starting
    // deck and Gyruda together is black (one copy each, ties to the earlier WUBRG color), and
    // a check that read that choice would offer Gyruda.
    let wall = Deck::new(&DOCTOR_AND_CLARA, &[WALL_OF_BLOSSOMS], 98);
    Verdicts::of(&wall.request(GameFormat::Commander))
        .assert_compatible("the starting deck fixes green");
    assert!(companion_candidates(card_db(), &maybeboard_request(&wall, GYRUDA)).is_empty());
    assert_starting_deck_has_even_mana_values(&wall);

    // Registered, Gyruda is the only reason: Wall of Blossoms fits the green the starting deck
    // fixes, so it is not reported.
    let gyruda_reason = format!("{GYRUDA}: not a legal companion for this starting deck");
    let wall_with_gyruda = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(&DOCTOR_AND_CLARA, &[WALL_OF_BLOSSOMS], 98)
    };
    let request = wall_with_gyruda.request(GameFormat::Commander);
    Verdicts::of(&request).assert_refused(
        "one choice cannot cover Wall of Blossoms and Gyruda",
        &[gyruda_reason.as_str()],
        &gyruda_reason,
    );
    assert!(companion_candidates(card_db(), &request).is_empty());

    // A starting deck that needs both black and green is illegal whatever Clara Oswald chooses,
    // so it leaves no choice open. Policy: four black copies outweigh three green, so the report
    // assumes black and names the green cards. Gyruda's colors fit that assumed choice, and it
    // is still refused: no single choice covers the starting deck and Gyruda.
    let overfilled = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(
            &DOCTOR_AND_CLARA,
            &[
                DIMIR_CHARM,
                DIMIR_CHARM,
                DIMIR_CHARM,
                DIMIR_CHARM,
                WALL_OF_BLOSSOMS,
                GRIZZLY_BEARS,
                ARCADES,
            ],
            58,
        )
    };
    // The summary twin checks the companion before the main deck's colors, so it names Gyruda.
    let green_reason = format!("{IDENTITY_REASON}: {ARCADES}, {GRIZZLY_BEARS}, {WALL_OF_BLOSSOMS}");
    let request = overfilled.request(GameFormat::CommanderDraft);
    Verdicts::of(&request).assert_refused(
        "no choice is left open",
        &[green_reason.as_str(), gyruda_reason.as_str()],
        &gyruda_reason,
    );
    assert!(companion_candidates(card_db(), &request).is_empty());
}

/// CR 903.13e: two The Prismatic Piper are two commanders, so they make two choices.
#[test]
fn two_commanders_of_one_name_make_two_choices() {
    let two_colors = Deck::new(&TWO_PIPERS, &[WALL_OF_BLOSSOMS, DURESS], 58);
    Verdicts::of(&two_colors.request(GameFormat::CommanderDraft))
        .assert_compatible("two Pipers choose black and green");

    // Policy: three colors for two choices. Each pair admits two copies, and [Black, Red] is the
    // earliest list, so Wall of Blossoms is reported.
    let wall_reason = format!("{IDENTITY_REASON}: {WALL_OF_BLOSSOMS}");
    let three_colors = Deck::new(&TWO_PIPERS, &[WALL_OF_BLOSSOMS, DURESS, LIGHTNING_BOLT], 58);
    Verdicts::of(&three_colors.request(GameFormat::CommanderDraft)).assert_refused(
        "three colors for two choices",
        &[wall_reason.as_str()],
        &wall_reason,
    );

    // CR 903.11a + CR 702.139a: the companion check counts the two Pipers too. Obosh is black
    // and red, which only two choices fit.
    let obosh = Deck {
        companion: vec![OBOSH],
        ..Deck::new(&TWO_PIPERS, &[], 58)
    };
    let request = obosh.request(GameFormat::CommanderDraft);
    Verdicts::of(&request).assert_compatible("Obosh fixes both choices");
    assert_eq!(companion_candidates(card_db(), &request), [OBOSH]);
}

/// CR 903.12a + CR 903.4b: the formats in which no chooser is legal still read the choice, so
/// neither validator twin names a card the choice admits. Each deck is refused only for its
/// format's own reason about The Prismatic Piper.
#[test]
fn formats_with_no_legal_chooser_still_read_the_choice() {
    // Brawl uses the normal Commander rules. The Prismatic Piper is not Historic Brawl legal,
    // and Wall of Blossoms fits the green it chose.
    let brawl_reason = format!("Not Historic Brawl legal: {PIPER} (not legal in Historic Brawl)");
    let brawl = Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS], 99);
    Verdicts::of(&brawl.request(GameFormat::HistoricBrawl)).assert_refused(
        "Historic Brawl",
        &[brawl_reason.as_str()],
        &brawl_reason,
    );

    // Tiny Leaders bounds both the color identity and the basic land types by the commander's
    // identity. Forest is green and has the basic land type Forest, so it reaches both checks.
    // The Prismatic Piper's mana value 5 is above Tiny Leaders' 3.
    let cost_reason = format!("Cards outside Tiny cost identity: {PIPER}");
    let tiny = Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS, FOREST], 49);
    Verdicts::of(&tiny.request(GameFormat::TinyLeaders)).assert_refused(
        "Tiny Leaders",
        &[cost_reason.as_str()],
        &cost_reason,
    );
    // Reach guard: under a white Tiny Leader that chooses nothing, the built Forest's green
    // basic land type is refused, so the line's absence above is not vacuous.
    let forest_guard = Deck::new(&[SARAH_JANE], &[FOREST], 49);
    let guard_reasons = Verdicts::of(&forest_guard.request(GameFormat::TinyLeaders))
        .full
        .selected_format_reasons;
    assert!(
        guard_reasons.contains(&format!(
            "Cards with off-identity basic land types: {FOREST}"
        )),
        "{guard_reasons:?}"
    );

    // The built face has no printings, so no uncommon one: The Prismatic Piper is no Pauper
    // Commander commander, and no printing of it is uncommon either. Llanowar Elves fits the
    // green it chose. The summary twin refuses at eligibility before its identity check, so
    // only the full validator discriminates here.
    let pauper_reason = format!(
        "Pauper Commander commander must be an uncommon creature, Vehicle, or Spacecraft: {PIPER}"
    );
    let pauper = Deck::new(&[PIPER], &[LLANOWAR_ELVES], 99);
    Verdicts::of(&pauper.request(GameFormat::PauperCommander)).assert_refused(
        "Pauper Commander",
        &[pauper_reason.as_str()],
        &pauper_reason,
    );
}

/// No chooser is an Oathbreaker, so the Oathbreaker validators, which bound a deck by its
/// Oathbreaker's identity, never meet one.
#[test]
fn no_class_face_is_an_oathbreaker() {
    for name in [CLARA, PIPER, FACELESS_ONE] {
        let face = card_db()
            .get_face_by_name(name)
            .expect("the chooser is in the test database");
        // Reach guard: the build read the record's leadership skills.
        assert!(face.is_commander, "{name}");
        assert!(!face.is_oathbreaker, "{name}");
    }
}

/// CR 903.4 + CR 903.4b: the deck-compatibility result reports the commanders' color identity
/// the validators check against, the chosen color included, so the deck builder shows it as the
/// engine computed it. It is not the deck-wide identity, which a card outside the commanders'
/// identity widens.
#[test]
fn the_compatibility_result_reports_the_commanders_identity() {
    // The Prismatic Piper prints no color. Grizzly Bears fixes its choice as green.
    let mut piper_main = vec![GRIZZLY_BEARS.to_string()];
    piper_main.resize(99, FOREST.to_string());
    let piper = Deck {
        main: piper_main,
        ..Deck::new(&[PIPER], &[], 0)
    };
    let verdicts = Verdicts::of(&piper.request(GameFormat::Commander));
    verdicts.assert_compatible("The Prismatic Piper chooses green");
    for result in [&verdicts.full, &verdicts.summary] {
        assert_eq!(result.commander_color_identity, [Green]);
    }

    // Clara Oswald chooses green for Wall of Blossoms. Sarah Jane Smith chooses nothing, so Wall
    // of Blossoms widens the deck's colors to green and leaves the commanders' white and blue.
    let rows = [
        (DOCTOR_AND_CLARA, vec![White, Blue, Green]),
        (DOCTOR_AND_SARAH_JANE, vec![White, Blue]),
    ];
    for (commanders, expected_identity) in rows {
        let deck = Deck::new(&commanders, &[WALL_OF_BLOSSOMS], 98);
        let verdicts = Verdicts::of(&deck.request(GameFormat::Commander));
        for result in [&verdicts.full, &verdicts.summary] {
            assert_eq!(
                result.commander_color_identity, expected_identity,
                "{commanders:?}"
            );
            assert_eq!(result.color_identity, ["W", "U", "G"], "{commanders:?}");
        }
    }
}

/// CR 903.4a + CR 903.4b: when the decks load, each seat's deck fixes its commanders' choice,
/// and the in-game identity includes it for the whole game, even as a commander changes zones.
#[test]
fn the_loaded_game_identity_includes_the_fixed_color() {
    let sarah_jane = Deck::new(&DOCTOR_AND_SARAH_JANE, &GREEN_CARDS, 98);
    let choosers = [
        (
            Deck::new(&DOCTOR_AND_CLARA, &GREEN_CARDS, 98),
            BTreeSet::from([White, Blue, Green]),
        ),
        (
            Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS, GRIZZLY_BEARS], 99),
            BTreeSet::from([Green]),
        ),
        (
            Deck::new(
                &FACELESS_ONE_AND_GUILD_ARTISAN,
                &[LIGHTNING_BOLT, WALL_OF_BLOSSOMS],
                98,
            ),
            BTreeSet::from([Red, Green]),
        ),
    ];
    for (chooser, expected_identity) in &choosers {
        let state = loaded(FormatConfig::commander(), chooser, &sarah_jane, &[]);
        assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
        assert_eq!(identity(&state, P0), *expected_identity);
        // The choice is keyed by seat: P1's Doctor and Sarah Jane Smith choose nothing.
        assert!(pool_of(&state, P1).commander_chosen_colors.is_empty());
        assert_eq!(identity(&state, P1), BTreeSet::from([White, Blue]));
    }

    // CR 903.4b: "even as the commander changes zones".
    let mut state = loaded(FormatConfig::commander(), &choosers[0].0, &sarah_jane, &[]);
    let clara = state
        .command_zone
        .iter()
        .copied()
        .find(|id| state.objects[id].name == CLARA)
        .expect("Clara Oswald starts in the command zone");
    move_to_zone(&mut state, clara, Zone::Graveyard, &mut Vec::new());
    assert!(
        !state.command_zone.contains(&clara),
        "Clara Oswald left the command zone"
    );
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Green]));

    // Four seats, three distinct choosers. A session loads every seat after the first two as
    // an AI deck, so the third and fourth players of a Commander pod read the AI-deck latch.
    let state = loaded(
        FormatConfig::commander(),
        &choosers[0].0,
        &Deck::new(
            &FACELESS_ONE_AND_GUILD_ARTISAN,
            &[LIGHTNING_HELIX, LIGHTNING_BOLT],
            98,
        ),
        &[&Deck::new(&[PIPER], &[DURESS], 99), &sarah_jane],
    );
    let seat_two = PlayerId(2);
    let seat_three = PlayerId(3);
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Green]));
    // Guild Artisan prints red, so only Lightning Helix's white needs the choice.
    assert_eq!(pool_of(&state, P1).commander_chosen_colors, [White]);
    assert_eq!(identity(&state, P1), BTreeSet::from([Red, White]));
    assert_eq!(pool_of(&state, seat_two).commander_chosen_colors, [Black]);
    assert_eq!(identity(&state, seat_two), BTreeSet::from([Black]));
    assert!(pool_of(&state, seat_three)
        .commander_chosen_colors
        .is_empty());
    assert_eq!(identity(&state, seat_three), BTreeSet::from([White, Blue]));

    // CR 702.139a: each seat's companion joins its own choice. Gyruda is the only card in its
    // deck outside the Doctor's white and blue, so the starting deck leaves the choice open.
    let gyruda_deck = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(&DOCTOR_AND_CLARA, &[], 98)
    };
    let state = loaded(
        FormatConfig::commander(),
        &sarah_jane,
        &gyruda_deck,
        &[&gyruda_deck],
    );
    assert!(pool_of(&state, P0).commander_chosen_colors.is_empty());
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue]));
    for seat in [P1, seat_two] {
        assert_eq!(
            pool_of(&state, seat).commander_chosen_colors,
            [Black],
            "{seat:?}"
        );
        assert_eq!(
            identity(&state, seat),
            BTreeSet::from([White, Blue, Black]),
            "{seat:?}"
        );
    }
}

/// A choice the deck leaves open adds no color. This is a current limitation, not a rule:
/// CR 903.4b has the player choose, and asking for the open choice is phase-rs/phase#5819.
#[test]
fn an_open_choice_adds_no_color() {
    let empty_seat = Deck::new(&[], &[], 0);
    let state = loaded(
        FormatConfig::commander(),
        &Deck::new(&DOCTOR_AND_CLARA, &[], 98),
        &empty_seat,
        &[],
    );
    assert!(pool_of(&state, P0).commander_chosen_colors.is_empty());
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue]));
}

/// A format whose command zone holds no decklist commander has no commander to choose for, so
/// a populated commander slot there latches nothing.
#[test]
fn an_inert_commander_slot_latches_nothing() {
    let empty_seat = Deck::new(&[], &[], 0);
    let clara_slot = Deck::new(&[CLARA], &[WALL_OF_BLOSSOMS], 60);
    let constructed = loaded(FormatConfig::standard(), &clara_slot, &empty_seat, &[]);
    assert!(pool_of(&constructed, P0).commander_chosen_colors.is_empty());

    // Positive guard: the same payload in Commander seats Clara Oswald, who chooses green.
    let commander = loaded(FormatConfig::commander(), &clara_slot, &empty_seat, &[]);
    assert_eq!(pool_of(&commander, P0).commander_chosen_colors, [Green]);
}

/// Policy, not a rule: a deck that bypassed the validator still latches the choice the
/// validator reports against, counting every copy.
#[test]
fn an_over_constrained_deck_latches_the_validators_choice() {
    let empty_seat = Deck::new(&[], &[], 0);
    let green_and_black = Deck::new(
        &DOCTOR_AND_CLARA,
        &[WALL_OF_BLOSSOMS, GRIZZLY_BEARS, ARCADES, DURESS],
        98,
    );
    let state = loaded(
        FormatConfig::commander(),
        &green_and_black,
        &empty_seat,
        &[],
    );
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Green]));

    // The loader groups the four Dimir Charm into one entry of four copies, which outweigh the
    // three green copies, so the latch is black; a latch that scored the entry once would be
    // green. No choice makes this starting deck legal, so it leaves no choice open: the black
    // the report assumes admits no companion that needs a chosen color, and Gyruda is not
    // offered although its colors are inside the latched identity.
    let counted = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(
            &DOCTOR_AND_CLARA,
            &[
                DIMIR_CHARM,
                DIMIR_CHARM,
                DIMIR_CHARM,
                DIMIR_CHARM,
                WALL_OF_BLOSSOMS,
                GRIZZLY_BEARS,
                ARCADES,
            ],
            58,
        )
    };
    let state = loaded(FormatConfig::commander_draft(), &counted, &empty_seat, &[]);
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Black]);
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Black]));
    // Reach guard: the offer's own starting deck meets Gyruda's condition, so color is what
    // withholds the offer.
    let pool = pool_of(&state, P0);
    let starting = companion_starting_deck(&pool.current_main, &pool.current_commander, true);
    assert!(validate_companion_condition(
        &CompanionCondition::EvenManaValues,
        &starting
    ));
    assert_eq!(check_companion_reveal(&state, P0), None);
}

/// CR 903.13e: two The Prismatic Piper in a game are two choices.
#[test]
fn two_pipers_latch_two_choices() {
    let empty_seat = Deck::new(&[], &[], 0);
    let two_pipers = Deck::new(&TWO_PIPERS, &[WALL_OF_BLOSSOMS, DURESS], 58);
    let state = loaded(
        FormatConfig::commander_draft(),
        &two_pipers,
        &empty_seat,
        &[],
    );
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Black, Green]);
    assert_eq!(identity(&state, P0), BTreeSet::from([Black, Green]));

    // One Piper makes one choice.
    let one_piper = Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS], 58);
    let state = loaded(
        FormatConfig::commander_draft(),
        &one_piper,
        &empty_seat,
        &[],
    );
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
}

/// CR 702.139a + CR 103.2b: in the game, the companion offer sees the choice, and revealing the
/// companion leaves the choice latched.
#[test]
fn the_companion_offer_and_reveal_keep_the_choice() {
    let sarah_jane = Deck::new(&DOCTOR_AND_SARAH_JANE, &GREEN_CARDS, 98);
    let gyruda_offer = CompanionRevealChoice {
        name: GYRUDA.to_string(),
        source: CompanionChoiceSource::Dedicated,
    };
    let gyruda_deck = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(&DOCTOR_AND_CLARA, &[], 98)
    };
    let mut state = loaded(FormatConfig::commander(), &gyruda_deck, &sarah_jane, &[]);
    start_game_with_starting_player(&mut state, P0);
    assert_eq!(
        state.waiting_for,
        WaitingFor::CompanionReveal {
            player: P0,
            eligible_companions: vec![gyruda_offer.clone()],
        }
    );

    let mut runner = GameRunner::from_state(state);
    let revealed = runner
        .act(GameAction::DeclareCompanion {
            choice: CompanionDeclaration::Reveal(gyruda_offer),
        })
        .expect("the offered companion is revealed");
    let state = runner.state();
    assert!(state.players[0]
        .companion
        .as_ref()
        .is_some_and(|companion| companion.card.card.name == GYRUDA));
    assert!(
        pool_of(state, P0).current_companion.is_empty(),
        "the reveal took Gyruda from its slot"
    );
    assert_eq!(pool_of(state, P0).commander_chosen_colors, [Black]);
    assert_eq!(identity(state, P0), BTreeSet::from([White, Blue, Black]));
    // Neither seat has another companion or a conspiracy, so mulligans come next.
    assert!(
        matches!(revealed.waiting_for, WaitingFor::MulliganDecision { .. }),
        "{:?}",
        revealed.waiting_for
    );

    // Wall of Blossoms needs green, so the starting deck fixes Clara Oswald's choice as green
    // and the latch is green. Gyruda's black would need a second choice, so it joins neither the
    // latch nor the offer. A latch that let one Gyruda tie one Wall of Blossoms would choose
    // black, and offer Gyruda.
    let wall_with_gyruda = Deck {
        companion: vec![GYRUDA],
        ..Deck::new(&DOCTOR_AND_CLARA, &[WALL_OF_BLOSSOMS], 98)
    };
    let state = loaded(
        FormatConfig::commander(),
        &wall_with_gyruda,
        &sarah_jane,
        &[],
    );
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Green]));
    // Reach guard: the offer's own starting deck meets Gyruda's condition, so color is what
    // withholds the offer.
    let pool = pool_of(&state, P0);
    let starting = companion_starting_deck(&pool.current_main, &pool.current_commander, true);
    assert!(validate_companion_condition(
        &CompanionCondition::EvenManaValues,
        &starting
    ));
    assert_eq!(check_companion_reveal(&state, P0), None);
}

/// CR 903.4b: the player reveals the choice, so a viewer projection keeps it, for the owner and
/// for an opponent alike.
#[test]
fn a_viewer_projection_keeps_the_choice() {
    let state = loaded(
        FormatConfig::commander(),
        &Deck::new(&DOCTOR_AND_CLARA, &GREEN_CARDS, 98),
        &Deck::new(&DOCTOR_AND_SARAH_JANE, &GREEN_CARDS, 98),
        &[],
    );
    for viewer in [P0, P1] {
        let projected = filter_state_for_viewer(&state, viewer);
        // The projection blanks the main deck, so the choice cannot be derived from it again.
        assert!(
            pool_of(&projected, P0).current_main.is_empty(),
            "{viewer:?}"
        );
        assert_eq!(
            pool_of(&projected, P0).commander_chosen_colors,
            [Green],
            "{viewer:?}"
        );
        assert_eq!(
            identity(&projected, P0),
            BTreeSet::from([White, Blue, Green]),
            "{viewer:?}"
        );
    }
}

/// CR 903.4a + CR 100.4: each game of a match establishes color identity again when its decks
/// load. A Duel Commander deck cannot change between games, so game 2 latches the same choice.
#[test]
fn the_next_game_of_a_match_latches_the_same_choice() {
    let mut state = loaded(
        FormatConfig::duel_commander(),
        &Deck::new(&DOCTOR_AND_CLARA, &GREEN_CARDS, 98),
        &Deck::new(&DOCTOR_AND_SARAH_JANE, &GREEN_CARDS, 98),
        &[],
    );
    state.match_config.match_type = MatchType::Bo3;
    start_game_with_starting_player(&mut state, P0);
    apply(&mut state, P0, GameAction::Concede { player_id: P0 }).expect("P0 concedes game 1");
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P0, .. }
        ),
        "{:?}",
        state.waiting_for
    );

    // Both seats keep the partitions the engine published.
    let mut events = Vec::new();
    for seat in [P0, P1] {
        let pool = pool_of(&state, seat);
        let main: Vec<DeckCardCount> = pool
            .current_main
            .iter()
            .map(|entry| DeckCardCount {
                name: entry.card.name.clone(),
                count: entry.count,
            })
            .collect();
        let sideboard: Vec<DeckCardCount> = pool
            .current_sideboard
            .iter()
            .map(|entry| DeckCardCount {
                name: entry.card.name.clone(),
                count: entry.count,
            })
            .collect();
        handle_submit_sideboard(&mut state, seat, main, sideboard, &mut events)
            .expect("an unchanged submission is accepted");
    }
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesChoosePlayDraw { player: P0, .. }
        ),
        "{:?}",
        state.waiting_for
    );

    // Neither seat registered a companion or holds a conspiracy, so game 2 opens on mulligans.
    let game_two = handle_choose_play_draw(&mut state, P0, true, &mut events)
        .expect("the loser's play/draw choice starts game 2");
    assert!(
        matches!(game_two, WaitingFor::MulliganDecision { .. }),
        "{game_two:?}"
    );
    assert_eq!(state.match_phase, MatchPhase::InGame);
    assert_eq!(state.game_number, 2);
    assert_eq!(pool_of(&state, P0).commander_chosen_colors, [Green]);
    assert_eq!(identity(&state, P0), BTreeSet::from([White, Blue, Green]));
}

/// CR 903.4 + CR 903.4b: Arcane Signet ("{T}: Add one mana of any color in your commander's
/// color identity.") adds the color The Prismatic Piper's deck fixed, and pays for Llanowar
/// Elves through the production cast.
#[test]
fn arcane_signet_adds_the_fixed_color() {
    let (mut runner, signet, elves) = signet_board(&Deck::new(&[PIPER], &[WALL_OF_BLOSSOMS], 99));
    assert!(cast_offered(&runner, elves), "the Signet can add {{G}}");
    let outcome = runner.cast(elves).resolve();
    assert_eq!(outcome.zone_of(elves), Zone::Battlefield);
    assert!(
        outcome.state().objects[&signet].tapped,
        "the Signet paid {{G}}"
    );
    assert!(outcome.state().stack.is_empty());
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "{:?}",
        outcome.final_waiting_for()
    );

    // CR 106.5: when the deck leaves the choice open, The Prismatic Piper's identity has no
    // color, so the Signet would add mana of an undefined type, which is no mana.
    let (runner, _, elves) = signet_board(&Deck::new(&[PIPER], &[], 99));
    assert!(!cast_offered(&runner, elves), "the Signet adds no mana");
}
