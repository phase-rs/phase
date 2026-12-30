use std::thread;
use std::time::Duration;

use reqwest::blocking::Client;
use scraper::{Html, Selector};

use crate::feed::{CommanderEntry, DeckEntry, FeedDeck, FinishIntent, Printing, SourcePrinting};

pub struct ScrapeConfig {
    pub format: String,
    pub top_n: usize,
    pub delay_ms: u64,
}

pub fn scrape_metagame(client: &Client, config: &ScrapeConfig) -> Vec<FeedDeck> {
    let url = format!("https://www.mtggoldfish.com/metagame/{}", config.format);

    eprintln!("Fetching metagame page: {url}");
    let resp = match client.get(&url).send() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Failed to fetch metagame page: {e}");
            return Vec::new();
        }
    };

    let body = match resp.text() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Failed to read response: {e}");
            return Vec::new();
        }
    };

    let document = Html::parse_document(&body);

    // MTGGoldfish puts deck names in .archetype-tile-title > span > a.
    // We select the title divs, then find the first link inside each one.
    let title_sel = Selector::parse(".archetype-tile-title").expect("valid CSS selector");
    let link_sel = Selector::parse("a").expect("valid CSS selector");

    let mut deck_urls: Vec<(String, String)> = Vec::new();
    for title_el in document.select(&title_sel) {
        for link in title_el.select(&link_sel) {
            if let Some(href) = link.value().attr("href") {
                if !href.contains("/archetype/") {
                    continue;
                }
                let name = link.text().collect::<String>().trim().to_string();
                if name.is_empty() {
                    continue;
                }
                // Strip fragment (#online, #paper) from the URL
                let base_url = href.split('#').next().unwrap_or(href);
                let full_url = if base_url.starts_with("http") {
                    base_url.to_string()
                } else {
                    format!("https://www.mtggoldfish.com{base_url}")
                };
                // Deduplicate by URL
                if !deck_urls.iter().any(|(u, _)| u == &full_url) {
                    deck_urls.push((full_url, name));
                }
            }
        }
        if deck_urls.len() >= config.top_n {
            break;
        }
    }

    eprintln!("Found {} deck links", deck_urls.len());

    let mut decks = Vec::new();
    for (i, (url, archetype_name)) in deck_urls.iter().enumerate() {
        if i > 0 {
            thread::sleep(Duration::from_millis(config.delay_ms));
        }

        eprintln!("[{}/{}] Fetching: {archetype_name}", i + 1, deck_urls.len());

        match scrape_deck(client, url, archetype_name) {
            Some(deck) => decks.push(deck),
            None => eprintln!("  Failed to parse deck page"),
        }
    }

    decks
}

fn scrape_deck(client: &Client, url: &str, archetype_name: &str) -> Option<FeedDeck> {
    let resp = client.get(url).send().ok()?;
    let body = resp.text().ok()?;
    let document = Html::parse_document(&body);

    let mut main = Vec::new();
    let mut sideboard = Vec::new();
    let mut commander = Vec::new();
    let mut companion: Option<String> = None;

    // Primary: extract deck list from hidden input#deck_input_deck (most reliable)
    let input_sel = Selector::parse("input#deck_input_deck").ok()?;
    if let Some(el) = document.select(&input_sel).next() {
        if let Some(deck_text) = el.value().attr("value") {
            // HTML entities are decoded by the parser, but apostrophes may be &#39;
            let deck_text = deck_text.replace("&#39;", "'");
            parse_text_deck_list(
                &deck_text,
                &mut main,
                &mut sideboard,
                &mut commander,
                &mut companion,
            );
        }
    }

    // Fallback: try the deck-table rows
    if main.is_empty() {
        let row_sel = Selector::parse(".deck-table tr").ok()?;
        let mut in_sideboard = false;
        let mut in_commander = false;
        let mut in_companion = false;

        for row in document.select(&row_sel) {
            let text = row.text().collect::<String>();
            let trimmed = text.trim();

            if trimmed.eq_ignore_ascii_case("sideboard") {
                in_sideboard = true;
                in_commander = false;
                in_companion = false;
                continue;
            }
            if trimmed.eq_ignore_ascii_case("commander") {
                in_commander = true;
                in_sideboard = false;
                in_companion = false;
                continue;
            }
            if trimmed.eq_ignore_ascii_case("companion") {
                in_companion = true;
                in_sideboard = false;
                in_commander = false;
                continue;
            }

            if let Some(entry) = parse_deck_row(trimmed) {
                if in_commander {
                    commander.push(entry.into());
                } else if in_companion {
                    // CR 702.139a: Record companion name only — sideboard section
                    // will include the card separately.
                    companion = Some(entry.name);
                } else if in_sideboard {
                    sideboard.push(entry);
                } else {
                    main.push(entry);
                }
            }
        }
    }

    if main.is_empty() {
        return None;
    }

    let colors = infer_colors(&main);
    let commander_field = if commander.is_empty() {
        None
    } else {
        Some(commander)
    };

    Some(FeedDeck {
        name: archetype_name.to_string(),
        author: "MTGGoldfish".to_string(),
        colors,
        tags: vec![config_format_tag(&document)],
        main,
        sideboard,
        commander: commander_field,
        companion,
    })
}

fn parse_deck_row(text: &str) -> Option<DeckEntry> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    // Pattern: "4 Lightning Bolt" or "4x Lightning Bolt"
    let mut parts = text.splitn(2, |c: char| c.is_whitespace());
    let count_str = parts.next()?.trim_end_matches('x');
    let count: u32 = count_str.parse().ok()?;
    let (name, printing) = parse_printing_tags(parts.next()?.trim());

    if name.is_empty() || count == 0 {
        return None;
    }

    Some(DeckEntry {
        count,
        name: name.to_string(),
        printing,
    })
}

/// Splits MTGGoldfish's printing tags, `Name <variant> [SET] (F)`, off a card
/// name. Only `[SET]` marks a tagged row; the other two tags are optional.
fn parse_printing_tags(text: &str) -> (&str, Printing) {
    let (tagged, finish) = match text.rsplit_once(' ') {
        Some((rest, "(F)")) => (rest, Some(FinishIntent::Foil)),
        Some((rest, "(FE)")) => (rest, Some(FinishIntent::Etched)),
        _ => (text, None),
    };
    let Some((card, set)) = tagged
        .strip_suffix(']')
        .and_then(|rest| rest.rsplit_once(" ["))
    else {
        return (text, Printing::default());
    };
    let (name, variant) = card
        .strip_suffix('>')
        .and_then(|rest| rest.rsplit_once(" <"))
        .unwrap_or((card, ""));
    let printing = Printing {
        source_printing: Some(SourcePrinting {
            set_code: scryfall_set_code(set),
            collector_number: collector_number(variant).map(str::to_string),
        }),
        finish_intent: finish.map(|finish| variant_finish(variant).unwrap_or(finish)),
    };
    (name, printing)
}

/// The special foil a variant tag names. MTGGoldfish marks such a row `(F)`,
/// the same as an ordinary foil.
fn variant_finish(variant: &str) -> Option<FinishIntent> {
    let variant = variant.to_ascii_lowercase();
    if variant.contains("etched") {
        Some(FinishIntent::Etched)
    } else if variant.contains("surge foil") {
        Some(FinishIntent::Surge)
    } else {
        None
    }
}

/// The collector number that leads a variant tag such as `271` or
/// `250 - Full Art`. Other variants (`precon`, a UUID) do not number the
/// printing, and the trailing number in `surge foil - 249` is the ordinary
/// printing's: Scryfall numbers the surge foil `249★`.
fn collector_number(variant: &str) -> Option<&str> {
    let number = variant.split(" - ").next()?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(number)
}

/// Maps MTGGoldfish's set code to Scryfall's. MTGGoldfish uses Magic Online codes
/// for some sets; those renames follow `mtgo_code` in Scryfall's set list.
fn scryfall_set_code(code: &str) -> String {
    let code = code.to_ascii_lowercase();
    match code.as_str() {
        "mi" => "mir",
        "vi" => "vis",
        "wl" => "wth",
        "te" => "tmp",
        "st" => "sth",
        "ex" => "exo",
        "uz" => "usg",
        "ul" => "ulg",
        "ud" => "uds",
        "mm" => "mmq",
        "ne" => "nem",
        "pr" => "pcy",
        "in" => "inv",
        "ps" => "pls",
        "7e" => "7ed",
        "ap" => "apc",
        "od" => "ody",
        "pc1" => "hop",
        "dar" => "dom",
        "ms2" => "mps",
        "ms3" => "mp2",
        "ms4" => "med",
        "plist" => "plst",
        // The original Elves vs. Goblins deck. Scryfall's `evg` is its Anthology
        // reprint, which MTGGoldfish tags `DD3_EVG` like the other three decks.
        "evg" => "dd1",
        other => other.strip_prefix("dd3_").unwrap_or(other),
    }
    .to_string()
}

fn parse_text_deck_list(
    text: &str,
    main: &mut Vec<DeckEntry>,
    sideboard: &mut Vec<DeckEntry>,
    commander: &mut Vec<CommanderEntry>,
    companion: &mut Option<String>,
) {
    let mut section = "main";
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("sideboard") {
            section = "sideboard";
            continue;
        }
        if trimmed.eq_ignore_ascii_case("commander") {
            section = "commander";
            continue;
        }
        if trimmed.eq_ignore_ascii_case("companion") {
            section = "companion";
            continue;
        }
        if let Some(entry) = parse_deck_row(trimmed) {
            match section {
                "commander" => commander.push(entry.into()),
                "sideboard" => sideboard.push(entry),
                // CR 702.139a: Companion lives outside the game (sideboard).
                // Only record the name — the card will appear in the "Sideboard"
                // section naturally on MTGGoldfish. If a source omits it,
                // loadActiveDeck (storage.ts:98) ensures companion is in sideboard.
                "companion" => {
                    *companion = Some(entry.name);
                }
                _ => main.push(entry),
            }
        }
    }
}

fn infer_colors(cards: &[DeckEntry]) -> Vec<String> {
    let mut colors = Vec::new();
    let mut add = |c: &str| {
        let s = c.to_string();
        if !colors.contains(&s) {
            colors.push(s);
        }
    };

    for entry in cards {
        let inferred: &[&str] = match entry.name.as_str() {
            // Basic lands
            "Plains" | "Snow-Covered Plains" => &["W"],
            "Island" | "Snow-Covered Island" => &["U"],
            "Swamp" | "Snow-Covered Swamp" => &["B"],
            "Mountain" | "Snow-Covered Mountain" => &["R"],
            "Forest" | "Snow-Covered Forest" => &["G"],
            // Shock lands
            "Hallowed Fountain" => &["W", "U"],
            "Watery Grave" => &["U", "B"],
            "Blood Crypt" => &["B", "R"],
            "Sacred Foundry" => &["R", "W"],
            "Godless Shrine" => &["W", "B"],
            "Steam Vents" => &["U", "R"],
            "Stomping Ground" => &["R", "G"],
            "Breeding Pool" => &["U", "G"],
            "Temple Garden" => &["W", "G"],
            "Overgrown Tomb" => &["B", "G"],
            _ => &[],
        };
        for color in inferred {
            add(color);
        }
    }
    colors
}

fn config_format_tag(document: &Html) -> String {
    let title_sel = Selector::parse("title").expect("valid CSS selector");
    if let Some(title) = document.select(&title_sel).next() {
        let text = title.text().collect::<String>().to_lowercase();
        for format in [
            "standard",
            "modern",
            "pioneer",
            "commander",
            "legacy",
            "vintage",
            "pauper",
        ] {
            if text.contains(format) {
                return format.to_string();
            }
        }
    }
    "metagame".to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shock_lands_infer_both_of_their_colors() {
        // Each Ravnica shock land is two-colored; inference must yield both.
        // Watery Grave (UB), Blood Crypt (BR), and Sacred Foundry (RW)
        // previously inferred only their primary color.
        let cases: [(&str, [&str; 2]); 10] = [
            ("Hallowed Fountain", ["W", "U"]),
            ("Watery Grave", ["U", "B"]),
            ("Blood Crypt", ["B", "R"]),
            ("Sacred Foundry", ["R", "W"]),
            ("Godless Shrine", ["W", "B"]),
            ("Steam Vents", ["U", "R"]),
            ("Stomping Ground", ["R", "G"]),
            ("Breeding Pool", ["U", "G"]),
            ("Temple Garden", ["W", "G"]),
            ("Overgrown Tomb", ["B", "G"]),
        ];
        for (name, expected) in cases {
            let cards = [DeckEntry {
                count: 4,
                name: name.to_string(),
                printing: Printing::default(),
            }];
            let colors = infer_colors(&cards);
            assert_eq!(
                colors.len(),
                2,
                "{name} should infer two colors, got {colors:?}"
            );
            for color in expected {
                assert!(
                    colors.iter().any(|c| c.as_str() == color),
                    "{name} should infer {color}, got {colors:?}"
                );
            }
        }
    }

    #[test]
    fn color_inference_deduplicates_overlapping_lands() {
        let cards = [
            "Island",
            "Snow-Covered Island",
            "Hallowed Fountain",
            "Plains",
        ]
        .map(|name| DeckEntry {
            count: 4,
            name: name.to_string(),
            printing: Printing::default(),
        });
        let mut colors = infer_colors(&cards);
        colors.sort();

        assert_eq!(colors, ["U", "W"]);
    }

    #[test]
    fn color_inference_without_recognized_lands_is_empty() {
        assert!(infer_colors(&[]).is_empty());

        let cards = ["Wastes", "Unrecognized card"].map(|name| DeckEntry {
            count: 1,
            name: name.to_string(),
            printing: Printing::default(),
        });
        assert!(infer_colors(&cards).is_empty());
    }

    #[test]
    fn printing_tags_become_printing_fields() {
        // Real rows from past MTGGoldfish feeds.
        for (row, expected) in [
            (
                "1 Counterspell [5ED]",
                json!({"count": 1, "name": "Counterspell", "sourcePrinting": {"setCode": "5ed"}}),
            ),
            (
                "1 Y'shtola, Night's Blessed [FIC] (F)",
                json!({"count": 1, "name": "Y'shtola, Night's Blessed", "sourcePrinting": {"setCode": "fic"}, "finishIntent": "foil"}),
            ),
            (
                "30 Mountain <376> [10E]",
                json!({"count": 30, "name": "Mountain", "sourcePrinting": {"setCode": "10e", "collectorNumber": "376"}}),
            ),
            (
                "1 Island <270> [BRO] (F)",
                json!({"count": 1, "name": "Island", "sourcePrinting": {"setCode": "bro", "collectorNumber": "270"}, "finishIntent": "foil"}),
            ),
            (
                "1 Plains <250 - Full Art> [BFZ]",
                json!({"count": 1, "name": "Plains", "sourcePrinting": {"setCode": "bfz", "collectorNumber": "250"}}),
            ),
            (
                "1 Altar of the Brood <Encyclopedia> [SLC]",
                json!({"count": 1, "name": "Altar of the Brood", "sourcePrinting": {"setCode": "slc"}}),
            ),
            (
                "1 Enchanted Evening <Artist Series: Seb McKinnon> [SLD]",
                json!({"count": 1, "name": "Enchanted Evening", "sourcePrinting": {"setCode": "sld"}}),
            ),
            (
                "1 Bolas's Citadel <planeswalker stamp> [WAR] (F)",
                json!({"count": 1, "name": "Bolas's Citadel", "sourcePrinting": {"setCode": "war"}, "finishIntent": "foil"}),
            ),
            (
                "1 Defacing Duskmage <019d4a1a-65e0-7b2c-94bc-84a433c28f12> [SOC]",
                json!({"count": 1, "name": "Defacing Duskmage", "sourcePrinting": {"setCode": "soc"}}),
            ),
            (
                "1 Path to Exile [PRM-FNM] (F)",
                json!({"count": 1, "name": "Path to Exile", "sourcePrinting": {"setCode": "prm-fnm"}, "finishIntent": "foil"}),
            ),
            (
                "1 Swords to Plowshares <japanese> [STA] (FE)",
                json!({"count": 1, "name": "Swords to Plowshares", "sourcePrinting": {"setCode": "sta"}, "finishIntent": "etched"}),
            ),
            (
                "1 Smothering Tithe <foil etched> [CMM] (F)",
                json!({"count": 1, "name": "Smothering Tithe", "sourcePrinting": {"setCode": "cmm"}, "finishIntent": "etched"}),
            ),
            (
                "1 Mithril Coat <extended - Surge Foil> [LTR] (F)",
                json!({"count": 1, "name": "Mithril Coat", "sourcePrinting": {"setCode": "ltr"}, "finishIntent": "surge"}),
            ),
            (
                "1 Sol Ring <surge foil - 249> [40K] (F)",
                json!({"count": 1, "name": "Sol Ring", "sourcePrinting": {"setCode": "40k"}, "finishIntent": "surge"}),
            ),
            (
                "1 Leechridden Swamp [PC1]",
                json!({"count": 1, "name": "Leechridden Swamp", "sourcePrinting": {"setCode": "hop"}}),
            ),
            (
                "1 Lotus Petal [MS2]",
                json!({"count": 1, "name": "Lotus Petal", "sourcePrinting": {"setCode": "mps"}}),
            ),
            (
                "1 Ancient Tomb [PLIST]",
                json!({"count": 1, "name": "Ancient Tomb", "sourcePrinting": {"setCode": "plst"}}),
            ),
            (
                "1 Goblin Ringleader [EVG]",
                json!({"count": 1, "name": "Goblin Ringleader", "sourcePrinting": {"setCode": "dd1"}}),
            ),
            (
                "1 Goblin Warchief [DD3_EVG]",
                json!({"count": 1, "name": "Goblin Warchief", "sourcePrinting": {"setCode": "evg"}}),
            ),
            (
                "1 Energy Field [UZ]",
                json!({"count": 1, "name": "Energy Field", "sourcePrinting": {"setCode": "usg"}}),
            ),
            (
                "1 Propaganda [TE]",
                json!({"count": 1, "name": "Propaganda", "sourcePrinting": {"setCode": "tmp"}}),
            ),
            (
                "1 Mob Justice [ST]",
                json!({"count": 1, "name": "Mob Justice", "sourcePrinting": {"setCode": "sth"}}),
            ),
            (
                "1 Moggcatcher [NE]",
                json!({"count": 1, "name": "Moggcatcher", "sourcePrinting": {"setCode": "nem"}}),
            ),
        ] {
            let entry = parse_deck_row(row).expect("row parses");
            assert_eq!(
                serde_json::to_value(entry).expect("entry serializes"),
                expected,
                "{row}"
            );
        }
    }

    #[test]
    fn untagged_rows_serialize_only_count_and_name() {
        for name in [
            "Nazgul",
            "Sauron, the Dark Lord",
            "Wear // Tear",
            "Arcane Signet (Wakanda)",
        ] {
            let entry = parse_deck_row(&format!("4 {name}")).expect("row parses");
            assert_eq!(
                serde_json::to_value(entry).expect("entry serializes"),
                json!({"count": 4, "name": name})
            );
        }
    }

    #[test]
    fn commander_and_companion_rows_drop_tags_from_the_name() {
        let text = "Commander\n1 Krenko, Mob Boss [DDT]\n1 Sythis, Harvest's Hand\nCompanion\n1 Lurrus of the Dream-Den [IKO] (F)";
        let mut main = Vec::new();
        let mut sideboard = Vec::new();
        let mut commander = Vec::new();
        let mut companion = None;
        parse_text_deck_list(
            text,
            &mut main,
            &mut sideboard,
            &mut commander,
            &mut companion,
        );

        assert_eq!(
            serde_json::to_value(commander).expect("commanders serialize"),
            json!([
                {"name": "Krenko, Mob Boss", "sourcePrinting": {"setCode": "ddt"}},
                "Sythis, Harvest's Hand"
            ])
        );
        assert_eq!(companion.as_deref(), Some("Lurrus of the Dream-Den"));
    }

    #[test]
    fn companion_section_sets_name_and_stays_out_of_main() {
        let text = "4 Lightning Bolt\n20 Mountain\nCompanion\n1 Lurrus of the Dream-Den\nSideboard\n1 Lurrus of the Dream-Den\n2 Wear // Tear";
        let mut main = Vec::new();
        let mut sideboard = Vec::new();
        let mut commander = Vec::new();
        let mut companion = None;
        parse_text_deck_list(
            text,
            &mut main,
            &mut sideboard,
            &mut commander,
            &mut companion,
        );

        assert_eq!(companion, Some("Lurrus of the Dream-Den".to_string()));
        // Lurrus should NOT be in main
        assert!(!main.iter().any(|e| e.name == "Lurrus of the Dream-Den"));
        // Lurrus should be in sideboard exactly once (from the Sideboard section)
        let lurrus_count: u32 = sideboard
            .iter()
            .filter(|e| e.name == "Lurrus of the Dream-Den")
            .map(|e| e.count)
            .sum();
        assert_eq!(lurrus_count, 1);
        // Other sideboard cards parsed normally
        assert!(sideboard.iter().any(|e| e.name == "Wear // Tear"));
        // Main deck parsed normally
        assert_eq!(main.len(), 2);
    }

    #[test]
    fn companion_only_no_sideboard_section() {
        let text = "4 Lightning Bolt\nCompanion\n1 Lurrus of the Dream-Den";
        let mut main = Vec::new();
        let mut sideboard = Vec::new();
        let mut commander = Vec::new();
        let mut companion = None;
        parse_text_deck_list(
            text,
            &mut main,
            &mut sideboard,
            &mut commander,
            &mut companion,
        );

        assert_eq!(companion, Some("Lurrus of the Dream-Den".to_string()));
        // No sideboard section → sideboard is empty (loadActiveDeck safety net handles this)
        assert!(sideboard.is_empty());
        assert!(!main.iter().any(|e| e.name == "Lurrus of the Dream-Den"));
    }

    #[test]
    fn no_companion_section_regression() {
        let text = "4 Lightning Bolt\n20 Mountain\nSideboard\n2 Wear // Tear";
        let mut main = Vec::new();
        let mut sideboard = Vec::new();
        let mut commander = Vec::new();
        let mut companion = None;
        parse_text_deck_list(
            text,
            &mut main,
            &mut sideboard,
            &mut commander,
            &mut companion,
        );

        assert!(companion.is_none());
        assert_eq!(main.len(), 2);
        assert_eq!(sideboard.len(), 1);
    }
}
