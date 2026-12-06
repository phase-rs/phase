use std::collections::BTreeMap;
use std::sync::LazyLock;

use rand::seq::IteratorRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use serde::{Deserialize, Serialize};

use crate::game::deck_loading::{DeckList, PlayerDeckList};
use crate::types::format::FormatConfig;

// Lists: https://magic.wizards.com/en/news/announcements/foundations-jumpstart-booster-themes
// MTGJSON J25 supplies the seventh basic land omitted in Too Many and Beasts (1).
// Theme card images: Scryfall FJ25.
static FOUNDATIONS: LazyLock<Edition> = LazyLock::new(|| Edition {
    info: EditionInfo {
        id: "j25".into(),
        name: "Foundations Jumpstart".into(),
        source:
            "https://magic.wizards.com/en/news/announcements/foundations-jumpstart-booster-themes"
                .into(),
    },
    themes: serde_json::from_str(include_str!("foundations_jumpstart.json"))
        .expect("bundled Foundations Jumpstart catalog"),
});

// Fixed lists and rare sheets cross-checked against MTGJSON. Historic Horizons
// uses the published per-slot odds and a mana base allocated per packet here.
static OTHER_EDITIONS: LazyLock<Vec<Edition>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("jumpstart_editions.json"))
        .expect("bundled Jumpstart editions")
});

#[derive(Deserialize, Serialize)]
pub struct EditionInfo {
    id: String,
    name: String,
    source: String,
}

#[derive(Deserialize)]
struct Edition {
    #[serde(flatten)]
    info: EditionInfo,
    themes: Vec<Theme>,
}

fn catalog() -> impl Iterator<Item = &'static Edition> {
    std::iter::once(&*FOUNDATIONS).chain(OTHER_EDITIONS.iter())
}

pub fn editions() -> Vec<&'static EditionInfo> {
    catalog().map(|edition| &edition.info).collect()
}

#[derive(Clone, Copy)]
enum EditionChoice {
    Fixed(&'static Edition),
    Free,
}

impl EditionChoice {
    fn from_id(id: Option<&str>) -> Result<Self, &'static str> {
        match id {
            // Older saved selections were made before editions were selectable.
            None | Some("j25") => Ok(Self::Fixed(&FOUNDATIONS)),
            Some("free") => Ok(Self::Free),
            Some(id) => catalog()
                .find(|edition| edition.info.id == id)
                .map(Self::Fixed)
                .ok_or("Unknown Jumpstart edition"),
        }
    }

    fn for_seat(self, rng: &mut impl Rng) -> &'static Edition {
        match self {
            Self::Fixed(edition) => edition,
            Self::Free => catalog()
                .choose(rng)
                .expect("Jumpstart catalog is populated"),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
enum PackColor {
    White,
    Blue,
    Black,
    Red,
    Green,
    Colorless,
    Multicolor,
    Azorius,
    Dimir,
    Rakdos,
    Gruul,
    Selesnya,
    Orzhov,
    Izzet,
    Golgari,
    Boros,
    Simic,
}

#[derive(Deserialize, Serialize)]
pub struct ThemeCard {
    name: String,
    color: PackColor,
    image: Option<String>,
}

type CardCounts = BTreeMap<String, usize>;

#[derive(Deserialize)]
struct Theme {
    #[serde(flatten)]
    card: ThemeCard,
    variants: Vec<CardCounts>,
    /// Independent slots whose numbers are draw weights, not deck counts.
    #[serde(default)]
    slots: Vec<CardCounts>,
}

struct Booster<'a> {
    theme: &'a ThemeCard,
    cards: &'a CardCounts,
    slot_cards: Vec<&'a str>,
}

#[derive(Serialize)]
pub struct SeatThemes {
    pub edition: &'static EditionInfo,
    pub themes: [&'static ThemeCard; 2],
}

#[derive(Serialize)]
pub struct JumpstartOffer {
    pub edition: &'static EditionInfo,
    pub themes: [&'static ThemeCard; 3],
    pub player_count: u8,
    pub opponents: Vec<SeatThemes>,
}

fn player_count(bots: u8) -> Result<u8, &'static str> {
    let format = FormatConfig::limited();
    bots.checked_add(1)
        .filter(|count| (format.min_players..=format.max_players).contains(count))
        .ok_or("Invalid number of Jumpstart bots")
}

fn deal(edition: &'static Edition, rng: &mut impl Rng) -> [Booster<'static>; 3] {
    let mut colors = Vec::new();
    std::array::from_fn(|_| {
        let (theme, cards) = edition
            .themes
            .iter()
            .filter(|theme| !colors.contains(&theme.card.color))
            .flat_map(|theme| theme.variants.iter().map(move |cards| (theme, cards)))
            .choose(rng)
            .expect("Jumpstart catalog has at least three colors");
        colors.push(theme.card.color);
        Booster {
            theme: &theme.card,
            cards,
            slot_cards: theme
                .slots
                .iter()
                .map(|slot| draw_slot(slot, rng))
                .collect(),
        }
    })
}

pub fn offer(
    seed: u32,
    bots: u8,
    edition_id: Option<&str>,
) -> Result<JumpstartOffer, &'static str> {
    let player_count = player_count(bots)?;
    let choice = EditionChoice::from_id(edition_id)?;
    let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
    let edition = choice.for_seat(&mut rng);
    let themes = deal(edition, &mut rng).map(|booster| booster.theme);
    let opponents = (0..bots)
        .map(|_| {
            let (edition, boosters) = deal_opponent(choice, &mut rng);
            SeatThemes {
                edition: &edition.info,
                themes: boosters.map(|booster| booster.theme),
            }
        })
        .collect();
    Ok(JumpstartOffer {
        edition: &edition.info,
        themes,
        player_count,
        opponents,
    })
}

fn deal_opponent(
    choice: EditionChoice,
    rng: &mut impl Rng,
) -> (&'static Edition, [Booster<'static>; 2]) {
    let edition = choice.for_seat(rng);
    let mut offered = deal(edition, rng);
    let unpicked = rng.random_range(0..3);
    offered.rotate_left((unpicked + 1) % 3);
    let [first, second, _] = offered;
    (edition, [first, second])
}

fn draw_slot<'a>(slot: &'a CardCounts, rng: &mut impl Rng) -> &'a str {
    let mut draw = rng.random_range(0..slot.values().sum::<usize>());
    for (name, &weight) in slot {
        if draw < weight {
            return name;
        }
        draw -= weight;
    }
    unreachable!("the draw is inside the sum of the slot's weights")
}

// CR 100.2b: Limited allows the copies provided by the product and requires at
// least 40 cards. Jumpstart uses the complete contents of the two selected packs.
fn deck(first: &Booster<'_>, second: &Booster<'_>) -> PlayerDeckList {
    let mut main_deck = Vec::with_capacity(40);
    for booster in [first, second] {
        for (name, &count) in booster.cards {
            main_deck.extend(std::iter::repeat_n(name.clone(), count));
        }
        main_deck.extend(booster.slot_cards.iter().map(|&name| name.to_owned()));
    }
    PlayerDeckList {
        main_deck,
        ..Default::default()
    }
}

pub fn decks(
    seed: u32,
    bots: u8,
    first: u8,
    second: u8,
    edition_id: Option<&str>,
) -> Result<DeckList, &'static str> {
    player_count(bots)?;
    if first == second || first >= 3 || second >= 3 {
        return Err("Choose two different Jumpstart boosters");
    }
    let choice = EditionChoice::from_id(edition_id)?;
    let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
    let offered = deal(choice.for_seat(&mut rng), &mut rng);
    let player = deck(&offered[usize::from(first)], &offered[usize::from(second)]);
    let mut opponents = (0..bots).map(|_| {
        let (_, [first, second]) = deal_opponent(choice, &mut rng);
        deck(&first, &second)
    });
    Ok(DeckList {
        player,
        opponent: opponents.next().expect("validated bot count"),
        ai_decks: opponents.collect(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn published_products_have_valid_twenty_card_packs() {
        let expected = [
            ("j25", 46, 121),
            ("jmp", 46, 121),
            ("jmp-arena", 46, 121),
            ("j21", 46, 46),
            ("dmu", 10, 10),
            ("bro", 5, 10),
            ("j22", 46, 121),
            ("one", 5, 10),
            ("mom", 5, 10),
            ("ltr", 5, 10),
            ("ltr-v2", 5, 10),
            ("clu", 10, 20),
            ("j25-arena", 45, 45),
            ("fdn-beginner", 10, 10),
            ("tle", 46, 66),
            ("tla-beginner", 10, 10),
            ("msh", 51, 51),
            ("msh-beginner", 10, 10),
        ];
        let actual = catalog()
            .map(|edition| {
                assert!(
                    edition
                        .themes
                        .iter()
                        .map(|t| t.card.color)
                        .collect::<HashSet<_>>()
                        .len()
                        >= 3
                );
                for theme in &edition.themes {
                    assert!(theme
                        .slots
                        .iter()
                        .all(|slot| !slot.is_empty() && slot.values().all(|&w| w > 0)));
                    for cards in &theme.variants {
                        assert_eq!(cards.values().sum::<usize>() + theme.slots.len(), 20);
                    }
                }
                (
                    edition.info.id.as_str(),
                    edition.themes.len(),
                    edition
                        .themes
                        .iter()
                        .map(|theme| theme.variants.len())
                        .sum(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn edition_settings_apply_to_the_player_and_bots() {
        let mut random_editions = HashSet::new();
        for setting in editions()
            .into_iter()
            .map(|edition| edition.id.as_str())
            .chain(["free"])
        {
            for seed in 0..32 {
                let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
                let choice = EditionChoice::from_id(Some(setting)).unwrap();
                let result = decks(seed, 3, 0, 2, Some(setting)).unwrap();
                let alternate = decks(seed, 3, 0, 1, Some(setting)).unwrap();
                assert_eq!(result.opponent.main_deck, alternate.opponent.main_deck);
                for (bot, alternate_bot) in result.ai_decks.iter().zip(&alternate.ai_decks) {
                    assert_eq!(bot.main_deck, alternate_bot.main_deck);
                }
                let view = offer(seed, 3, Some(setting)).unwrap();
                assert_eq!(view.player_count, 4);
                assert_eq!(view.opponents.len(), 3);
                let seats = std::iter::once(&result.player)
                    .chain(std::iter::once(&result.opponent))
                    .chain(&result.ai_decks);
                for (index, seat) in seats.enumerate() {
                    let edition = choice.for_seat(&mut rng);
                    if setting == "free" {
                        random_editions.insert(&edition.info.id);
                    } else {
                        assert_eq!(edition.info.id, setting);
                    }
                    let offered = deal(edition, &mut rng);
                    assert_eq!(
                        offered
                            .iter()
                            .map(|pack| pack.theme.color)
                            .collect::<HashSet<_>>()
                            .len(),
                        3
                    );
                    let expected = if index == 0 {
                        assert_eq!(view.edition.id, edition.info.id);
                        assert_eq!(
                            view.themes.map(|theme| &theme.name),
                            offered.each_ref().map(|pack| &pack.theme.name)
                        );
                        deck(&offered[0], &offered[2])
                    } else {
                        let unpicked = rng.random_range(0..3);
                        let first = &offered[(unpicked + 1) % 3];
                        let second = &offered[(unpicked + 2) % 3];
                        let opponent = &view.opponents[index - 1];
                        assert_eq!(opponent.edition.id, edition.info.id);
                        assert_eq!(
                            opponent.themes.map(|theme| &theme.name),
                            [&first.theme.name, &second.theme.name]
                        );
                        deck(first, second)
                    };
                    assert_eq!(seat.main_deck, expected.main_deck);
                    assert_eq!(seat.main_deck.len(), 40);
                }
            }
        }
        assert!(random_editions.len() > 1);
    }

    #[test]
    fn original_saved_selections_keep_foundations_and_the_same_deck() {
        let legacy = decks(13, 1, 0, 1, None).unwrap();
        let explicit = decks(13, 1, 0, 1, Some("j25")).unwrap();
        assert_eq!(legacy.player.main_deck, explicit.player.main_deck);
        assert_eq!(legacy.opponent.main_deck, explicit.opponent.main_deck);
        assert!(decks(1, 1, 0, 0, None).is_err());
        assert!(decks(1, 1, 0, 3, None).is_err());
        assert!(offer(1, 0, None).is_err());
        assert!(offer(1, u8::MAX, None).is_err());
        assert!(offer(1, 1, Some("unknown")).is_err());
    }
}
