//! Star (Pentagram) foundation tests: registration pins (row 1), the
//! mono-colour deck rule (rows 2–3), and quick/full agreement (row 4).
//!
//! Every deck case below runs the four-way agreement battery (P2P gate,
//! full compatibility, summary compatibility, game-entry validation), so
//! row 4's quick/full twins hold for every seam by construction; the last
//! test adds the unknown-card and seat-count twins. All cards are real
//! printed cards from the curated export with verbatim Oracle text.

use std::str::FromStr;

use crate::support::shared_card_db;
use engine::database::CardDatabase;
use engine::game::deck_validation::{
    evaluate_deck_compatibility, evaluate_deck_format_gate, validate_name_deck_for_format_full,
    DeckCompatibilityRequest,
};
use engine::types::format::{
    CardPool, CommanderPairing, DealOrder, DeckCopyLimit, DeckSizeAuthority, DeckSizeRule,
    DeckSizeSubject, DeckSupply, EntryOwnership, FormatConfig, FormatGroup, FormatTopology,
    FreeRevealMulligan, GameFormat, OpeningHandEquivalence, SelectedFormat, SharedZones,
    SideboardPolicy, WinRule,
};
use engine::types::match_config::MatchType;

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
