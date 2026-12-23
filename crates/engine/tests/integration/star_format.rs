//! Star (Pentagram) foundation tests: registration pins (row 1), the
//! mono-colour deck rule (rows 2–3), and quick/full agreement (row 4).
//! Phase 2 adds seating (row 5), the enemy relation (row 6), win/loss through
//! every loss funnel (rows 7a–7d), the winning set (row 8), and the tactical
//! seam (row 6-infra).
//!
//! Every deck case below runs the four-way agreement battery (P2P gate,
//! full compatibility, summary compatibility, game-entry validation), so
//! row 4's quick/full twins hold for every seam by construction; the last
//! test adds the unknown-card and seat-count twins. All cards are real
//! printed cards from the curated export with verbatim Oracle text.
//!
//! Rows 5–8 run through the REAL load path (`resolve names → DeckPayload →
//! load_and_hydrate_decks` with `shared_card_db` → `start_game*`) so recording
//! plus reorder are covered end to end; synthetic `GameState::new` states cover
//! the no-op/idempotency/degenerate rows only.

use std::str::FromStr;

use crate::support::shared_card_db;
use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_validation::{
    evaluate_deck_compatibility, evaluate_deck_format_gate, validate_name_deck_for_format_full,
    DeckCompatibilityRequest,
};
use engine::game::effects::draw;
use engine::game::elimination::{eliminate_players_simultaneously, game_winners};
use engine::game::players::{opponents, tactical_targets};
use engine::game::sba::check_state_based_actions;
use engine::game::{
    apply, load_and_hydrate_decks, resolve_deck_list, start_game_skip_mulligan,
    start_game_winner_plays_first, start_game_with_starting_player, DeckList, PlayerDeckList,
};
use engine::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, LossReason};
use engine::types::format::{
    CardPool, CommanderPairing, DealOrder, DeckCopyLimit, DeckSizeAuthority, DeckSizeRule,
    DeckSizeSubject, DeckSupply, EntryOwnership, FormatConfig, FormatGroup, FormatTopology,
    FreeRevealMulligan, GameFormat, OpeningHandEquivalence, SelectedFormat, SharedZones,
    SideboardPolicy, WinRule,
};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::match_config::{MatchPhase, MatchType};
use engine::types::phase::{Phase, TurnDirection};
use engine::types::player::PlayerId;

fn star_request(
    main_deck: Vec<String>,
    sideboard: Vec<String>,
    player_count: usize,
) -> DeckCompatibilityRequest {
    DeckCompatibilityRequest {
        main_deck,
        sideboard,
        selected_format: Some(SelectedFormat::Tag(GameFormat::Star)),
        selected_match_type: Some(MatchType::Bo1),
        player_count,
        ..Default::default()
    }
}

fn expand(name: &str, count: usize) -> Vec<String> {
    std::iter::repeat_n(name.to_string(), count).collect()
}

/// Mono-red 60: Lightning Bolt ("Lightning Bolt deals 3 damage to any
/// target.") ×4, Shock ("Shock deals 2 damage to any target.") ×4,
/// Mountain ×52. The legal twin every row-2/row-3 refusal below pairs with.
fn mono_red_sixty() -> Vec<String> {
    let mut main = expand("Lightning Bolt", 4);
    main.extend(expand("Shock", 4));
    main.extend(expand("Mountain", 52));
    main
}

fn assert_all_four_paths_accept(
    db: &CardDatabase,
    label: &str,
    request: &DeckCompatibilityRequest,
    player_count: usize,
) {
    let gate = evaluate_deck_format_gate(db, request);
    assert!(gate.compatible, "{label}: gate refused: {:?}", gate.reasons);
    let full = evaluate_deck_compatibility(db, request);
    assert_eq!(full.selected_format_compatible, Some(true), "{label}");
    let mut summary_request = request.clone();
    summary_request.summary_only = true;
    let summary = evaluate_deck_compatibility(db, &summary_request);
    assert_eq!(
        summary.selected_format_compatible,
        Some(true),
        "{label}: quick path disagrees with full"
    );
    assert!(
        summary.selected_format_reasons.is_empty(),
        "{label}: {:?}",
        summary.selected_format_reasons
    );
    let game_entry = validate_name_deck_for_format_full(
        db,
        &request.main_deck,
        &request.sideboard,
        &request.commander,
        &[],
        &[],
        &[],
        &[],
        &[],
        &FormatConfig::star(),
        Some(MatchType::Bo1),
        player_count,
    );
    assert_eq!(game_entry, Ok(()), "{label}");
}

fn assert_all_four_paths_refuse(
    db: &CardDatabase,
    label: &str,
    request: &DeckCompatibilityRequest,
    player_count: usize,
    reason: &str,
) {
    let gate = evaluate_deck_format_gate(db, request);
    assert!(!gate.compatible, "{label}: gate must refuse");
    assert!(
        gate.reasons.iter().any(|r| r.contains(reason)),
        "{label}: {:?}",
        gate.reasons
    );
    let full = evaluate_deck_compatibility(db, request);
    assert_eq!(full.selected_format_compatible, Some(false), "{label}");
    let mut summary_request = request.clone();
    summary_request.summary_only = true;
    let summary = evaluate_deck_compatibility(db, &summary_request);
    assert_eq!(
        summary.selected_format_compatible,
        Some(false),
        "{label}: quick path disagrees with full"
    );
    assert!(
        summary
            .selected_format_reasons
            .iter()
            .any(|r| r.contains(reason)),
        "{label}: {:?}",
        summary.selected_format_reasons
    );
    let game_entry = validate_name_deck_for_format_full(
        db,
        &request.main_deck,
        &request.sideboard,
        &request.commander,
        &[],
        &[],
        &[],
        &[],
        &[],
        &FormatConfig::star(),
        Some(MatchType::Bo1),
        player_count,
    );
    assert!(game_entry.is_err(), "{label}: game entry must refuse");
    assert!(
        game_entry.unwrap_err().iter().any(|r| r.contains(reason)),
        "{label}: game entry must preserve {reason}"
    );
}

/// Row 1: Star registers with the planned string form, config, axis values,
/// registry entry, and individual-seats topology.
#[test]
fn star_registers_with_the_planned_values() {
    assert_eq!(GameFormat::from_str("Star").unwrap(), GameFormat::Star);
    assert_eq!(GameFormat::Star.to_string(), "Star");
    assert_eq!(
        FormatConfig::for_format(GameFormat::Star).unwrap(),
        FormatConfig::star()
    );

    let config = FormatConfig::star();
    assert_eq!(config.format, GameFormat::Star);
    assert_eq!(config.starting_life, 20);
    assert_eq!((config.min_players, config.max_players), (5, 6));
    assert_eq!(config.deck_size, DeckSizeRule::Minimum(60));
    assert!(!config.singleton);
    assert!(!config.command_zone);
    assert_eq!(config.commander_damage_threshold, None);
    assert_eq!(config.poison_counter_threshold, Some(10));
    assert_eq!(config.range_of_influence, None);
    assert!(!config.team_based);
    assert_eq!(config.archenemy_player, None);
    assert!(!config.uses_commander);
    assert_eq!(config.sideboard_policy, SideboardPolicy::Unlimited);
    assert_eq!(config.default_deck_copy_limit, DeckCopyLimit::UpTo(4));
    assert!(!config.supplies_fixed_deck);
    assert!(!config.allow_debug_actions);
    assert_eq!(config.horde_ruleset, None);
    assert_eq!(config.custom_rules, None);
    assert_eq!(
        config.deck_size_origin,
        FormatConfig::free_for_all().deck_size_origin
    );
    assert_eq!(config.topology(), FormatTopology::IndividualSeats);

    assert_eq!(GameFormat::Star.card_pool(), CardPool::NoEngineAuthority);
    assert_eq!(
        GameFormat::Star.commander_pairing(),
        CommanderPairing::NoCommander
    );
    assert_eq!(
        GameFormat::Star.sideboard_policy(),
        SideboardPolicy::Unlimited
    );
    assert_eq!(
        GameFormat::Star.default_deck_copy_limit(),
        DeckCopyLimit::UpTo(4)
    );
    assert_eq!(
        GameFormat::Star.deck_size_authority(),
        DeckSizeAuthority::RulesFixed
    );
    assert_eq!(
        GameFormat::Star.deck_size_subject(),
        DeckSizeSubject::MainDeck
    );
    assert!(!GameFormat::Star.grants_free_first_mulligan());
    assert_eq!(GameFormat::Star.uses_commander().unwrap(), false);
    assert_eq!(
        GameFormat::Star
            .command_zone_holds_decklist_commander()
            .unwrap(),
        false
    );
    assert_eq!(GameFormat::Star.deck_supply(), DeckSupply::PlayerBuilt);
    assert!(!GameFormat::Star.has_unrepresentable_auxiliary_deck_component());
    assert_eq!(GameFormat::Star.shared_zones(), SharedZones::NONE);
    assert_eq!(GameFormat::Star.deal_order(), DealOrder::PlayerByPlayer);
    assert_eq!(
        GameFormat::Star.free_reveal_mulligan(),
        FreeRevealMulligan::Unavailable
    );
    assert_eq!(
        GameFormat::Star.entry_ownership(),
        EntryOwnership::OwnerKept
    );
    assert_eq!(
        GameFormat::Star.opening_hand_equivalence(),
        OpeningHandEquivalence::Distinguishable
    );
    assert_eq!(GameFormat::Star.best_of_three_ceiling(), MatchType::Bo1);
    assert_eq!(GameFormat::Star.label(), "Star");
    assert_eq!(GameFormat::Star.win_rule(), WinRule::StarEnemies);

    assert_eq!(
        GameFormat::Star.default_poison_counter_threshold(),
        Some(10)
    );
    assert_eq!(GameFormat::Star.draft_session_minimum_floor(), None);
    assert!(!GameFormat::Star.supplies_fixed_deck());
    assert_eq!(GameFormat::Star.legality_format(), None);
    assert_eq!(GameFormat::Star.recorded_legality_table(), None);
    assert_eq!(GameFormat::Star.legality_key(), None);

    let entry = GameFormat::registry()
        .into_iter()
        .find(|meta| meta.format == GameFormat::Star)
        .expect("Star must be in the registry");
    assert_eq!(entry.label, "Star");
    assert_eq!(entry.short_label, "STR");
    assert_eq!(entry.group, FormatGroup::Multiplayer);
    assert_eq!(
        entry.description,
        "5–6 players, mono-colour decks on the colour wheel"
    );
    assert_eq!(entry.legality_key, None);
    assert_eq!(entry.default_config, FormatConfig::star());
}

/// Row 2: mono-red 60 is legal; a Plains or a white spell beside it is not.
#[test]
fn star_accepts_mono_red_sixty_and_refuses_a_white_splash() {
    let db = shared_card_db().expect("curated card export is required");
    for name in [
        "Lightning Bolt",
        "Shock",
        "Mountain",
        "Plains",
        "Swords to Plowshares",
    ] {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }

    assert_all_four_paths_accept(
        db,
        "mono-red 60",
        &star_request(mono_red_sixty(), vec![], 5),
        5,
    );

    // Swords to Plowshares ("Exile target creature. Its controller gains
    // life equal to its power.") is {W}: one white spell breaks mono-red.
    let mut splash_spell = expand("Lightning Bolt", 4);
    splash_spell.extend(expand("Shock", 3));
    splash_spell.push("Swords to Plowshares".to_string());
    splash_spell.extend(expand("Mountain", 52));
    assert_all_four_paths_refuse(
        db,
        "white spell splash",
        &star_request(splash_spell, vec![], 5),
        5,
        "only one color",
    );

    let mut splash_land = expand("Lightning Bolt", 4);
    splash_land.extend(expand("Shock", 4));
    splash_land.extend(expand("Mountain", 51));
    splash_land.push("Plains".to_string());
    let request = star_request(splash_land, vec![], 5);
    assert_all_four_paths_refuse(db, "Plains splash", &request, 5, "only one color");
    // The deck colour is WUBRG-first, so the splash sets it to white and the
    // fifty-nine red cards are the reported offenders.
    let gate = evaluate_deck_format_gate(db, &request);
    assert!(
        gate.reasons
            .iter()
            .any(|r| r.contains("only one color") && r.contains("Mountain")),
        "the offenders are named: {:?}",
        gate.reasons
    );
}

/// Row 2: the constructed skeleton still binds — four-of, 60-card minimum,
/// no commander slot — with the legal twin as the reach guard.
#[test]
fn star_enforces_copy_limit_deck_size_and_no_commander_slot() {
    let db = shared_card_db().expect("curated card export is required");
    assert_all_four_paths_accept(
        db,
        "mono-red 60 reach guard",
        &star_request(mono_red_sixty(), vec![], 5),
        5,
    );

    let mut five_bolts = expand("Lightning Bolt", 5);
    five_bolts.extend(expand("Shock", 4));
    five_bolts.extend(expand("Mountain", 51));
    assert_all_four_paths_refuse(
        db,
        "five Lightning Bolts",
        &star_request(five_bolts, vec![], 5),
        5,
        "More than 4 copies",
    );

    let mut short = expand("Lightning Bolt", 4);
    short.extend(expand("Shock", 4));
    short.extend(expand("Mountain", 51));
    assert_all_four_paths_refuse(
        db,
        "59 cards",
        &star_request(short, vec![], 5),
        5,
        "at least 60",
    );

    let mut commander_slot = star_request(mono_red_sixty(), vec![], 5);
    commander_slot.commander = vec!["Lightning Bolt".to_string()];
    assert_all_four_paths_refuse(db, "commander slot", &commander_slot, 5, "commander slot");
}

/// Row 2: colourless cards are always allowed — inside a mono deck, as a
/// whole colourless deck, and the sideboard obeys the same rule as the main.
#[test]
fn star_accepts_colourless_cards_and_holds_the_sideboard_to_mono() {
    let db = shared_card_db().expect("curated card export is required");
    for name in ["Sol Ring", "Thought-Knot Seer", "Wastes"] {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }

    // Sol Ring (artifact, no coloured cost) and Thought-Knot Seer (devoid
    // {3}{C}) contribute no colour, so both ride along in mono-red.
    let mut with_artifacts = expand("Lightning Bolt", 4);
    with_artifacts.extend(expand("Shock", 3));
    with_artifacts.push("Sol Ring".to_string());
    with_artifacts.extend(expand("Mountain", 52));
    assert_all_four_paths_accept(
        db,
        "mono-red plus Sol Ring",
        &star_request(with_artifacts, vec![], 5),
        5,
    );
    let mut with_devoid = expand("Lightning Bolt", 4);
    with_devoid.extend(expand("Shock", 3));
    with_devoid.push("Thought-Knot Seer".to_string());
    with_devoid.extend(expand("Mountain", 52));
    assert_all_four_paths_accept(
        db,
        "mono-red plus Thought-Knot Seer",
        &star_request(with_devoid, vec![], 5),
        5,
    );

    // A fully colourless deck is allowed: Wastes ("{T}: Add {C}.") is basic
    // and colourless, Sol Ring fills the last four.
    let mut wastes = expand("Wastes", 56);
    wastes.extend(expand("Sol Ring", 4));
    assert_all_four_paths_accept(db, "colourless 60", &star_request(wastes, vec![], 5), 5);

    // Fifteen mono sideboard cards are fine (Unlimited sideboard); one
    // off-colour sideboard card breaks mono just like a main-deck one.
    assert_all_four_paths_accept(
        db,
        "mono-red plus 15-card mono sideboard",
        &star_request(mono_red_sixty(), expand("Mountain", 15), 5),
        5,
    );
    assert_all_four_paths_refuse(
        db,
        "white sideboard splash",
        &star_request(mono_red_sixty(), vec!["Plains".to_string()], 5),
        5,
        "only one color",
    );
}

/// Rows 2–3: hybrid and gold cards count all of their colours, and
/// multi-face cards count the union of their faces.
#[test]
fn star_reads_hybrid_gold_and_multi_face_colours() {
    let db = shared_card_db().expect("curated card export is required");
    for name in [
        "Kitchen Finks",
        "Lightning Helix",
        "Fire",
        "Ice",
        "Esika, God of the Tree",
        "The Prismatic Bridge",
        "Forest",
        "Dryad Arbor",
    ] {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }
    assert_all_four_paths_accept(
        db,
        "mono-red 60 reach guard",
        &star_request(mono_red_sixty(), vec![], 5),
        5,
    );

    // Kitchen Finks ({1}{G/W}{G/W}) is green-white: illegal in mono-red.
    let mut finks = expand("Lightning Bolt", 4);
    finks.extend(expand("Shock", 3));
    finks.push("Kitchen Finks".to_string());
    finks.extend(expand("Mountain", 52));
    assert_all_four_paths_refuse(
        db,
        "hybrid Kitchen Finks",
        &star_request(finks, vec![], 5),
        5,
        "only one color",
    );

    // Lightning Helix ({R}{W}) is red-white: illegal in mono-red.
    let mut helix = expand("Lightning Bolt", 4);
    helix.extend(expand("Shock", 3));
    helix.push("Lightning Helix".to_string());
    helix.extend(expand("Mountain", 52));
    assert_all_four_paths_refuse(
        db,
        "gold Lightning Helix",
        &star_request(helix, vec![], 5),
        5,
        "only one color",
    );

    // Fire // Ice ("Fire deals 2 damage divided as you choose among one or
    // two targets." // "Tap target permanent. Draw a card.") unions to
    // red-blue across its split halves: illegal in mono-red.
    let mut fire_ice = expand("Lightning Bolt", 4);
    fire_ice.extend(expand("Shock", 3));
    fire_ice.push("Fire // Ice".to_string());
    fire_ice.extend(expand("Mountain", 52));
    assert_all_four_paths_refuse(
        db,
        "split Fire // Ice",
        &star_request(fire_ice, vec![], 5),
        5,
        "only one color",
    );

    // Esika, God of the Tree ({1}{G}{G}) shares its oracle id with The
    // Prismatic Bridge ({W}{U}{B}{R}{G}), so the MDFC unions to all five
    // colours and is illegal even in mono-green.
    let mut esika = expand("Forest", 55);
    esika.extend(expand("Dryad Arbor", 4));
    esika.push("Esika, God of the Tree".to_string());
    assert_all_four_paths_refuse(
        db,
        "MDFC Esika in mono-green",
        &star_request(esika, vec![], 5),
        5,
        "only one color",
    );
}

/// Row 3: a land contributes every colour it could produce — rainbow and
/// runtime-dynamic lands are out, fetches and {C} lands are in, and printed
/// subtypes count (shock lands).
#[test]
fn star_land_rule_bans_rainbow_and_dynamic_lands() {
    let db = shared_card_db().expect("curated card export is required");
    for name in [
        "City of Brass",
        "Polluted Delta",
        "Strip Mine",
        "Exotic Orchard",
        "Command Tower",
        "Reflecting Pool",
        "Blood Crypt",
    ] {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }
    assert_all_four_paths_accept(
        db,
        "mono-red 60 reach guard",
        &star_request(mono_red_sixty(), vec![], 5),
        5,
    );

    // City of Brass ("{T}: Add one mana of any color.") makes all five.
    let mut city = expand("Lightning Bolt", 4);
    city.extend(expand("Shock", 4));
    city.extend(expand("Mountain", 51));
    city.push("City of Brass".to_string());
    assert_all_four_paths_refuse(
        db,
        "City of Brass",
        &star_request(city, vec![], 5),
        5,
        "only one color",
    );

    // Exotic Orchard, Command Tower and Reflecting Pool resolve their colour
    // at runtime, so all three fail closed to all five colours.
    for name in ["Exotic Orchard", "Command Tower", "Reflecting Pool"] {
        let mut dynamic = expand("Lightning Bolt", 4);
        dynamic.extend(expand("Shock", 4));
        dynamic.extend(expand("Mountain", 51));
        dynamic.push(name.to_string());
        assert_all_four_paths_refuse(
            db,
            name,
            &star_request(dynamic, vec![], 5),
            5,
            "only one color",
        );
    }

    // Blood Crypt's printed Swamp/Mountain subtypes are black-red: out of
    // mono-red even before its mana ability is read.
    let mut crypt = expand("Lightning Bolt", 4);
    crypt.extend(expand("Shock", 4));
    crypt.extend(expand("Mountain", 51));
    crypt.push("Blood Crypt".to_string());
    assert_all_four_paths_refuse(
        db,
        "Blood Crypt",
        &star_request(crypt, vec![], 5),
        5,
        "only one color",
    );

    // Polluted Delta ("{T}, Pay 1 life, Sacrifice this land: Search your
    // library for an Island or Swamp card, put it onto the battlefield, then
    // shuffle.") has no mana ability, so the fetch rides along.
    let mut delta = expand("Lightning Bolt", 4);
    delta.extend(expand("Shock", 4));
    delta.extend(expand("Mountain", 48));
    delta.extend(expand("Polluted Delta", 4));
    assert_all_four_paths_accept(
        db,
        "mono-red plus Polluted Delta",
        &star_request(delta, vec![], 5),
        5,
    );

    // Strip Mine ("{T}: Add {C}. ...") makes colourless mana only.
    let mut strip = expand("Lightning Bolt", 4);
    strip.extend(expand("Shock", 4));
    strip.extend(expand("Mountain", 48));
    strip.extend(expand("Strip Mine", 4));
    assert_all_four_paths_accept(
        db,
        "mono-red plus Strip Mine",
        &star_request(strip, vec![], 5),
        5,
    );
}

/// Row 3: a land that grants itself a basic subtype counts the granted
/// colour (Urborg/Yavimaya), and a both-typed land counts as a land.
#[test]
fn star_self_grant_lands_take_their_granted_colour() {
    let db = shared_card_db().expect("curated card export is required");
    for name in [
        "Urborg, Tomb of Yawgmoth",
        "Yavimaya, Cradle of Growth",
        "Dryad Arbor",
        "Swamp",
    ] {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }

    // Urborg ("Each land is a Swamp in addition to its other land types.")
    // grants itself Swamp: black in mono-black, an offender in mono-red.
    let mut urborg_black = expand("Swamp", 56);
    urborg_black.extend(expand("Urborg, Tomb of Yawgmoth", 4));
    assert_all_four_paths_accept(
        db,
        "Urborg in mono-black",
        &star_request(urborg_black, vec![], 5),
        5,
    );
    let mut urborg_red = expand("Lightning Bolt", 4);
    urborg_red.extend(expand("Mountain", 52));
    urborg_red.extend(expand("Urborg, Tomb of Yawgmoth", 4));
    assert_all_four_paths_refuse(
        db,
        "Urborg in mono-red",
        &star_request(urborg_red, vec![], 5),
        5,
        "only one color",
    );

    // Yavimaya ("Each land is a Forest in addition to its other land
    // types.") grants itself Forest: green in mono-green, an offender in
    // mono-red.
    let mut yavimaya_green = expand("Forest", 56);
    yavimaya_green.extend(expand("Yavimaya, Cradle of Growth", 4));
    assert_all_four_paths_accept(
        db,
        "Yavimaya in mono-green",
        &star_request(yavimaya_green, vec![], 5),
        5,
    );
    let mut yavimaya_red = expand("Lightning Bolt", 4);
    yavimaya_red.extend(expand("Mountain", 52));
    yavimaya_red.extend(expand("Yavimaya, Cradle of Growth", 4));
    assert_all_four_paths_refuse(
        db,
        "Yavimaya in mono-red",
        &star_request(yavimaya_red, vec![], 5),
        5,
        "only one color",
    );

    // Dryad Arbor is a Land Creature with the Forest subtype and a green
    // colour indicator: the land rule counts it green either way.
    let mut dryad_green = expand("Forest", 56);
    dryad_green.extend(expand("Dryad Arbor", 4));
    assert_all_four_paths_accept(
        db,
        "Dryad Arbor in mono-green",
        &star_request(dryad_green, vec![], 5),
        5,
    );
    let mut dryad_red = expand("Lightning Bolt", 4);
    dryad_red.extend(expand("Shock", 3));
    dryad_red.push("Dryad Arbor".to_string());
    dryad_red.extend(expand("Mountain", 52));
    assert_all_four_paths_refuse(
        db,
        "Dryad Arbor in mono-red",
        &star_request(dryad_red, vec![], 5),
        5,
        "only one color",
    );
}

/// Row 4: the quick path agrees with full on every deck above by
/// construction (each case runs all four paths); this pins the remaining
/// twins — unknown cards, seat counts, and a 6-seat table.
#[test]
fn star_quick_check_agrees_with_full_on_unknowns_and_seat_counts() {
    let db = shared_card_db().expect("curated card export is required");
    assert_all_four_paths_accept(
        db,
        "mono-red 60 at 5 seats",
        &star_request(mono_red_sixty(), vec![], 5),
        5,
    );
    assert_all_four_paths_accept(
        db,
        "mono-red 60 at 6 seats",
        &star_request(mono_red_sixty(), vec![], 6),
        6,
    );

    assert_all_four_paths_refuse(
        db,
        "4 seats",
        &star_request(mono_red_sixty(), vec![], 4),
        4,
        "5 to 6 players",
    );
    assert_all_four_paths_refuse(
        db,
        "7 seats",
        &star_request(mono_red_sixty(), vec![], 7),
        7,
        "5 to 6 players",
    );

    let mut unknown = expand("Lightning Bolt", 4);
    unknown.extend(expand("Shock", 4));
    unknown.extend(expand("Mountain", 51));
    unknown.push("Unknown Star Probe".to_string());
    let request = star_request(unknown, vec![], 5);
    assert_all_four_paths_refuse(db, "unknown card", &request, 5, "Unknown cards");
    let mut summary_request = request.clone();
    summary_request.summary_only = true;
    let summary = evaluate_deck_compatibility(db, &summary_request);
    assert_eq!(summary.unknown_cards, vec!["Unknown Star Probe"]);
}

fn pid(n: u8) -> PlayerId {
    PlayerId(n)
}

/// Mono-white 60: Swords to Plowshares ("Exile target creature. Its
/// controller gains life equal to its power.") ×4, Plains ×56.
fn mono_white_sixty() -> Vec<String> {
    let mut main = expand("Swords to Plowshares", 4);
    main.extend(expand("Plains", 56));
    main
}

/// Mono-blue 60: sixty Islands ("{T}: Add {U}.").
fn mono_blue_sixty() -> Vec<String> {
    expand("Island", 60)
}

/// Mono-black 60: sixty Swamps ("{T}: Add {B}.").
fn mono_black_sixty() -> Vec<String> {
    expand("Swamp", 60)
}

/// Mono-green 60: sixty Forests ("{T}: Add {G}.").
fn mono_green_sixty() -> Vec<String> {
    expand("Forest", 60)
}

/// Colourless 60: Wastes ("{T}: Add {C}.") ×56, Sol Ring ×4.
fn colourless_sixty() -> Vec<String> {
    let mut main = expand("Wastes", 56);
    main.extend(expand("Sol Ring", 4));
    main
}

fn assert_names_available(db: &CardDatabase, names: &[&str]) {
    for name in names {
        assert!(
            db.get_face_by_name(name).is_some(),
            "curated export must carry {name}"
        );
    }
}

fn seat_list(main_deck: Vec<String>) -> PlayerDeckList {
    PlayerDeckList {
        main_deck,
        ..Default::default()
    }
}

/// Resolve + load, without starting: the real load path shared by every
/// rows-5–8 state, so recording is always covered end to end.
fn load_game(config: FormatConfig, mains: Vec<Vec<String>>) -> GameState {
    let db = shared_card_db().expect("curated card export is required");
    let combos = ComboTable::default();
    let seats = mains.len() as u8;
    let mut lists = mains.into_iter().map(seat_list);
    let list = DeckList {
        player: lists.next().expect("at least one seat"),
        opponent: lists.next().expect("at least two seats"),
        ai_decks: lists.collect(),
        ..Default::default()
    };
    let payload = resolve_deck_list(db, &combos, &list);
    let mut state = GameState::new(config, seats, 7);
    load_and_hydrate_decks(&mut state, &payload, Some(db));
    state
}

fn load_star_game(mains: Vec<Vec<String>>) -> GameState {
    load_game(FormatConfig::star(), mains)
}

/// Start without mulligan or rotation: afterwards `seat_order` is exactly the
/// recorded wheel (or untouched when the colour map is incomplete).
fn start_no_rotation(state: &mut GameState) {
    start_game_skip_mulligan(state);
}

fn set_life(state: &mut GameState, player: PlayerId, life: i32) {
    state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("seat exists")
        .life = life;
}

fn is_eliminated(state: &GameState, player: PlayerId) -> bool {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("seat exists")
        .is_eliminated
}

fn living(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .map(|p| p.id)
        .collect()
}

/// The player ids named by elimination events (both loss and elimination
/// variants), in emission order.
fn elimination_ids(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, .. } | GameEvent::PlayerEliminated { player_id } => {
                Some(*player_id)
            }
            _ => None,
        })
        .collect()
}

/// The two ring-adjacent seats (allies by position) of `player`.
fn neighbours(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    let ring = &state.seat_order;
    let pos = ring
        .iter()
        .position(|&seat| seat == player)
        .expect("seat is on the ring");
    vec![
        ring[(pos + 1) % ring.len()],
        ring[(pos + ring.len() - 1) % ring.len()],
    ]
}

/// Park the game on a plain priority window so the SBA/entitlement funnels run
/// against a settled position (test-only precondition arrangement; the ACT
/// that follows always runs through the named real entry).
fn ready_priority(state: &mut GameState, player: PlayerId) {
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn run_sba(state: &mut GameState) -> Vec<GameEvent> {
    let mut events = Vec::new();
    check_state_based_actions(state, &mut events);
    events
}

/// Row 5: five mono decks submitted scrambled seat the WUBRG ring — colours
/// recorded pre-contest, ring sorted by `(color_rank, seat_index)`.
///
/// Revert guard: dropping the reorder call leaves `seat_order` at `0..n` and
/// the exact-order equality flips.
#[test]
fn star_seats_the_wubrg_ring_from_five_mono_decks() {
    use ManaColor::{Black, Blue, Green, Red, White};
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(
        db,
        &[
            "Swords to Plowshares",
            "Plains",
            "Island",
            "Swamp",
            "Lightning Bolt",
            "Shock",
            "Mountain",
            "Forest",
        ],
    );
    // Submitted scrambled: G, R, B, U, W.
    let mut state = load_star_game(vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    assert_eq!(
        state.star_seat_colors.len(),
        5,
        "reach: every seat recorded its colour pre-contest"
    );
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(4), pid(3), pid(2), pid(1), pid(0)]
    );
    let wheel: Vec<Option<ManaColor>> = state
        .seat_order
        .iter()
        .map(|seat| state.star_seat_colors[seat])
        .collect();
    assert_eq!(
        wheel,
        vec![Some(White), Some(Blue), Some(Black), Some(Red), Some(Green)]
    );
}

/// Row 5: a colourless deck takes the last bucket (rank 5, after green).
#[test]
fn star_seats_colourless_last() {
    use ManaColor::{Black, Blue, Red, White};
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Wastes", "Sol Ring"]);
    // Submitted: C, R, W, U, B.
    let mut state = load_star_game(vec![
        colourless_sixty(),
        mono_red_sixty(),
        mono_white_sixty(),
        mono_blue_sixty(),
        mono_black_sixty(),
    ]);
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(2), pid(3), pid(4), pid(1), pid(0)]
    );
    let wheel: Vec<Option<ManaColor>> = state
        .seat_order
        .iter()
        .map(|seat| state.star_seat_colors[seat])
        .collect();
    assert_eq!(
        wheel,
        vec![Some(White), Some(Blue), Some(Black), Some(Red), None]
    );
}

/// Row 5: duplicate colours keep submission order via the explicit
/// `(rank, index)` key — never stable-sort reliance.
#[test]
fn star_breaks_duplicate_colours_by_seat_index() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(
        db,
        &[
            "Swords to Plowshares",
            "Plains",
            "Island",
            "Swamp",
            "Lightning Bolt",
            "Shock",
            "Mountain",
        ],
    );
    // Submitted: R, W, R, U, B — the two reds hold their relative order.
    let mut state = load_star_game(vec![
        mono_red_sixty(),
        mono_white_sixty(),
        mono_red_sixty(),
        mono_blue_sixty(),
        mono_black_sixty(),
    ]);
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(1), pid(3), pid(4), pid(0), pid(2)]
    );
}

/// Row 5 hostile: an illegal two-colour deck buckets WUBRG-first
/// (deterministically White here) — recording never validates — while the
/// validator refuses it beside its legal twin.
#[test]
fn star_buckets_an_illegal_two_colour_deck_wubrg_first() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Plains", "Mountain"]);
    let mut mixed = expand("Plains", 30);
    mixed.extend(expand("Mountain", 30));
    assert_all_four_paths_refuse(
        db,
        "white-red mix",
        &star_request(mixed.clone(), vec![], 5),
        5,
        "only one color",
    );
    assert_all_four_paths_accept(
        db,
        "mono-white twin",
        &star_request(mono_white_sixty(), vec![], 5),
        5,
    );

    let mut state = load_star_game(vec![
        mixed,
        mono_blue_sixty(),
        mono_black_sixty(),
        mono_red_sixty(),
        mono_green_sixty(),
    ]);
    assert_eq!(
        state.star_seat_colors[&pid(0)],
        Some(ManaColor::White),
        "WUBRG-first bucket"
    );
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(0), pid(1), pid(2), pid(3), pid(4)]
    );
}

/// Row 5 F6: a synthetic state with no recorded colours starts untouched —
/// the empty map is a fail-open no-op, with no panic.
#[test]
fn star_start_is_a_noop_without_recorded_colours() {
    let mut state = GameState::new(FormatConfig::star(), 5, 7);
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(0), pid(1), pid(2), pid(3), pid(4)]
    );
}

/// Row 5 F6: one seat missing from the map vetoes the whole reorder.
#[test]
fn star_start_is_a_noop_with_a_partial_colour_map() {
    let mut state = GameState::new(FormatConfig::star(), 5, 7);
    for seat in [0u8, 1, 2, 3] {
        state
            .star_seat_colors
            .insert(pid(seat), Some(ManaColor::Red));
    }
    state.seat_order = vec![pid(4), pid(0), pid(3), pid(1), pid(2)];
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(4), pid(0), pid(3), pid(1), pid(2)]
    );
}

/// Row 5 F6: `start_game_winner_plays_first` reorders twice (once per
/// delegated start) — the fixpoint makes the double call identity, so the
/// final ring is the wheel rotated once onto the contest winner.
#[test]
fn star_double_reorder_through_winner_plays_first_is_idempotent() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mains = || {
        vec![
            mono_green_sixty(),
            mono_red_sixty(),
            mono_black_sixty(),
            mono_blue_sixty(),
            mono_white_sixty(),
        ]
    };
    let mut plain = load_star_game(mains());
    start_no_rotation(&mut plain);
    assert_eq!(
        plain.seat_order,
        vec![pid(4), pid(3), pid(2), pid(1), pid(0)],
        "reach: the single reorder established the wheel"
    );

    let mut doubled = load_star_game(mains());
    let result = start_game_winner_plays_first(&mut doubled);
    let winner = result
        .events
        .iter()
        .find_map(|event| match event {
            GameEvent::StartingPlayerContest { winner, .. } => Some(*winner),
            _ => None,
        })
        .expect("the contest ran and named a winner");
    let mut expected = plain.seat_order.clone();
    let winner_pos = expected
        .iter()
        .position(|&seat| seat == winner)
        .expect("the winner is on the ring");
    expected.rotate_left(winner_pos);
    assert_eq!(doubled.seat_order, expected);
}

/// Row 5 serde compat (owed P1 item 5): legacy JSON without the field
/// deserializes to an empty map and reorders as a no-op; a full round-trip
/// preserves the recorded colours.
#[test]
fn star_legacy_json_without_seat_colours_loads_empty_and_noops() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let state = load_star_game(vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    assert_eq!(state.star_seat_colors.len(), 5);

    let round_tripped: GameState =
        serde_json::from_value(serde_json::to_value(&state).expect("serialize")).expect("parse");
    assert_eq!(round_tripped.star_seat_colors, state.star_seat_colors);

    let mut legacy = serde_json::to_value(&state).expect("serialize");
    legacy
        .as_object_mut()
        .expect("state serializes as an object")
        .remove("star_seat_colors");
    let mut parsed: GameState = serde_json::from_value(legacy).expect("legacy parse");
    assert!(
        parsed.star_seat_colors.is_empty(),
        "a pre-Star save loads an empty map"
    );
    parsed.seat_order = vec![pid(4), pid(0), pid(3), pid(1), pid(2)];
    start_no_rotation(&mut parsed);
    assert_eq!(
        parsed.seat_order,
        vec![pid(4), pid(0), pid(3), pid(1), pid(2)],
        "old replays are behaviour-identical: the empty map no-ops"
    );
}

/// Row 5 F3a: recording unions the SAME faces the validator reads — 4×
/// front-named "Westvale Abbey" (a colourless Land front, `face_index:0`)
/// plus 56× Wastes records mono-black, exactly the validator's colour, via
/// the shared-id (`04eeb9ad-…`) back face "Ormendahl, Profane Prince"
/// (`color_override:[Black]`).
///
/// Revert guard: dropping the resolve-time stamp mis-buckets this seat
/// colourless (entry faces alone are ∅).
#[test]
fn star_recording_unions_the_shared_id_other_face_like_the_validator() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(
        db,
        &["Westvale Abbey", "Ormendahl, Profane Prince", "Wastes"],
    );
    let mut abbey = expand("Westvale Abbey", 4);
    abbey.extend(expand("Wastes", 56));
    assert_all_four_paths_accept(
        db,
        "abbey mono-black",
        &star_request(abbey.clone(), vec![], 5),
        5,
    );

    let state = load_star_game(vec![
        abbey,
        mono_white_sixty(),
        mono_blue_sixty(),
        mono_red_sixty(),
        mono_green_sixty(),
    ]);
    assert_eq!(
        state.star_seat_colors[&pid(0)],
        Some(ManaColor::Black),
        "the stamp carries Ormendahl's Black onto the Abbey seat"
    );
    // Reach: without the Abbey the same shell records colourless, so the
    // stamp — not the Wastes — tips this bucket.
    let plain = load_star_game(vec![
        colourless_sixty(),
        mono_white_sixty(),
        mono_blue_sixty(),
        mono_red_sixty(),
        mono_green_sixty(),
    ]);
    assert_eq!(plain.star_seat_colors[&pid(0)], None);
}

/// Row 5 F3b: recording reads EXACTLY the validator's slots (main, sideboard,
/// commander, signature spell) as defence-in-depth — 60× Wastes plus an
/// Island in the signature slot records Blue even though the shape is
/// validator-illegal (the seam verdict is illegal — "Star does not use a
/// signature spell slot" — never a colour).
#[test]
fn star_recording_reads_the_signature_slot_on_a_validator_illegal_shape() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Wastes", "Island"]);
    let mut illegal = star_request(expand("Wastes", 60), vec![], 5);
    illegal.signature_spell = vec!["Island".to_string()];
    // All four paths refuse at the seam (the shared helper cannot serve here:
    // it forwards no signature slot to game entry, so each path is pinned
    // explicitly with the slot attached).
    let gate = evaluate_deck_format_gate(db, &illegal);
    assert!(!gate.compatible, "signature slot: gate must refuse");
    assert!(
        gate.reasons
            .iter()
            .any(|r| r.contains("signature spell slot")),
        "signature slot: {:?}",
        gate.reasons
    );
    let full = evaluate_deck_compatibility(db, &illegal);
    assert_eq!(
        full.selected_format_compatible,
        Some(false),
        "signature slot: full path must refuse"
    );
    let mut summary_request = illegal.clone();
    summary_request.summary_only = true;
    let summary = evaluate_deck_compatibility(db, &summary_request);
    assert_eq!(
        summary.selected_format_compatible,
        Some(false),
        "signature slot: quick path must refuse"
    );
    assert!(
        summary
            .selected_format_reasons
            .iter()
            .any(|r| r.contains("signature spell slot")),
        "signature slot: {:?}",
        summary.selected_format_reasons
    );
    let game_entry = validate_name_deck_for_format_full(
        db,
        &illegal.main_deck,
        &illegal.sideboard,
        &illegal.commander,
        &[],
        &[],
        &[],
        &illegal.signature_spell,
        &[],
        &FormatConfig::star(),
        Some(MatchType::Bo1),
        5,
    );
    assert!(
        game_entry.is_err(),
        "signature slot: game entry must refuse"
    );
    assert!(
        game_entry
            .unwrap_err()
            .iter()
            .any(|r| r.contains("signature spell slot")),
        "signature slot: game entry must preserve the seam verdict"
    );

    let combos = ComboTable::default();
    let mut seat = seat_list(expand("Wastes", 60));
    seat.signature_spell = vec!["Island".to_string()];
    let list = DeckList {
        player: seat,
        opponent: seat_list(mono_white_sixty()),
        ai_decks: vec![
            seat_list(mono_blue_sixty()),
            seat_list(mono_red_sixty()),
            seat_list(mono_green_sixty()),
        ],
        ..Default::default()
    };
    let payload = resolve_deck_list(db, &combos, &list);
    let mut state = GameState::new(FormatConfig::star(), 5, 7);
    load_and_hydrate_decks(&mut state, &payload, Some(db));
    assert_eq!(
        state.star_seat_colors[&pid(0)],
        Some(ManaColor::Blue),
        "recording-side slot coverage: the signature Island counts"
    );
}

/// Row 5: the 6-seat twin — WUBRG plus colourless, submitted scrambled,
///
/// seats the six-wheel with colourless last.
#[test]
fn star_seats_the_six_wheel_with_colourless_last() {
    use ManaColor::{Black, Blue, Green, Red, White};
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(
        db,
        &[
            "Swords to Plowshares",
            "Plains",
            "Island",
            "Swamp",
            "Sol Ring",
            "Wastes",
            "Forest",
        ],
    );
    // Submitted: C, G, R, B, U, W.
    let mut state = load_star_game(vec![
        colourless_sixty(),
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    start_no_rotation(&mut state);
    assert_eq!(
        state.seat_order,
        vec![pid(5), pid(4), pid(3), pid(2), pid(1), pid(0)]
    );
    let wheel: Vec<Option<ManaColor>> = state
        .seat_order
        .iter()
        .map(|seat| state.star_seat_colors[seat])
        .collect();
    assert_eq!(
        wheel,
        vec![
            Some(White),
            Some(Blue),
            Some(Black),
            Some(Red),
            Some(Green),
            None
        ]
    );
}

/// The full adjacency table through the pub seam on a real started wheel:
/// every seat's living enemies in ring order, neighbours excluded. (The
/// in-crate `star_enemies` tables pin the same relation including departed
/// seats; here every seat is living so the two coincide.)
fn assert_wheel_adjacency(state: &GameState, offsets: &[usize]) {
    let ring = state.seat_order.clone();
    for (pos, seat) in ring.iter().enumerate() {
        let mut expected: Vec<PlayerId> = offsets
            .iter()
            .map(|offset| ring[(pos + *offset) % ring.len()])
            .collect();
        expected.sort_by_key(|enemy| ring.iter().position(|seat| seat == enemy).unwrap());
        assert_eq!(
            tactical_targets(state, *seat),
            expected,
            "seat {seat:?} on the started wheel"
        );
        for ally in neighbours(state, *seat) {
            assert!(
                !tactical_targets(state, *seat).contains(&ally),
                "neighbour {ally:?} is not an enemy of {seat:?}"
            );
        }
    }
}

/// Row 6: 5 seats → 2 across (offsets 2, 3) on a real-load-path wheel.
#[test]
fn star_five_seat_wheel_has_two_enemies_per_seat() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    start_no_rotation(&mut state);
    assert_wheel_adjacency(&state, &[2, 3]);
}

/// Row 6: the 6-seat twin — 3 across (offsets 2, 3, 4).
#[test]
fn star_six_seat_wheel_has_three_enemies_per_seat() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(
        db,
        &["Island", "Swamp", "Forest", "Plains", "Wastes", "Sol Ring"],
    );
    let mut state = load_star_game(vec![
        colourless_sixty(),
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    start_no_rotation(&mut state);
    assert_wheel_adjacency(&state, &[2, 3, 4]);
}

/// Row 6 hostile: starting-player rotation preserves every seat's enemy set —
/// reorder-then-rotate keeps adjacency from the wheel.
#[test]
fn star_enemies_survive_starting_player_rotation() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mains = || {
        vec![
            mono_green_sixty(),
            mono_red_sixty(),
            mono_black_sixty(),
            mono_blue_sixty(),
            mono_white_sixty(),
        ]
    };
    let mut plain = load_star_game(mains());
    start_no_rotation(&mut plain);
    let mut rotated = load_star_game(mains());
    start_game_with_starting_player(&mut rotated, pid(2));
    assert_ne!(
        rotated.seat_order, plain.seat_order,
        "reach: the rotation really moved the ring"
    );
    for seat in plain.seat_order.clone() {
        let mut before = tactical_targets(&plain, seat);
        let mut after = tactical_targets(&rotated, seat);
        before.sort();
        after.sort();
        assert_eq!(before, after, "enemy set of {seat:?}");
    }
}

/// Row 6 hostile: a reversed turn direction leaves the relation untouched —
/// enemies read ring adjacency, never turn order.
#[test]
fn star_enemies_ignore_reversed_turn_direction() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    start_no_rotation(&mut state);
    let before: Vec<Vec<PlayerId>> = state
        .seat_order
        .clone()
        .into_iter()
        .map(|seat| tactical_targets(&state, seat))
        .collect();
    state.turn_direction = TurnDirection::Reversed;
    for (seat, enemies) in state.seat_order.clone().into_iter().zip(before) {
        assert_eq!(tactical_targets(&state, seat), enemies);
    }
}

/// Row 6 D-P2-1: degenerate 2-seat and 3-seat rings have no enemies and never
/// win vacuously — eliminating down to one living seat continues the game
/// (1-seat trivially enemy-free).
#[test]
fn star_degenerate_rings_have_no_enemies_and_continue() {
    for seats in [2u8, 3] {
        let mut state = GameState::new(FormatConfig::star(), seats, 7);
        for seat in 0..seats {
            assert!(
                tactical_targets(&state, pid(seat)).is_empty(),
                "{seats}-seat ring, seat {seat}"
            );
        }
        let mut events = Vec::new();
        let fallen: Vec<PlayerId> = (1..seats).map(pid).collect();
        eliminate_players_simultaneously(&mut state, &fallen, LossReason::LifeTotal, &mut events);
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "{seats}-seat ring, living==1: the game continues winnerless"
        );
        assert!(game_winners(&state).is_empty());
        assert!(!is_eliminated(&state, pid(0)));
    }
    let solo = GameState::new(FormatConfig::star(), 1, 7);
    assert!(tactical_targets(&solo, pid(0)).is_empty());
}

/// Row 6-infra: the tactical seam splits enemies from allies, drops departed
/// enemies, and is exactly `opponents()` off-Star — including the 2-player
/// cert path and 2HG teammate exclusion.
#[test]
fn star_tactical_targets_split_enemies_allies_and_match_opponents_off_star() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]);
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    assert_eq!(
        tactical_targets(&state, winner),
        vec![first_enemy, second_enemy]
    );
    for ally in neighbours(&state, winner) {
        assert!(
            !tactical_targets(&state, winner).contains(&ally),
            "ally {ally:?} is never a tactical target"
        );
    }

    ready_priority(&mut state, winner);
    set_life(&mut state, first_enemy, 0);
    run_sba(&mut state);
    assert_eq!(
        tactical_targets(&state, winner),
        vec![second_enemy],
        "a departed enemy drops out of the living set"
    );

    // Off-Star the seam is `opponents()` — the 2-player cert path intact.
    let duel = GameState::new(FormatConfig::standard(), 2, 7);
    assert_eq!(
        tactical_targets(&duel, pid(0)),
        opponents(&duel, pid(0)),
        "non-Star identity"
    );
    assert_eq!(tactical_targets(&duel, pid(0)), vec![pid(1)]);

    // 2HG teammate exclusion rides the non-Star arm untouched.
    let giants = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    assert_eq!(
        tactical_targets(&giants, pid(0)),
        opponents(&giants, pid(0)),
        "non-Star identity"
    );
    assert_eq!(
        tactical_targets(&giants, pid(0)),
        vec![pid(2), pid(3)],
        "the teammate stays excluded"
    );
}

/// The five mono decks in scrambled submission order (G, R, B, U, W),
/// shared by every win/loss row.
fn scrambled_five_mono() -> Vec<Vec<String>> {
    vec![
        mono_green_sixty(),
        mono_red_sixty(),
        mono_black_sixty(),
        mono_blue_sixty(),
        mono_white_sixty(),
    ]
}

/// Row 7a: the last enemy's life loss through the SBA pipeline wins —
/// allies stay living and the funnels emit no extra eliminations.
///
/// Revert guard: restoring the old 0-or-1 rule misses this win (three seats
/// still live) — the `GameOver` equality flips.
#[test]
fn star_life_loss_leaf_wins_and_keeps_allies_living() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    set_life(&mut state, first_enemy, 0);
    let first_events = run_sba(&mut state);
    assert!(
        is_eliminated(&state, first_enemy),
        "reach: the SBA pipeline eliminated the first enemy"
    );
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "one living enemy left: the game continues"
    );

    set_life(&mut state, second_enemy, 0);
    let second_events = run_sba(&mut state);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(game_winners(&state), vec![winner]);
    for ally in neighbours(&state, winner) {
        assert!(!is_eliminated(&state, ally), "ally {ally:?} stays living");
    }
    let mut ids = elimination_ids(&first_events);
    ids.extend(elimination_ids(&second_events));
    assert!(
        ids.iter()
            .all(|id| *id == first_enemy || *id == second_enemy),
        "no extra elimination events: {ids:?}"
    );
    assert!(ids.contains(&first_enemy) && ids.contains(&second_enemy));
    assert!(
        elimination_ids(&second_events)
            .iter()
            .all(|id| *id == second_enemy),
        "the second SBA names only the second enemy"
    );
}

/// Row 7a reach-guard: the same shape in free-for-all still ends at one
/// living seat — the 0-or-1 rule survives as the non-Star path.
#[test]
fn free_for_all_twin_still_ends_at_one_living_seat() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_game(FormatConfig::free_for_all(), scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let survivor = ring[0];
    ready_priority(&mut state, survivor);
    for seat in ring.iter().skip(1) {
        set_life(&mut state, *seat, 0);
    }
    run_sba(&mut state);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(survivor)
        }
    );
    assert_eq!(game_winners(&state), vec![survivor]);
}

/// Row 7a R4: two mutual enemies left 1v1 continue (emergent — not
/// special-cased), and the survivor of the pair wins.
#[test]
fn star_mutual_enemy_pair_continues_then_decides() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (first, second) = (ring[0], ring[2]);
    ready_priority(&mut state, first);

    for fallen in [ring[1], ring[3], ring[4]] {
        set_life(&mut state, fallen, 0);
        run_sba(&mut state);
        assert!(
            is_eliminated(&state, fallen),
            "reach: {fallen:?} left through the SBA pipeline"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "the game continues while mutual enemies live"
        );
    }
    let mut pair = living(&state);
    pair.sort();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(pair, expected);

    set_life(&mut state, second, 0);
    run_sba(&mut state);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(first)
        }
    );
    assert_eq!(game_winners(&state), vec![first]);
}

/// Row 7b: ten poison counters eliminate through the SBA pipeline and win
/// like any other leaf.
#[test]
fn star_poison_leaf_wins() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    set_life(&mut state, first_enemy, 0);
    run_sba(&mut state);
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "one living enemy left: the game continues"
    );

    state
        .players
        .iter_mut()
        .find(|p| p.id == second_enemy)
        .expect("seat exists")
        .poison_counters = 10;
    run_sba(&mut state);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(game_winners(&state), vec![winner]);
}

/// Row 7b: drawing from an empty library flags the deck-out through the
/// real draw resolver, and the SBA pipeline turns it into the win.
#[test]
fn star_decking_leaf_wins() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    set_life(&mut state, first_enemy, 0);
    run_sba(&mut state);
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "one living enemy left: the game continues"
    );

    state
        .players
        .iter_mut()
        .find(|p| p.id == second_enemy)
        .expect("seat exists")
        .library
        .clear();
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        vec![],
        ObjectId(100),
        second_enemy,
    );
    draw::resolve(&mut state, &ability, &mut Vec::new()).expect("the draw resolves");
    assert!(
        state
            .players
            .iter()
            .find(|p| p.id == second_enemy)
            .expect("seat exists")
            .drew_from_empty_library,
        "reach: the empty draw flagged the deck-out"
    );
    run_sba(&mut state);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(game_winners(&state), vec![winner]);
}

/// Row 7c: the last enemy's concession through `engine::apply` wins —
/// allies stay living and no extra eliminations fire.
///
/// Revert guard: bypassing `concede()` leaves the departure-trigger scan
/// uncovered — the applied action is the claim.
#[test]
fn star_concede_leaf_wins_and_keeps_allies_living() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    set_life(&mut state, first_enemy, 0);
    run_sba(&mut state);
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "one living enemy left: the game continues"
    );

    let result = apply(
        &mut state,
        second_enemy,
        GameAction::Concede {
            player_id: second_enemy,
        },
    )
    .expect("concede applies");
    assert!(
        is_eliminated(&state, second_enemy),
        "reach: the conceder left"
    );
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(game_winners(&state), vec![winner]);
    for ally in neighbours(&state, winner) {
        assert!(!is_eliminated(&state, ally), "ally {ally:?} stays living");
    }
    let ids = elimination_ids(&result.events);
    assert!(
        !ids.is_empty() && ids.iter().all(|id| *id == second_enemy),
        "the concession names only the conceder: {ids:?}"
    );
}

/// Row 7c hostile: a non-enemy's concession continues the game.
#[test]
fn star_non_enemy_concession_continues() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, ally) = (ring[0], ring[1]);
    ready_priority(&mut state, winner);

    apply(&mut state, ally, GameAction::Concede { player_id: ally }).expect("concede applies");
    assert!(is_eliminated(&state, ally), "reach: the ally left");
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "an ally's concession wins nothing"
    );
    assert!(game_winners(&state).is_empty());
}

/// Row 7c reach-guard: free-for-all concessions still end at one living seat.
#[test]
fn free_for_all_concessions_end_at_one_living_seat() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_game(FormatConfig::free_for_all(), scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let survivor = ring[0];
    ready_priority(&mut state, survivor);
    for seat in ring.iter().skip(1) {
        apply(&mut state, *seat, GameAction::Concede { player_id: *seat })
            .expect("concede applies");
    }
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(survivor)
        }
    );
    assert_eq!(game_winners(&state), vec![survivor]);
}

/// Row 7d-int: both enemies leaving in one simultaneous batch wins at once
/// (CR 704.3 shape through the pub entry).
#[test]
fn star_simultaneous_enemy_leaves_win_at_once() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    let mut events = Vec::new();
    eliminate_players_simultaneously(
        &mut state,
        &[first_enemy, second_enemy],
        LossReason::LifeTotal,
        &mut events,
    );
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(game_winners(&state), vec![winner]);
}

/// Row 7d-int CR 704.3: leaving WITH your last enemy wins nothing — departed
/// players cannot win, and the two surviving allies continue enemy-to-enemy.
#[test]
fn star_leaving_with_your_last_enemy_wins_nothing() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);

    set_life(&mut state, first_enemy, 0);
    run_sba(&mut state);
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "reach: one living enemy left"
    );

    let mut events = Vec::new();
    eliminate_players_simultaneously(
        &mut state,
        &[winner, second_enemy],
        LossReason::LifeTotal,
        &mut events,
    );
    assert!(
        is_eliminated(&state, winner),
        "reach: the would-be winner left too"
    );
    assert!(
        !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
        "CR 704.3: the departed seat wins nothing"
    );
    assert!(game_winners(&state).is_empty());
    let mut still_there = living(&state);
    still_there.sort();
    let mut allies = neighbours(&state, winner);
    allies.sort();
    assert_eq!(still_there, allies);
}

/// Row 7d-int: nobody left is a draw (CR 104.4a analogue) with no winners.
#[test]
fn star_zero_left_is_a_draw() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let first = state.seat_order[0];
    ready_priority(&mut state, first);

    let mut events = Vec::new();
    let everyone = state.seat_order.clone();
    eliminate_players_simultaneously(&mut state, &everyone, LossReason::LifeTotal, &mut events);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver { winner: None },
        "reach: the table drew"
    );
    assert!(game_winners(&state).is_empty());
}

/// Row 7d-int reach-guard: free-for-all batch leaves keep the 0-or-1 rule —
/// four at once crowns the survivor, five at once draws.
#[test]
fn free_for_all_batch_leaves_keep_the_zero_or_one_rule() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);

    let mut state = load_game(FormatConfig::free_for_all(), scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    ready_priority(&mut state, ring[0]);
    let mut events = Vec::new();
    eliminate_players_simultaneously(&mut state, &ring[1..], LossReason::LifeTotal, &mut events);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(ring[0])
        }
    );
    assert_eq!(game_winners(&state), vec![ring[0]]);

    let mut drawn = load_game(FormatConfig::free_for_all(), scrambled_five_mono());
    start_no_rotation(&mut drawn);
    let first = drawn.seat_order[0];
    ready_priority(&mut drawn, first);
    let mut events = Vec::new();
    let everyone = drawn.seat_order.clone();
    eliminate_players_simultaneously(&mut drawn, &everyone, LossReason::LifeTotal, &mut events);
    assert_eq!(drawn.waiting_for, WaitingFor::GameOver { winner: None });
    assert!(game_winners(&drawn).is_empty());
}

/// Row 8: two seats whose last living enemies fall in one event co-win — the
/// terminal record names the first in seat order while `game_winners` names
/// both.
///
/// Revert guard: restoring the `winning_side` path drops the co-winner and
/// the two-seat equality flips.
#[test]
fn star_simultaneous_last_enemies_co_win() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (first, second) = (ring[0], ring[1]);
    ready_priority(&mut state, first);

    // Seats 0 and 1 are mutual neighbours; ring[2..5] covers both seats'
    // enemy sets, so one batch completes them together.
    let mut events = Vec::new();
    eliminate_players_simultaneously(&mut state, &ring[2..5], LossReason::LifeTotal, &mut events);
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(first)
        },
        "the record names the first winner in seat order"
    );
    assert_eq!(game_winners(&state), vec![first, second]);
}

/// Row 8 trio: no winners in progress or on a draw, and a single winner
/// equals the terminal record.
#[test]
fn star_winning_set_is_empty_in_progress_and_on_a_draw() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);

    let mut ongoing = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut ongoing);
    assert!(
        game_winners(&ongoing).is_empty(),
        "a game in progress has no winners"
    );

    let first = ongoing.seat_order[0];
    ready_priority(&mut ongoing, first);
    let mut events = Vec::new();
    let everyone = ongoing.seat_order.clone();
    eliminate_players_simultaneously(&mut ongoing, &everyone, LossReason::LifeTotal, &mut events);
    assert_eq!(
        ongoing.waiting_for,
        WaitingFor::GameOver { winner: None },
        "reach: the table drew"
    );
    assert!(game_winners(&ongoing).is_empty());

    let mut decided = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut decided);
    let ring = decided.seat_order.clone();
    ready_priority(&mut decided, ring[0]);
    set_life(&mut decided, ring[2], 0);
    run_sba(&mut decided);
    set_life(&mut decided, ring[3], 0);
    run_sba(&mut decided);
    let WaitingFor::GameOver {
        winner: Some(record),
    } = decided.waiting_for
    else {
        panic!("reach: the game ended with a winner");
    };
    assert_eq!(game_winners(&decided), vec![record]);
}

/// Row 8 match boundary: Star is best-of-one, so completing the match leaves
/// the terminal wait (and the winning set) in place — `game_winners` keeps
/// answering until a wait move that never comes for Star.
#[test]
fn star_match_completion_keeps_the_terminal_wait_and_winners() {
    let db = shared_card_db().expect("curated card export is required");
    assert_names_available(db, &["Island", "Swamp", "Forest", "Plains"]);
    let mut state = load_star_game(scrambled_five_mono());
    start_no_rotation(&mut state);
    let ring = state.seat_order.clone();
    let (winner, first_enemy, second_enemy) = (ring[0], ring[2], ring[3]);
    ready_priority(&mut state, winner);
    set_life(&mut state, first_enemy, 0);
    set_life(&mut state, second_enemy, 0);

    apply(&mut state, winner, GameAction::PassPriority).expect("priority passes");
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(winner)
        }
    );
    assert_eq!(
        state.match_phase,
        MatchPhase::Completed,
        "reach: the Bo1 match completed through the apply pipeline"
    );
    assert_eq!(game_winners(&state), vec![winner]);
}
