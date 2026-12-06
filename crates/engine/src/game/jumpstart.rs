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
static FOUNDATIONS: LazyLock<Vec<Theme>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("foundations_jumpstart.json"))
        .expect("bundled Foundations Jumpstart catalog")
});

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
enum PackColor {
    White,
    Blue,
    Black,
    Red,
    Green,
    Multicolor,
}

#[derive(Deserialize, Serialize)]
pub struct ThemeCard {
    name: String,
    color: PackColor,
    image: String,
}

type CardCounts = BTreeMap<String, usize>;

#[derive(Deserialize)]
struct Theme {
    #[serde(flatten)]
    card: ThemeCard,
    variants: Vec<CardCounts>,
}

struct Booster<'a> {
    theme: &'a ThemeCard,
    cards: &'a CardCounts,
}

#[derive(Serialize)]
pub struct JumpstartOffer {
    pub themes: [&'static ThemeCard; 3],
    pub player_count: u8,
}

fn player_count(bots: u8) -> Result<u8, &'static str> {
    let format = FormatConfig::limited();
    bots.checked_add(1)
        .filter(|count| (format.min_players..=format.max_players).contains(count))
        .ok_or("Invalid number of Jumpstart bots")
}

fn deal(rng: &mut impl Rng) -> [Booster<'static>; 3] {
    let mut colors = Vec::new();
    std::array::from_fn(|_| {
        let booster = FOUNDATIONS
            .iter()
            .filter(|theme| !colors.contains(&theme.card.color))
            .flat_map(|theme| {
                theme.variants.iter().map(|cards| Booster {
                    theme: &theme.card,
                    cards,
                })
            })
            .choose(rng)
            .expect("Jumpstart catalog has at least three colors");
        colors.push(booster.theme.color);
        booster
    })
}

pub fn offer(seed: u32, bots: u8) -> Result<JumpstartOffer, &'static str> {
    let player_count = player_count(bots)?;
    let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
    Ok(JumpstartOffer {
        themes: deal(&mut rng).map(|booster| booster.theme),
        player_count,
    })
}

// CR 100.2b: Limited allows the copies provided by the product and requires at
// least 40 cards. Jumpstart uses the complete contents of the two selected packs.
fn deck(first: &Booster<'_>, second: &Booster<'_>) -> PlayerDeckList {
    let main_deck = [first, second]
        .into_iter()
        .flat_map(|booster| booster.cards.iter())
        .flat_map(|(name, &count)| std::iter::repeat_n(name.clone(), count))
        .collect();
    PlayerDeckList {
        main_deck,
        ..Default::default()
    }
}

pub fn decks(seed: u32, bots: u8, first: u8, second: u8) -> Result<DeckList, &'static str> {
    player_count(bots)?;
    if first == second || first >= 3 || second >= 3 {
        return Err("Choose two different Jumpstart boosters");
    }

    let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
    let offered = deal(&mut rng);
    let player = deck(&offered[usize::from(first)], &offered[usize::from(second)]);
    let mut opponents = (0..bots).map(|_| {
        let offered = deal(&mut rng);
        let unpicked = rng.random_range(0..3);
        deck(&offered[(unpicked + 1) % 3], &offered[(unpicked + 2) % 3])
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
    fn foundations_has_all_variants_with_twenty_playable_cards() {
        assert_eq!(FOUNDATIONS.len(), 46);
        assert_eq!(
            FOUNDATIONS
                .iter()
                .map(|theme| theme.variants.len())
                .sum::<usize>(),
            121
        );
        assert!(FOUNDATIONS
            .iter()
            .flat_map(|theme| &theme.variants)
            .all(|cards| {
                cards.values().sum::<usize>() == 20 && cards.values().all(|&count| count > 0)
            }));
    }

    #[test]
    fn every_seat_gets_two_of_three_differently_colored_packs() {
        for bots in 1..FormatConfig::limited().max_players {
            for seed in 0..32 {
                let mut rng = ChaCha20Rng::seed_from_u64(u64::from(seed));
                let offered = deal(&mut rng);
                assert_eq!(
                    offered
                        .iter()
                        .map(|pack| pack.theme.color)
                        .collect::<HashSet<_>>()
                        .len(),
                    3
                );
                let view = offer(seed, bots).unwrap();
                assert_eq!(view.player_count, bots + 1);
                assert_eq!(
                    view.themes.map(|theme| &theme.name),
                    offered.each_ref().map(|pack| &pack.theme.name)
                );

                let result = decks(seed, bots, 0, 2).unwrap();
                assert_eq!(
                    result.player.main_deck,
                    deck(&offered[0], &offered[2]).main_deck
                );
                assert_eq!(result.ai_decks.len(), usize::from(bots - 1));
                let seats = std::iter::once(&result.opponent).chain(&result.ai_decks);
                for seat in seats {
                    let offered = deal(&mut rng);
                    assert_eq!(
                        offered
                            .iter()
                            .map(|pack| pack.theme.color)
                            .collect::<HashSet<_>>()
                            .len(),
                        3
                    );
                    let unpicked = rng.random_range(0..3);
                    assert_eq!(
                        seat.main_deck,
                        deck(&offered[(unpicked + 1) % 3], &offered[(unpicked + 2) % 3]).main_deck
                    );
                    assert_eq!(seat.main_deck.len(), 40);
                }
            }
        }
        assert!(decks(1, 1, 0, 0).is_err());
        assert!(decks(1, 1, 0, 3).is_err());
        assert!(offer(1, 0).is_err());
        assert!(offer(1, u8::MAX).is_err());
    }
}
