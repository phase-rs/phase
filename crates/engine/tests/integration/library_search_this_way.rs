//! CR 701.23a + CR 701.24a + CR 608.2c: "If you search your library this way, shuffle."
//!
//! The 37 cards of the class search a zone set that includes the library ("your library and/or
//! graveyard", "your graveyard, hand, and/or library", ...) and then shuffle only if the library
//! was searched. Two cards outside that class (Chandra's Firemaw and Elspeth's Devotee) share the
//! identical chain and keep their shuffle when the library is searched. A `CantSearchLibrary`
//! effect (printed Mindlock Orb) leaves a graveyard find without a library search, so no shuffle.
//! Every ability-bearing card is built from its verbatim MTGJSON Oracle text and driven through the
//! production cast / activate / trigger path; the found card is a real printed card loaded from the
//! card database by name, a textless filler, the printed Rune of Sustenance where the found card's
//! own text matters, or the synthetic `FICTIONAL_CHOICE_AURA` where no printed card's text parses.
//! An "and/or" search asks which of its zones to search (CR 608.2d). The per-card tables answer
//! with every listed zone; the tests at the end of the file choose fewer.
//!
//! Arachnus Spinner is not claimed here: its parse still carries an extra battlefield move
//! (`confirmed-misparses.toml`: `extra_effect`). `reported_card_regressions.rs` covers its search.
//!
//! Gideon's Resolve, Liberating Combustion and Chandra's Outburst are not claimed either: their
//! printed found planeswalkers (Gideon, Martial Paragon; Chandra, Pyrogenius; Chandra, Bold
//! Pyromancer) carry `Unimplemented` effects in the production card data, so their rows are omitted
//! rather than written against parser-gap cards.

use engine::game::effects::search_library::is_zone_choice;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::authorized_submitter_for_player;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

#[derive(Clone, Copy)]
enum Kind {
    Creature(i32, i32),
    Artifact,
    Enchantment,
    Sorcery,
    Instant,
    Planeswalker(u32),
}

#[derive(Clone, Copy)]
enum Flow {
    Cast,
    PW1,
    Targets1,
    Targets2,
    TargetsFury,
    TargetsPlayer,
    TargetsTapped,
    Gate,
    Sanctum,
    LastLight,
}

#[derive(Clone, Copy)]
enum Found {
    /// A printed card loaded from the card database with its own text, types and cost.
    Named(&'static str),
    Filler {
        name: &'static str,
        artifact: bool,
        enchantment: bool,
        subtypes: &'static [&'static str],
        mv: u32,
    },
    /// The printed Rune of Sustenance, built from its own Oracle text. It is the
    /// only printed find: an Aura that can attach to the searching permanent.
    Printed,
    /// A card built from the given inline text: a printed card loaded by its own Oracle text, or a
    /// synthetic card where no printed card's text parses (`FICTIONAL_CHOICE_AURA`).
    Oracle {
        name: &'static str,
        oracle: &'static str,
        printed: PrintedFind,
        generic: u32,
        shards: &'static [ManaCostShard],
        subtypes: &'static [&'static str],
    },
}

/// The printed card type of a `Found::Oracle` find.
#[derive(Clone, Copy)]
enum PrintedFind {
    Creature(i32, i32),
    ArtifactCreature(i32, i32),
    Aura,
}

fn printed_cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

#[derive(Clone, Copy)]
struct Spec {
    name: &'static str,
    oracle: &'static str,
    kind: Kind,
    subtypes: &'static [&'static str],
    legendary: bool,
    generic: u32,
    shards: &'static [ManaCostShard],
    flow: Flow,
    found: Found,
    variants: &'static [&'static str],
}

static SPECS: &[Spec] = &[
    Spec {
        name: "Ashiok's Forerunner",
        oracle: r####"Flash
When this creature enters, you may search your library and/or graveyard for a card named Ashiok, Sculptor of Fears, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 3),
        subtypes: &["Human", "Wizard"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Black],
        flow: Flow::Cast,
        found: Found::Named("Ashiok, Sculptor of Fears"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Niambi, Faithful Healer",
        oracle: r####"When Niambi enters, you may search your library and/or graveyard for a card named Teferi, Timebender, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(2, 2),
        subtypes: &["Human", "Cleric"],
        legendary: true,
        generic: 1,
        shards: &[ManaCostShard::White, ManaCostShard::Blue],
        flow: Flow::Cast,
        found: Found::Named("Teferi, Timebender"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Runed Crown",
        oracle: r####"When this Equipment enters, you may search your library, hand, and/or graveyard for a Rune card and put it onto the battlefield attached to this Equipment. If you search your library this way, shuffle.
Equipped creature gets +1/+1.
Equip {2}"####,
        kind: Kind::Artifact,
        subtypes: &["Equipment"],
        legendary: false,
        generic: 3,
        shards: &[],
        flow: Flow::Cast,
        found: Found::Printed,
        variants: &["G", "H", "L", "GM"],
    },
    Spec {
        name: "Sun-Blessed Mount",
        oracle: r####"When this creature enters, you may search your library and/or graveyard for a card named Huatli, Dinosaur Knight, reveal it, then put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(4, 4),
        subtypes: &["Dinosaur"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Red, ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Named("Huatli, Dinosaur Knight"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Vraska's Stoneglare",
        oracle: r####"Destroy target creature. You gain life equal to its toughness. You may search your library and/or graveyard for a card named Vraska, Regal Gorgon, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 4,
        shards: &[ManaCostShard::Black, ManaCostShard::Green],
        flow: Flow::Targets1,
        found: Found::Named("Vraska, Regal Gorgon"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Fang-Druid Summoner",
        oracle: r####"Reach
When this creature enters, you may search your library and/or graveyard for a creature card with no abilities, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(2, 4),
        subtypes: &["Ape", "Druid"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Green],
        flow: Flow::Cast,
        found: Found::Filler {
            name: "Vanilla Bear",
            artifact: false,
            enchantment: false,
            subtypes: &[],
            mv: 0,
        },
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Grand Master of Flowers",
        oracle: r####"As long as Grand Master of Flowers has seven or more loyalty counters on him, he's a 7/7 Dragon God creature with flying and indestructible.
[+1]: Target creature without first strike, double strike, or vigilance can't attack or block until your next turn.
[+1]: Search your library and/or graveyard for a card named Monk of the Open Hand, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Planeswalker(3),
        subtypes: &["Bahamut"],
        legendary: true,
        generic: 2,
        shards: &[ManaCostShard::White, ManaCostShard::White],
        flow: Flow::PW1,
        found: Found::Named("Monk of the Open Hand"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Visage of Bolas",
        oracle: r####"When this artifact enters, you may search your library and/or graveyard for a card named Nicol Bolas, the Deceiver, reveal it, and put it into your hand. If you search your library this way, shuffle.
{T}: Add {U}, {B}, or {R}."####,
        kind: Kind::Artifact,
        subtypes: &[],
        legendary: false,
        generic: 4,
        shards: &[],
        flow: Flow::Cast,
        found: Found::Named("Nicol Bolas, the Deceiver"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Liliana's Scorn",
        oracle: r####"Destroy target creature. You may search your library and/or graveyard for a card named Liliana, Death Mage, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Black, ManaCostShard::Black],
        flow: Flow::Targets1,
        found: Found::Named("Liliana, Death Mage"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Runeforge Champion",
        oracle: r####"When this creature enters, you may search your library and/or graveyard for a Rune card, reveal it, and put it into your hand. If you search your library this way, shuffle.
You may pay {1} rather than pay the mana cost for Rune spells you cast."####,
        kind: Kind::Creature(2, 3),
        subtypes: &["Dwarf", "Warrior"],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Printed,
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Oko's Hospitality",
        oracle: r####"Creatures you control have base power and toughness 3/3 until end of turn. You may search your library and/or graveyard for a card named Oko, the Trickster, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Instant,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Green, ManaCostShard::Blue],
        flow: Flow::Cast,
        found: Found::Named("Oko, the Trickster"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Sorin's Guide",
        oracle: r####"When this creature enters, you may search your library and/or graveyard for a card named Sorin, Vampire Lord, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(4, 2),
        subtypes: &["Vampire"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Black, ManaCostShard::Black],
        flow: Flow::Cast,
        found: Found::Named("Sorin, Vampire Lord"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Goldmane Griffin",
        oracle: r####"Flying, vigilance
When this creature enters, you may search your library and/or graveyard for a card named Ajani, Inspiring Leader, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 2),
        subtypes: &["Griffin"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::White, ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Named("Ajani, Inspiring Leader"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Domri's Nodorog",
        oracle: r####"Trample
When this creature enters, you may search your library and/or graveyard for a card named Domri, City Smasher, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(5, 2),
        subtypes: &["Beast"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Red, ManaCostShard::Green],
        flow: Flow::Cast,
        found: Found::Named("Domri, City Smasher"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Last Light of Durin's Day",
        oracle: r####"Whenever a Mountain you control enters, put a quest counter on this enchantment. If it has six or more quest counters on it, sacrifice it. If you do, search your hand and/or library for a Dragon card and put it onto the battlefield. If you search your library this way, shuffle.
Mountaincycling {2} ({2}, Discard this card: Search your library for a Mountain card, reveal it, put it into your hand, then shuffle.)"####,
        kind: Kind::Enchantment,
        subtypes: &[],
        legendary: false,
        generic: 1,
        shards: &[ManaCostShard::Red],
        flow: Flow::LastLight,
        found: Found::Filler {
            name: "Dragon Filler",
            artifact: false,
            enchantment: false,
            subtypes: &["Dragon"],
            mv: 0,
        },
        variants: &["H", "L", "HM"],
    },
    Spec {
        name: "Gate to the Afterlife",
        oracle: r####"Whenever a nontoken creature you control dies, you gain 1 life. Then you may draw a card. If you do, discard a card.
{2}, {T}, Sacrifice this artifact: Search your graveyard, hand, and/or library for a card named God-Pharaoh's Gift and put it onto the battlefield. If you search your library this way, shuffle. Activate only if there are six or more creature cards in your graveyard."####,
        kind: Kind::Artifact,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[],
        flow: Flow::Gate,
        found: Found::Named("God-Pharaoh's Gift"),
        variants: &["G", "H", "L", "GM"],
    },
    Spec {
        name: "Delivery Moogle",
        oracle: r####"Flying
When this creature enters, search your library and/or graveyard for an artifact card with mana value 2 or less, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 2),
        subtypes: &["Moogle"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Filler {
            name: "Cheap Artifact",
            artifact: true,
            enchantment: false,
            subtypes: &[],
            mv: 2,
        },
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Angrath's Fury",
        oracle: r####"Destroy target creature. Angrath's Fury deals 3 damage to target player or planeswalker. You may search your library and/or graveyard for a card named Angrath, Minotaur Pirate, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Black, ManaCostShard::Red],
        flow: Flow::TargetsFury,
        found: Found::Named("Angrath, Minotaur Pirate"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Sanctum of All",
        oracle: r####"At the beginning of your upkeep, you may search your library and/or graveyard for a Shrine card and put it onto the battlefield. If you search your library this way, shuffle.
If a triggered ability of another Shrine you control triggers while you control six or more Shrines, that ability triggers an additional time."####,
        kind: Kind::Enchantment,
        subtypes: &["Shrine"],
        legendary: true,
        generic: 0,
        shards: &[
            ManaCostShard::White,
            ManaCostShard::Blue,
            ManaCostShard::Black,
            ManaCostShard::Red,
            ManaCostShard::Green,
        ],
        flow: Flow::Sanctum,
        found: Found::Filler {
            name: "Shrine Filler",
            artifact: false,
            enchantment: true,
            subtypes: &["Shrine"],
            mv: 0,
        },
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Dovin's Dismissal",
        oracle: r####"Put up to one target tapped creature on top of its owner's library. You may search your library and/or graveyard for a card named Dovin, Architect of Law, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Instant,
        subtypes: &[],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White, ManaCostShard::Blue],
        flow: Flow::TargetsTapped,
        found: Found::Named("Dovin, Architect of Law"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Gideon's Battle Cry",
        oracle: r####"Put a +1/+1 counter on each creature you control. You may search your library and/or graveyard for a card named Gideon, the Oathsworn, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White, ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Named("Gideon, the Oathsworn"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Boonweaver Giant",
        oracle: r####"When this creature enters, you may search your graveyard, hand, and/or library for an Aura card and put it onto the battlefield attached to this creature. If you search your library this way, shuffle."####,
        kind: Kind::Creature(4, 4),
        subtypes: &["Giant", "Monk"],
        legendary: false,
        generic: 6,
        shards: &[ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Printed,
        variants: &["G", "H", "L", "GM"],
    },
    Spec {
        name: "Ethereal Elk",
        oracle: r####"Trample
When this creature enters, you may search your library and/or graveyard for a card named Vivien, Nature's Avenger, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 3),
        subtypes: &["Elk", "Spirit"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Green, ManaCostShard::Green],
        flow: Flow::Cast,
        found: Found::Named("Vivien, Nature's Avenger"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Rowan's Stalwarts",
        oracle: r####"When this creature enters, you may search your library and/or graveyard for a card named Rowan, Fearless Sparkmage, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(5, 2),
        subtypes: &["Human", "Knight"],
        legendary: false,
        generic: 4,
        shards: &[ManaCostShard::Red],
        flow: Flow::Cast,
        found: Found::Named("Rowan, Fearless Sparkmage"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Basri's Aegis",
        oracle: r####"Put a +1/+1 counter on each of up to two target creatures. You may search your library and/or graveyard for a card named Basri, Devoted Paladin, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White, ManaCostShard::White],
        flow: Flow::Targets2,
        found: Found::Named("Basri, Devoted Paladin"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Grasping Current",
        oracle: r####"Return up to two target creatures to their owner's hand.
Search your library and/or graveyard for a card named Jace, Ingenious Mind-Mage, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 4,
        shards: &[ManaCostShard::Blue],
        flow: Flow::Targets2,
        found: Found::Named("Jace, Ingenious Mind-Mage"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Ral's Dispersal",
        oracle: r####"Return target creature to its owner's hand. You may search your library and/or graveyard for a card named Ral, Caller of Storms, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Instant,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        flow: Flow::Targets1,
        found: Found::Named("Ral, Caller of Storms"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Vraska's Scorn",
        oracle: r####"Target opponent loses 4 life. You may search your library and/or graveyard for a card named Vraska, Scheming Gorgon, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::Black, ManaCostShard::Black],
        flow: Flow::TargetsPlayer,
        found: Found::Named("Vraska, Scheming Gorgon"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Tale of Momo",
        oracle: r####"This spell costs {2} less to cast if a creature left the battlefield under your control this turn.
Search your library and/or graveyard for an Ally creature card, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Filler {
            name: "Ally Filler",
            artifact: false,
            enchantment: false,
            subtypes: &["Ally"],
            mv: 0,
        },
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Garruk's Warsteed",
        oracle: r####"Vigilance
When this creature enters, you may search your library and/or graveyard for a card named Garruk, Savage Herald, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 5),
        subtypes: &["Rhino"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Green, ManaCostShard::Green],
        flow: Flow::Cast,
        found: Found::Named("Garruk, Savage Herald"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Tower Winder",
        oracle: r####"Reach, deathtouch
When this creature enters, search your library and/or graveyard for a card named Command Tower, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(1, 1),
        subtypes: &["Snake"],
        legendary: false,
        generic: 1,
        shards: &[ManaCostShard::Green],
        flow: Flow::Cast,
        found: Found::Named("Command Tower"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Jace's Ruse",
        oracle: r####"Return up to two target creatures to their owner's hand. You may search your library and/or graveyard for a card named Jace, Arcane Strategist, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        flow: Flow::Targets2,
        found: Found::Named("Jace, Arcane Strategist"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Raven Clan War-Axe",
        oracle: r####"When this Equipment enters, you may search your library and/or graveyard for a card named Eivor, Battle-Ready, reveal it, and put it into your hand. If you search your library this way, shuffle.
Equipped creature gets +2/+0 and has trample.
Equip {2}"####,
        kind: Kind::Artifact,
        subtypes: &["Equipment"],
        legendary: false,
        generic: 1,
        shards: &[ManaCostShard::Red, ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Named("Eivor, Battle-Ready"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Rhythmic Water Vortex",
        oracle: r####"Return up to two target creatures to their owner's hand.
Search your library and/or graveyard for a card named Mu Yanling, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        flow: Flow::Targets2,
        found: Found::Named("Mu Yanling"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Teferi's Wavecaster",
        oracle: r####"Flash
When this creature enters, you may search your library and/or graveyard for a card named Teferi, Timeless Voyager, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 3),
        subtypes: &["Merfolk", "Wizard"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        flow: Flow::Cast,
        found: Found::Named("Teferi, Timeless Voyager"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Tezzeret's Betrayal",
        oracle: r####"Destroy target creature. You may search your library and/or graveyard for a card named Tezzeret, Master of Metal, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Sorcery,
        subtypes: &[],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Black],
        flow: Flow::Targets1,
        found: Found::Named("Tezzeret, Master of Metal"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Yanling's Harbinger",
        oracle: r####"Flying
When this creature enters, you may search your library and/or graveyard for a card named Mu Yanling, Celestial Wind, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(2, 4),
        subtypes: &["Bird"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        flow: Flow::Cast,
        found: Found::Named("Mu Yanling, Celestial Wind"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Chandra's Firemaw",
        oracle: r####"Haste
When this creature enters, you may search your library and/or graveyard for a card named Chandra, Flame's Catalyst, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(4, 2),
        subtypes: &["Hellion"],
        legendary: false,
        generic: 3,
        shards: &[ManaCostShard::Red, ManaCostShard::Red],
        flow: Flow::Cast,
        found: Found::Named("Chandra, Flame's Catalyst"),
        variants: &["G", "L", "GM"],
    },
    Spec {
        name: "Elspeth's Devotee",
        oracle: r####"When this creature enters, you may search your library and/or graveyard for a card named Elspeth, Undaunted Hero, reveal it, and put it into your hand. If you search your library this way, shuffle."####,
        kind: Kind::Creature(3, 3),
        subtypes: &["Human", "Soldier"],
        legendary: false,
        generic: 2,
        shards: &[ManaCostShard::White, ManaCostShard::White],
        flow: Flow::Cast,
        found: Found::Named("Elspeth, Undaunted Hero"),
        variants: &["G", "L", "GM"],
    },
];

const MINDLOCK: &str = r####"Players can't search libraries."####;
const RUNE: (&str, &str) = (
    "Rune of Sustenance",
    r####"Enchant permanent
When this Aura enters, draw a card.
As long as enchanted permanent is a creature, it has lifelink.
As long as enchanted permanent is an Equipment, it has "Equipped creature has lifelink.""####,
);
const GDK: &str = r####"Flying
As Glorious Dragon-Kin enters the battlefield, choose a color.
Artifact creatures and Dragons you control have protection from the chosen color."####;
const FROSTKITE: &str = r####"Flying
You may have this creature enter as a copy of a creature you control with power 4 or greater, except it's a Dragon in addition to its other types and it has flying."####;
/// SYNTHETIC: a fictional Aura; no printed card has this name. The printed Chromatic Armor this
/// witness replaces has unparsed clauses (its prevention effect and re-choice are `Unimplemented`
/// in the production card data), so only the parsed as-enters choice is kept here.
const FICTIONAL_CHOICE_AURA: (&str, &str) = (
    "Fictional Choice Aura",
    r####"Enchant creature
As this Aura enters, choose a color."####,
);

fn pool() -> Vec<ManaUnit> {
    let mut v = Vec::new();
    for t in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        for _ in 0..4 {
            v.push(ManaUnit::new(t, ObjectId(0), false, vec![]));
        }
    }
    for _ in 0..40 {
        v.push(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    v
}

fn add_found(scn: &mut GameScenario, f: Found) -> ObjectId {
    match f {
        Found::Named(n) => scn.add_real_card(
            P0,
            n,
            Zone::Hand,
            shared_card_db().expect("integration card fixture"),
        ),
        Found::Filler {
            name,
            artifact,
            enchantment,
            subtypes,
            mv,
        } => {
            let mut b = scn.add_creature_to_hand(P0, name, 1, 1);
            if artifact {
                b.as_artifact();
            }
            if enchantment {
                b.as_enchantment();
            }
            if !subtypes.is_empty() {
                b.with_subtypes(subtypes.to_vec());
            }
            if mv > 0 {
                b.with_mana_cost(ManaCost::generic(mv));
            }
            b.id()
        }
        Found::Oracle {
            name,
            oracle,
            printed,
            generic,
            shards,
            subtypes,
        } => match printed {
            PrintedFind::Aura => scn
                .add_enchantment_to_hand_from_oracle(P0, name, oracle)
                .with_subtypes(subtypes.to_vec())
                .with_mana_cost(printed_cost(generic, shards))
                .id(),
            PrintedFind::Creature(power, toughness) => scn
                .add_creature_to_hand_from_oracle(P0, name, power, toughness, oracle)
                .with_subtypes(subtypes.to_vec())
                .with_mana_cost(printed_cost(generic, shards))
                .id(),
            PrintedFind::ArtifactCreature(power, toughness) => scn
                .add_creature_to_hand_from_oracle(P0, name, power, toughness, oracle)
                .as_artifact()
                .with_subtypes(subtypes.to_vec())
                .with_mana_cost(printed_cost(generic, shards))
                .id(),
        },
        Found::Printed => scn
            .add_enchantment_to_hand_from_oracle(P0, RUNE.0, RUNE.1)
            .with_subtypes(vec!["Aura", "Rune"])
            .with_mana_cost(printed_cost(1, &[ManaCostShard::White]))
            .id(),
    }
}

fn mana_cost(spec: &Spec) -> ManaCost {
    ManaCost::Cost {
        generic: spec.generic,
        shards: spec.shards.to_vec(),
    }
}

#[derive(Default, Debug, Clone)]
struct Obs {
    found_zone: Option<Zone>,
    pick_offered: bool,
    offered: usize,
    prompts: Vec<String>,
    shuffles: usize,
    searched: usize,
    moves_of_found: usize,
    stuck: Option<String>,
    moves: Vec<String>,
    /// Some(accept) once the engine ACCEPTED the decision action; a rejected decline would pass the negatives vacuously.
    decision: Option<bool>,
    /// Set only when `drive` exits at priority with an empty game stack AND an empty resolution
    /// stack: the resolution completed, not the iteration cap.
    completed: bool,
    /// Resolution frames still pending when `drive` exited with an empty game stack but a non-empty
    /// resolution stack: the continuation never drained. Zero whenever `completed` is set.
    leftover_resolution_frames: usize,
    /// Shuffle count when the first entry-choice prompt (CopyTargetChoice or NamedChoice) was reached;
    /// None if none.
    shuffles_before_choice: Option<usize>,
    /// Resolution stack depth when the state was saved and restored at the copy choice.
    frames_at_choice: Option<usize>,
    /// Whether `drive` serialized and restored the state at the copy choice.
    restored: bool,
}

fn variant_name(w: &WaitingFor) -> String {
    format!("{w:?}")
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or("")
        .to_string()
}

fn count_events(obs: &mut Obs, events: &[GameEvent], found: ObjectId) {
    for e in events {
        if let GameEvent::PlayerPerformedAction {
            player_id, action, ..
        } = e
        {
            if *player_id == P0 && *action == PlayerActionKind::ShuffledLibrary {
                obs.shuffles += 1;
            } else if *player_id == P0 && *action == PlayerActionKind::SearchedLibrary {
                obs.searched += 1;
            }
        } else if let GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            ..
        } = e
        {
            if *object_id == found {
                obs.moves_of_found += 1;
                obs.moves.push(format!("{from:?}->{to:?}"));
            }
        }
    }
}

/// The engine's own save/restore pipeline (`PersistedGameState`), not a bare
/// `serde_json::from_str::<GameState>`.
fn round_trip(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

/// Answer every prompt the way a player who wants the found card would (or declines the optional search when
/// `accept` is false); a zone question is answered with every listed zone. When `restore_at_choice` is true the state is
/// serialized and restored at the copy choice, before the choice is answered.
fn drive(
    runner: &mut GameRunner,
    found: ObjectId,
    obs: &mut Obs,
    accept: bool,
    restore_at_choice: bool,
) {
    for _ in 0..60 {
        let w = runner.state().waiting_for.clone();
        let name = variant_name(&w);
        // Recorded on the action's Ok only: a rejected decline would pass the negative assertions vacuously.
        let deciding = matches!(w, WaitingFor::OptionalEffectChoice { player: P0, .. });
        let res = match w {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                if runner.state().resolution_stack.is_empty() {
                    obs.completed = true;
                } else {
                    obs.leftover_resolution_frames = runner.state().resolution_stack.len();
                }
                break;
            }
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            ref zones @ WaitingFor::ChooseOneOfBranch { .. } if is_zone_choice(zones) => {
                obs.prompts.push(name);
                runner.act(GameAction::ChooseBranch { index: 0 })
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                obs.prompts.push(name);
                runner.act(GameAction::DecideOptionalEffect { accept })
            }
            WaitingFor::SearchChoice { cards, .. } => {
                obs.prompts.push(name);
                obs.offered = cards.len();
                obs.pick_offered = cards.contains(&found);
                let pick = if obs.pick_offered {
                    vec![found]
                } else {
                    vec![]
                };
                runner.act(GameAction::SelectCards { cards: pick })
            }
            WaitingFor::ReplacementChoice { .. } => {
                obs.prompts.push(name);
                runner.act(GameAction::ChooseReplacement { index: 0 })
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                obs.prompts.push(name);
                obs.shuffles_before_choice.get_or_insert(obs.shuffles);
                if restore_at_choice {
                    obs.frames_at_choice = Some(runner.state().resolution_stack.len());
                    *runner = round_trip(runner);
                    obs.restored = true;
                }
                runner.act(GameAction::ChooseTarget {
                    target: valid_targets
                        .first()
                        .map(|t| engine::types::ability::TargetRef::Object(*t)),
                })
            }
            WaitingFor::NamedChoice { .. } => {
                obs.prompts.push(name);
                obs.shuffles_before_choice.get_or_insert(obs.shuffles);
                runner.act(GameAction::ChooseOption {
                    choice: "Red".to_string(),
                })
            }
            other => {
                obs.stuck = Some(variant_name(&other));
                break;
            }
        };
        match res {
            Ok(r) => {
                if deciding {
                    obs.decision = Some(accept);
                }
                count_events(obs, &r.events, found);
            }
            Err(e) => {
                obs.stuck = Some(format!("ERR {e:?}").chars().take(120).collect());
                break;
            }
        }
    }
    obs.found_zone = runner.state().objects.get(&found).map(|o| o.zone);
}

fn run_case(spec: &Spec, variant: &str) -> Obs {
    run_case_deciding(spec, variant, true, false)
}

/// The `run_case` route with a save/restore at the copy choice.
fn run_case_restoring(spec: &Spec, variant: &str) -> Obs {
    run_case_deciding(spec, variant, true, true)
}

/// `variant`: first letter G(raveyard) / H(and) / L(ibrary) / X (exile: no zone the search can see) holds
/// the found card; a trailing M puts a printed Mindlock Orb on the battlefield.
fn run_case_deciding(spec: &Spec, variant: &str, accept: bool, restore_at_choice: bool) -> Obs {
    let mut scn = GameScenario::new();
    // The Sanctum flow's witness is a beginning-of-upkeep trigger (CR 503.1a + CR 500.6): it starts
    // one step earlier so the engine's own turn structure puts the trigger on the stack; every other
    // flow starts in the precombat main of P0's own turn.
    if matches!(spec.flow, Flow::Sanctum) {
        scn.at_phase(Phase::Untap);
    } else {
        scn.at_phase(Phase::PreCombatMain);
    }
    let muzzled = variant.ends_with('M');
    let zone = match variant.chars().next().unwrap() {
        'G' => Zone::Graveyard,
        'H' => Zone::Hand,
        'X' => Zone::Exile,
        _ => Zone::Library,
    };
    scn.add_card_to_library_top(P0, "Cover One");
    scn.add_card_to_library_top(P0, "Cover Two");
    scn.add_card_to_library_top(P1, "Their Cover");
    let found = add_found(&mut scn, spec.found);
    if let Found::Oracle {
        name: "Deceptive Frostkite",
        ..
    } = spec.found
    {
        scn.add_creature(P0, "Power Four Bear", 4, 4);
    }
    if muzzled {
        scn.add_artifact_from_oracle(P1, "Mindlock Orb", MINDLOCK);
    }
    let opp = |scn: &mut GameScenario, n: &str| scn.add_creature(P1, n, 2, 2).id();
    // (source id, how to start)
    enum Start {
        Cast {
            targets: Vec<ObjectId>,
            player: bool,
        },
        Activate {
            idx: usize,
            targets: Vec<ObjectId>,
            pay: Vec<ObjectId>,
        },
        Upkeep,
        PlayLand(ObjectId),
    }
    let mut tapped_target = None;
    let (src, start) = match spec.flow {
        Flow::Cast
        | Flow::Targets1
        | Flow::Targets2
        | Flow::TargetsFury
        | Flow::TargetsPlayer
        | Flow::TargetsTapped => {
            let mut b = match spec.kind {
                Kind::Creature(p, t) => {
                    scn.add_creature_to_hand_from_oracle(P0, spec.name, p, t, spec.oracle)
                }
                Kind::Artifact => scn.add_artifact_to_hand_from_oracle(P0, spec.name, spec.oracle),
                Kind::Enchantment => {
                    scn.add_enchantment_to_hand_from_oracle(P0, spec.name, spec.oracle)
                }
                Kind::Sorcery => {
                    scn.add_spell_to_hand_from_oracle(P0, spec.name, false, spec.oracle)
                }
                Kind::Instant => {
                    scn.add_spell_to_hand_from_oracle(P0, spec.name, true, spec.oracle)
                }
                Kind::Planeswalker(_) => unreachable!(),
            };
            if !spec.subtypes.is_empty() {
                b.with_subtypes(spec.subtypes.to_vec());
            }
            if spec.legendary {
                b.as_legendary();
            }
            b.with_mana_cost(mana_cost(spec));
            let id = b.id();
            let (targets, player) = match spec.flow {
                Flow::Targets1 => (vec![opp(&mut scn, "Opp Bear")], false),
                Flow::Targets2 => (
                    vec![opp(&mut scn, "Opp Bear"), opp(&mut scn, "Opp Cub")],
                    false,
                ),
                Flow::TargetsFury => (vec![opp(&mut scn, "Opp Bear")], true),
                Flow::TargetsPlayer => (vec![], true),
                Flow::TargetsTapped => {
                    let t = opp(&mut scn, "Opp Bear");
                    tapped_target = Some(t);
                    (vec![t], false)
                }
                Flow::Cast => (vec![], false),
                Flow::PW1 | Flow::Gate | Flow::Sanctum | Flow::LastLight => {
                    unreachable!("started below, not cast")
                }
            };
            (id, Start::Cast { targets, player })
        }
        Flow::PW1 => {
            let sub = spec.subtypes[0];
            let Kind::Planeswalker(l) = spec.kind else {
                unreachable!()
            };
            let mut pw = scn.add_planeswalker_from_oracle(P0, spec.name, sub, l, spec.oracle);
            if spec.legendary {
                pw.as_legendary();
            }
            let id = pw.id();
            let t = opp(&mut scn, "Opp Bear");
            (
                id,
                Start::Activate {
                    idx: 1,
                    targets: vec![t],
                    pay: vec![],
                },
            )
        }
        Flow::Gate => {
            let id = scn
                .add_artifact_from_oracle(P0, spec.name, spec.oracle)
                .id();
            for i in 0..6 {
                scn.add_creature_to_graveyard(P0, &format!("Graveyard Filler {i}"), 1, 1);
            }
            (
                id,
                Start::Activate {
                    idx: 0,
                    targets: vec![],
                    pay: vec![],
                },
            )
        }
        Flow::Sanctum => {
            let id = scn
                .add_enchantment_from_oracle(P0, spec.name, spec.oracle)
                .as_legendary()
                .with_subtypes(spec.subtypes.to_vec())
                .id();
            (id, Start::Upkeep)
        }
        Flow::LastLight => {
            let id = scn
                .add_enchantment_from_oracle(P0, spec.name, spec.oracle)
                .id();
            scn.with_counter(id, CounterType::Generic("quest".to_string()), 5);
            // The real printed Mountain carries the Mountain land subtype (CR 305.6); a hand-built
            // card without it would not trigger "Whenever a Mountain you control enters".
            let mountain = scn.add_real_card(
                P0,
                "Mountain",
                Zone::Hand,
                shared_card_db().expect("integration card fixture"),
            );
            (id, Start::PlayLand(mountain))
        }
    };
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    if let Some(t) = tapped_target {
        runner.state_mut().objects.get_mut(&t).unwrap().tapped = true;
    }
    if zone != Zone::Hand {
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(found, zone),
            &mut Vec::new()
        ));
    }
    let mut obs = Obs::default();
    match start {
        Start::Cast { targets, player } => {
            let mut c = runner.cast(src);
            for t in targets {
                c = c.target_object(t);
            }
            if player {
                c = c.target_player(P1);
            }
            let _ = c.commit();
        }
        Start::Activate { idx, targets, pay } => {
            let mut a = runner.activate(src, idx).stop_at_optional();
            for t in targets {
                a = a.target_object(t);
            }
            if !pay.is_empty() {
                a = a.pay_with(&pay);
            }
            let outcome = a.resolve();
            count_events(&mut obs, outcome.events(), found);
        }
        // CR 503.1a + CR 500.6: the engine's own turn structure puts the beginning-of-upkeep
        // trigger on the stack — the event is never fabricated by the test.
        Start::Upkeep => {
            runner.advance_to_upkeep();
            // Reach guard: P0's upkeep through the production turn progression,
            // with Sanctum of All's trigger on the stack.
            assert_eq!(
                runner.state().phase,
                Phase::Upkeep,
                "the turn structure reached P0's upkeep"
            );
            assert!(
                runner
                    .state()
                    .stack
                    .iter()
                    .any(|entry| entry.source_id == src),
                "Sanctum of All's upkeep trigger is on the stack"
            );
        }
        Start::PlayLand(land) => {
            let card_id = runner.state().objects[&land].card_id;
            let r = runner
                .act(GameAction::PlayLand {
                    object_id: land,
                    card_id,
                })
                .expect("play Mountain");
            count_events(&mut obs, &r.events, found);
        }
    }
    drive(&mut runner, found, &mut obs, accept, restore_at_choice);
    obs
}

fn spec_named(n: &str) -> &'static Spec {
    SPECS.iter().find(|s| s.name == n).unwrap()
}

/// CR 701.23a + CR 701.24a + CR 608.2c: with a printed Mindlock Orb ("Players can't search libraries.") the
/// graveyard is the only zone searched, so "if you search your library this way" is false and nothing shuffles.
#[test]
fn muzzled_search_does_not_shuffle_for_every_member() {
    let mut failures = Vec::new();
    for spec in SPECS {
        let muzzled = spec
            .variants
            .iter()
            .find(|variant| variant.ends_with('M'))
            .expect("every member has a muzzled variant");
        let o = run_case(spec, muzzled);
        // Reach guard: the search offered the found card and it left its start zone.
        let found_it = o.pick_offered
            && o.moves_of_found >= 1
            && matches!(o.found_zone, Some(Zone::Hand | Zone::Battlefield));
        let library_searched = o.searched != 0;
        if o.stuck.is_some() || !o.completed || !found_it || library_searched || o.shuffles != 0 {
            failures.push(format!("{}: {o:?}", spec.name));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// CR 701.24a: the same members with the card in the library search the library and shuffle exactly once
/// (hostile control: the guard must not suppress a real library search).
#[test]
fn library_search_shuffles_once_for_every_member() {
    let mut failures = Vec::new();
    for spec in SPECS.iter().filter(|s| s.variants.contains(&"L")) {
        let o = run_case(spec, "L");
        let found_elsewhere = matches!(o.found_zone, Some(Zone::Hand | Zone::Battlefield));
        let search_counted = o.searched == 1;
        if o.stuck.is_some()
            || !o.completed
            || !found_elsewhere
            || !search_counted
            || o.shuffles != 1
        {
            failures.push(format!("{}: {o:?}", spec.name));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// CR 701.23b + CR 701.24a: a library search that finds no card is still a search of the library, so the
/// shuffle stays (the found card is exiled, outside every searchable zone).
#[test]
fn library_search_that_finds_nothing_still_shuffles() {
    let o = run_case(spec_named("Ashiok's Forerunner"), "X");
    assert_eq!(o.searched, 1, "the library was searched: {o:?}");
    assert_eq!(
        o.shuffles, 1,
        "a failed library search still shuffles: {o:?}"
    );
    assert_eq!(o.found_zone, Some(Zone::Exile), "{o:?}");
}

/// CR 608.2c: a declined "you may search" performs no search, so the gated shuffle does not happen.
#[test]
fn declined_optional_search_does_not_shuffle() {
    let o = run_case_deciding(spec_named("Ashiok's Forerunner"), "L", false, false);
    // Reach guard: the optional prompt was shown and declined, so the negatives below are not vacuous.
    assert!(
        o.prompts.iter().any(|p| p == "OptionalEffectChoice"),
        "the optional search prompt was reached: {o:?}"
    );
    // The decline must have been accepted by the engine and the resolution completed
    // before the negatives below mean anything.
    assert_eq!(
        o.decision,
        Some(false),
        "the engine accepted the decline: {o:?}"
    );
    assert!(o.stuck.is_none(), "{o:?}");
    assert!(
        o.completed,
        "the resolution finished back at priority with an empty stack: {o:?}"
    );
    assert_eq!(o.searched, 0, "{o:?}");
    assert_eq!(o.shuffles, 0, "{o:?}");
    assert_eq!(o.found_zone, Some(Zone::Library), "{o:?}");
}

fn last_light_finding(found: Found) -> Spec {
    let mut spec = *spec_named("Last Light of Durin's Day");
    spec.found = found;
    spec
}

/// Last Light of Durin's Day finding Deceptive Frostkite: the found permanent enters through a copy
/// choice of a power-4 creature.
fn frostkite_spec() -> Spec {
    last_light_finding(Found::Oracle {
        name: "Deceptive Frostkite",
        oracle: FROSTKITE,
        printed: PrintedFind::Creature(1, 1),
        generic: 0,
        shards: &[ManaCostShard::Blue, ManaCostShard::Blue],
        subtypes: &["Dragon"],
    })
}

/// CR 614.1c + CR 707.9a + CR 608.2c: the found permanent enters through a copy choice (Deceptive Frostkite
/// enters as a copy of a power-4 creature), whose completion runs a nested top-level chain between the search
/// and the printed shuffle. That chain clears the per-resolution action ledger; the shuffle must still happen.
#[test]
fn copy_choice_entry_between_search_and_shuffle_keeps_the_shuffle() {
    let spec = frostkite_spec();
    let o = run_case(&spec, "L");
    assert!(
        o.prompts.iter().any(|p| p == "CopyTargetChoice"),
        "the copy choice was reached: {o:?}"
    );
    assert!(o.completed, "the resolution completed: {o:?}");
    assert_eq!(o.found_zone, Some(Zone::Battlefield), "{o:?}");
    assert_eq!(o.searched, 1, "{o:?}");
    assert_eq!(
        o.shuffles_before_choice,
        Some(0),
        "the shuffle runs after the copy choice: {o:?}"
    );
    assert_eq!(o.shuffles, 1, "{o:?}");
}

/// The same copy-choice route with the library muzzled: the found card comes from the hand and the
/// shuffle must not happen even though a nested chain ran.
#[test]
fn copy_choice_entry_with_muzzled_library_does_not_shuffle() {
    let spec = frostkite_spec();
    let o = run_case(&spec, "HM");
    assert!(
        o.prompts.iter().any(|p| p == "CopyTargetChoice"),
        "the copy choice was reached: {o:?}"
    );
    assert!(o.completed, "the resolution completed: {o:?}");
    assert_eq!(o.found_zone, Some(Zone::Battlefield), "{o:?}");
    assert_eq!(
        o.shuffles_before_choice,
        Some(0),
        "no shuffle ran before the copy choice: {o:?}"
    );
    assert_eq!(o.shuffles, 0, "{o:?}");
}

/// The same copy-choice route saved and restored at the choice: the pending shuffle continuation
/// must survive serialization (the continuation was parked in the resolution stack when saved), and
/// the shuffle must still happen exactly once after the restored choice.
#[test]
fn restored_copy_choice_entry_keeps_the_pending_shuffle() {
    let spec = frostkite_spec();
    let o = run_case_restoring(&spec, "L");
    assert!(
        o.restored,
        "the state was restored at the copy choice: {o:?}"
    );
    assert!(
        matches!(o.frames_at_choice, Some(n) if n > 0),
        "the continuation was parked in the resolution stack when saved: {o:?}"
    );
    assert!(o.completed, "the resolution completed: {o:?}");
    assert_eq!(o.leftover_resolution_frames, 0, "{o:?}");
    assert_eq!(o.found_zone, Some(Zone::Battlefield), "{o:?}");
    assert_eq!(o.searched, 1, "{o:?}");
    assert_eq!(
        o.shuffles_before_choice,
        Some(0),
        "the shuffle runs after the restored copy choice: {o:?}"
    );
    assert_eq!(o.shuffles, 1, "{o:?}");
}

/// The same save/restore with the library muzzled: the restored choice must not resurrect a
/// shuffle.
#[test]
fn restored_copy_choice_entry_with_muzzled_library_does_not_shuffle() {
    let spec = frostkite_spec();
    let o = run_case_restoring(&spec, "HM");
    assert!(
        o.restored,
        "the state was restored at the copy choice: {o:?}"
    );
    assert!(
        matches!(o.frames_at_choice, Some(n) if n > 0),
        "the continuation was parked in the resolution stack when saved: {o:?}"
    );
    assert!(o.completed, "the resolution completed: {o:?}");
    assert_eq!(o.found_zone, Some(Zone::Battlefield), "{o:?}");
    assert_eq!(
        o.shuffles_before_choice,
        Some(0),
        "no shuffle ran before the restored copy choice: {o:?}"
    );
    assert_eq!(o.shuffles, 0, "{o:?}");
}

/// As-enters choices ("As this enters, choose a color") run no nested top-level chain; the shuffle stays.
#[test]
fn as_enters_choice_entry_between_search_and_shuffle_keeps_the_shuffle() {
    let dragon_kin = last_light_finding(Found::Oracle {
        name: "Glorious Dragon-Kin",
        oracle: GDK,
        printed: PrintedFind::ArtifactCreature(6, 6),
        generic: 7,
        shards: &[],
        subtypes: &["Dragon"],
    });
    // Synthetic Aura: no printed card is used because the printed Chromatic Armor has unparsed
    // clauses (see `FICTIONAL_CHOICE_AURA`).
    let mut boonweaver = *spec_named("Boonweaver Giant");
    boonweaver.found = Found::Oracle {
        name: FICTIONAL_CHOICE_AURA.0,
        oracle: FICTIONAL_CHOICE_AURA.1,
        printed: PrintedFind::Aura,
        generic: 1,
        shards: &[ManaCostShard::White, ManaCostShard::Blue],
        subtypes: &["Aura"],
    };
    for spec in [dragon_kin, boonweaver] {
        let o = run_case(&spec, "L");
        assert!(
            o.prompts.iter().any(|p| p == "NamedChoice"),
            "{}: the as-enters choice was reached: {o:?}",
            spec.name
        );
        assert!(
            o.completed,
            "{}: the resolution completed: {o:?}",
            spec.name
        );
        assert_eq!(
            o.found_zone,
            Some(Zone::Battlefield),
            "{}: {o:?}",
            spec.name
        );
        assert_eq!(
            o.shuffles_before_choice,
            Some(0),
            "{}: the shuffle runs after the as-enters choice: {o:?}",
            spec.name
        );
        assert_eq!(o.shuffles, 1, "{}: {o:?}", spec.name);
    }
}

// Leaving a card unfound in a search of several zones (CR 701.23b + CR 400.2).

const KASSANDRA: &str = r####"Haste
When Kassandra enters, search your graveyard, hand, and library for a card named The Spear of Leonidas, put it onto the battlefield, then shuffle.
Whenever a creature you control with a legendary Equipment attached to it deals combat damage to a player, draw a card."####;
const SPEAR: &str = r####"Whenever equipped creature attacks, choose one —
• Bull Rush — It gains double strike until end of turn.
• Summon — Create Phobos, a legendary 3/2 red Horse creature token.
• Revelation — Discard two cards, then draw two cards.
Equip {2}"####;
const DOOMSDAY: &str = r####"Search your library and graveyard for five cards and exile the rest. Put the chosen cards on top of your library in any order. You lose half your life, rounded up."####;

/// Passes priority and accepts a printed "may" up to the search prompt, returning the offered cards
/// and the number to find.
fn reach_search(runner: &mut GameRunner, obs: &mut Obs, found: ObjectId) -> (Vec<ObjectId>, usize) {
    for _ in 0..20 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::SearchChoice { cards, count, .. } => return (cards, count),
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            ref zones @ WaitingFor::ChooseOneOfBranch { .. } if is_zone_choice(zones) => {
                obs.prompts.push(variant_name(zones));
                GameAction::ChooseBranch { index: 0 }
            }
            other => panic!("unexpected prompt before the search: {other:?}"),
        };
        let result = runner.act(action).expect("advance to the search");
        count_events(obs, &result.events, found);
    }
    panic!("the search prompt was never reached");
}

/// Submits `pick` at the open search prompt and drives the resolution to its end.
fn finish_search(runner: &mut GameRunner, obs: &mut Obs, found: ObjectId, pick: Vec<ObjectId>) {
    let result = runner
        .act(GameAction::SelectCards { cards: pick })
        .expect("the selection is legal");
    count_events(obs, &result.events, found);
    drive(runner, found, obs, true, false);
    assert!(obs.stuck.is_none(), "{obs:?}");
    assert!(obs.completed, "the resolution completed: {obs:?}");
}

fn refuses(runner: &mut GameRunner, pick: Vec<ObjectId>) {
    let error = runner
        .act(GameAction::SelectCards { cards: pick })
        .expect_err("the selection must be refused");
    assert!(
        format!("{error:?}").contains("Must select exactly"),
        "{error:?}"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::SearchChoice { .. }),
        "a refused selection leaves the prompt open"
    );
}

fn move_to(runner: &mut GameRunner, card: ObjectId, zone: Zone) {
    if runner.state().objects[&card].zone != zone {
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(card, zone),
            &mut Vec::new()
        ));
    }
}

/// Liliana's Scorn cast up to its search, with one Liliana, Death Mage in each of `zones`.
fn scorn_search(zones: &[Zone]) -> (GameRunner, Obs, Vec<ObjectId>) {
    let spec = spec_named("Liliana's Scorn");
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    scn.add_card_to_library_top(P0, "Cover One");
    scn.add_card_to_library_top(P0, "Cover Two");
    let copies: Vec<_> = zones
        .iter()
        .map(|_| add_found(&mut scn, spec.found))
        .collect();
    let spell = scn
        .add_spell_to_hand_from_oracle(P0, spec.name, false, spec.oracle)
        .with_mana_cost(mana_cost(spec))
        .id();
    let target = scn.add_creature(P1, "Opp Bear", 2, 2).id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    for (card, zone) in copies.iter().zip(zones) {
        move_to(&mut runner, *card, *zone);
    }
    let _ = runner.cast(spell).target_object(target).commit();
    let mut obs = Obs::default();
    let (offered, count) = reach_search(&mut runner, &mut obs, copies[0]);
    assert_eq!(count, 1);
    assert_eq!(offered.len(), copies.len(), "every copy is offered");
    assert!(copies.iter().all(|card| offered.contains(card)));
    (runner, obs, copies)
}

/// CR 701.23b: the library is hidden and the search states a name, so the card there may be left.
#[test]
fn multi_zone_search_may_leave_a_library_card_unfound() {
    let (mut runner, mut obs, copies) = scorn_search(&[Zone::Library]);
    finish_search(&mut runner, &mut obs, copies[0], vec![]);
    assert_eq!(obs.found_zone, Some(Zone::Library), "{obs:?}");
    assert_eq!(obs.searched, 1, "{obs:?}");
    assert_eq!(obs.shuffles, 1, "{obs:?}");
}

/// CR 400.2: a match in a searched graveyard must be found, also with another match in the library.
#[test]
fn multi_zone_search_must_find_a_graveyard_match() {
    for zones in [&[Zone::Graveyard][..], &[Zone::Graveyard, Zone::Library]] {
        let (mut runner, mut obs, copies) = scorn_search(zones);
        refuses(&mut runner, vec![]);
        finish_search(&mut runner, &mut obs, copies[0], vec![copies[0]]);
        assert_eq!(obs.found_zone, Some(Zone::Hand), "{zones:?}: {obs:?}");
    }
}

/// Kassandra, Eagle Bearer cast up to her enters search, with The Spear of Leonidas in `zone`.
fn kassandra_search(zone: Zone, muzzled: bool) -> (GameRunner, Obs, ObjectId) {
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    scn.add_card_to_library_top(P0, "Cover One");
    scn.add_card_to_library_top(P0, "Cover Two");
    if muzzled {
        scn.add_artifact_from_oracle(P1, "Mindlock Orb", MINDLOCK);
    }
    let spear = scn
        .add_artifact_to_hand_from_oracle(P0, "The Spear of Leonidas", SPEAR)
        .with_subtypes(vec!["Equipment"])
        .as_legendary()
        .with_mana_cost(printed_cost(2, &[ManaCostShard::Red]))
        .id();
    let kassandra = scn
        .add_creature_to_hand_from_oracle(P0, "Kassandra, Eagle Bearer", 2, 2, KASSANDRA)
        .with_subtypes(vec!["Human", "Assassin", "Warrior"])
        .as_legendary()
        .with_mana_cost(printed_cost(1, &[ManaCostShard::Red, ManaCostShard::White]))
        .id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    move_to(&mut runner, spear, zone);
    let _ = runner.cast(kassandra).commit();
    let mut obs = Obs::default();
    let (offered, count) = reach_search(&mut runner, &mut obs, spear);
    assert!(
        obs.prompts.is_empty(),
        "\"and\" asks no zone question: {obs:?}"
    );
    assert_eq!(offered, vec![spear]);
    assert_eq!(count, 1);
    (runner, obs, spear)
}

/// CR 701.23b: the same choice exists for a search printed with "and".
#[test]
fn and_search_may_leave_a_library_card_unfound() {
    let (mut runner, mut obs, spear) = kassandra_search(Zone::Library, false);
    finish_search(&mut runner, &mut obs, spear, vec![]);
    assert_eq!(obs.found_zone, Some(Zone::Library), "{obs:?}");
    assert_eq!(obs.shuffles, 1, "{obs:?}");
}

/// CR 400.2 + CR 701.23b: the hand is hidden too. With Mindlock Orb the graveyard and hand are the
/// searched zones, and a card in hand may be left there.
#[test]
fn search_without_the_library_may_leave_a_hand_card_unfound() {
    let (mut runner, mut obs, spear) = kassandra_search(Zone::Hand, true);
    finish_search(&mut runner, &mut obs, spear, vec![]);
    assert_eq!(obs.found_zone, Some(Zone::Hand), "{obs:?}");
    assert_eq!(obs.searched, 0, "{obs:?}");
}

/// CR 400.2: the graveyard card must be found.
#[test]
fn and_search_must_find_a_graveyard_card() {
    let (mut runner, mut obs, spear) = kassandra_search(Zone::Graveyard, false);
    refuses(&mut runner, vec![]);
    finish_search(&mut runner, &mut obs, spear, vec![spear]);
    assert_eq!(obs.found_zone, Some(Zone::Battlefield), "{obs:?}");
}

/// CR 701.23b covers stated qualities only: Doomsday's "five cards" stays exact.
#[test]
fn multi_zone_search_without_a_stated_quality_stays_exact() {
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    for name in ["One", "Two", "Three", "Four", "Five", "Six"] {
        scn.add_card_to_library_top(P0, name);
    }
    let spell = scn
        .add_spell_to_hand_from_oracle(P0, "Doomsday", false, DOOMSDAY)
        .with_mana_cost(printed_cost(0, &[ManaCostShard::Black; 3]))
        .id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    let _ = runner.cast(spell).commit();
    let mut obs = Obs::default();
    let (offered, count) = reach_search(&mut runner, &mut obs, spell);
    assert_eq!(count, 5);
    assert_eq!(offered.len(), 6);
    refuses(&mut runner, vec![]);
    refuses(&mut runner, offered[..4].to_vec());
    runner
        .act(GameAction::SelectCards {
            cards: offered[..5].to_vec(),
        })
        .expect("five cards are legal");
}

// Choosing which of an "and/or" search's zones to search (CR 608.2d).

const P2: PlayerId = PlayerId(2);
const FINALE: &str = r####"Search your library and/or graveyard for a creature card with mana value X or less and put it onto the battlefield. If you search your library this way, shuffle. If X is 10 or more, creatures you control get +X/+X and gain haste until end of turn."####;
const TRICKSTER: &str = r####"Whenever an opponent shuffles their library, you may put a +1/+1 counter on this creature."####;
const SCION: &str = r####"Trample
Whenever this creature deals combat damage to a player, you may put target creature card from that player's graveyard onto the battlefield under your control.
Cycling {3} ({3}, Discard this card: Draw a card.)"####;
const AGENT: &str = r####"Flash
You control your opponents while they're searching their libraries.
While an opponent is searching their library, they exile each card they find. You may play those cards for as long as they remain exiled, and you may spend mana as though it were mana of any color to cast them."####;
const MINDCENSOR: &str = r####"Flash
Flying
If an opponent would search a library, that player searches the top four cards of that library instead."####;
const AUDITORE: &str = r####"Choose one or both —
• Return target creature to its owner's hand.
• Target player searches their library and/or graveyard for a card named Ezio, Blade of Vengeance, reveals it, and puts it into their hand. If they search their library this way, they shuffle."####;

const EITHER: [&str; 3] = [
    "Search graveyard and library",
    "Search graveyard",
    "Search library",
];
const OF_THREE: [&str; 7] = [
    "Search graveyard, hand, and library",
    "Search graveyard and hand",
    "Search graveyard and library",
    "Search hand and library",
    "Search graveyard",
    "Search hand",
    "Search library",
];

/// Passes priority and accepts P0's printed "may" until another prompt, or the end of the
/// resolution.
fn advance(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..30 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            _ => return,
        };
        events.extend(runner.act(action).expect("advance").events);
    }
    panic!(
        "the resolution never settled: {:?}",
        runner.state().waiting_for
    );
}

fn act_and_advance(runner: &mut GameRunner, events: &mut Vec<GameEvent>, action: GameAction) {
    events.extend(runner.act(action).expect("the action is legal").events);
    advance(runner, events);
}

/// The player asked and the options of the open zone choice.
fn zone_prompt(runner: &GameRunner) -> (PlayerId, Vec<String>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseOneOfBranch {
            player,
            branch_descriptions,
            ..
        } => (*player, branch_descriptions.clone()),
        other => panic!("expected the zone choice, got {other:?}"),
    }
}

fn choose_zones(runner: &mut GameRunner, events: &mut Vec<GameEvent>, option: &str) {
    let (_, options) = zone_prompt(runner);
    let index = options
        .iter()
        .position(|description| description == option)
        .unwrap_or_else(|| panic!("no option {option:?} in {options:?}"));
    act_and_advance(runner, events, GameAction::ChooseBranch { index });
}

fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::SearchChoice { cards, .. } => cards.clone(),
        other => panic!("expected the search, got {other:?}"),
    }
}

fn pick(runner: &mut GameRunner, events: &mut Vec<GameEvent>, cards: Vec<ObjectId>) {
    act_and_advance(runner, events, GameAction::SelectCards { cards });
}

fn done(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
            && runner.state().resolution_stack.is_empty(),
        "the resolution completed: {:?}",
        runner.state().waiting_for
    );
}

fn performed(events: &[GameEvent], wanted: PlayerActionKind) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::PlayerPerformedAction { player_id, action, .. }
                if *player_id == P0 && *action == wanted)
        })
        .count()
}

fn shuffles(events: &[GameEvent]) -> usize {
    performed(events, PlayerActionKind::ShuffledLibrary)
}

fn searches(events: &[GameEvent]) -> usize {
    performed(events, PlayerActionKind::SearchedLibrary)
}

fn hidden_views(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::HiddenSearchViewed { .. }))
        .count()
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().library_of(P0).iter().copied().collect()
}

fn zone_of(runner: &GameRunner, card: ObjectId) -> Zone {
    runner.state().objects[&card].zone
}

struct Finale {
    runner: GameRunner,
    events: Vec<GameEvent>,
    bears: Vec<ObjectId>,
    mine: ObjectId,
    trickster: ObjectId,
}

/// Three players; P1 has Cosi's Trickster and, optionally, one more printed permanent. P0 casts
/// Finale of Devastation with `x`, with four Forests in the library and a Grizzly Bears in each of
/// `bears` (a library one is put under the Forests, fifth from the top).
fn finale(x: u32, bears: &[Zone], theirs: Option<(&str, &str, i32, i32)>) -> Finale {
    let mut scn = GameScenario::new_n_player(3, 42);
    scn.at_phase(Phase::PreCombatMain);
    let cards: Vec<_> = bears
        .iter()
        .map(|zone| {
            let cost = printed_cost(1, &[ManaCostShard::Green]);
            match zone {
                Zone::Library => scn
                    .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
                    .with_mana_cost(cost)
                    .id(),
                _ => scn
                    .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
                    .with_mana_cost(cost)
                    .id(),
            }
        })
        .collect();
    for _ in 0..4 {
        scn.add_card_to_library_top(P0, "Forest");
    }
    let mine = scn.add_creature(P0, "My Bear", 2, 2).id();
    let trickster = scn
        .add_creature_from_oracle(P1, "Cosi's Trickster", 1, 1, TRICKSTER)
        .id();
    if let Some((name, oracle, power, toughness)) = theirs {
        if power == 0 {
            scn.add_artifact_from_oracle(P1, name, oracle);
        } else {
            scn.add_creature_from_oracle(P1, name, power, toughness, oracle);
        }
    }
    let spell = scn
        .add_spell_to_hand_from_oracle(P0, "Finale of Devastation", false, FINALE)
        .with_mana_cost(printed_cost(
            0,
            &[ManaCostShard::X, ManaCostShard::Green, ManaCostShard::Green],
        ))
        .id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    let _ = runner.cast(spell).x(x).commit();
    let mut events = Vec::new();
    advance(&mut runner, &mut events);
    Finale {
        runner,
        events,
        bears: cards,
        mine,
        trickster,
    }
}

/// Accepts Cosi's Trickster's "may" if it triggered, and returns how often it did.
fn trickster_triggers(game: &mut Finale) -> u32 {
    let mut count = 0;
    while matches!(
        game.runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ) {
        count += 1;
        act_and_advance(
            &mut game.runner,
            &mut game.events,
            GameAction::DecideOptionalEffect { accept: true },
        );
    }
    done(&game.runner);
    let counters = game.runner.state().objects[&game.trickster]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0);
    assert_eq!(counters, count, "one counter per accepted trigger");
    count
}

/// CR 608.2d: a graveyard-only choice is no library search, so nothing is looked at or shuffled.
#[test]
fn graveyard_only_choice_leaves_the_library_alone() {
    let mut game = finale(2, &[Zone::Graveyard], None);
    assert_eq!(
        zone_prompt(&game.runner),
        (P0, EITHER.map(String::from).to_vec())
    );
    let before = library(&game.runner);
    choose_zones(&mut game.runner, &mut game.events, "Search graveyard");
    assert_eq!(offered(&game.runner), game.bears);
    pick(&mut game.runner, &mut game.events, game.bears.clone());
    assert_eq!(trickster_triggers(&mut game), 0);
    assert_eq!(zone_of(&game.runner, game.bears[0]), Zone::Battlefield);
    assert_eq!(searches(&game.events), 0);
    assert_eq!(shuffles(&game.events), 0);
    assert_eq!(hidden_views(&game.events), 0);
    assert_eq!(library(&game.runner), before);
}

/// CR 701.23b + CR 701.24a: a library-only choice offers the library's cards, lets them be left,
/// and shuffles.
#[test]
fn library_only_choice_searches_and_shuffles_the_library() {
    let mut game = finale(2, &[Zone::Graveyard, Zone::Library], None);
    choose_zones(&mut game.runner, &mut game.events, "Search library");
    assert_eq!(offered(&game.runner), vec![game.bears[1]]);
    pick(&mut game.runner, &mut game.events, vec![]);
    assert_eq!(trickster_triggers(&mut game), 1);
    assert_eq!(zone_of(&game.runner, game.bears[1]), Zone::Library);
    assert_eq!(searches(&game.events), 1);
    assert_eq!(shuffles(&game.events), 1);
    assert_eq!(hidden_views(&game.events), 1);
}

/// CR 608.2c: X and the rest of the spell survive the zone choice.
#[test]
fn x_and_the_following_instructions_survive_the_zone_choice() {
    for option in ["Search graveyard", "Search library"] {
        let mut game = finale(10, &[], None);
        choose_zones(&mut game.runner, &mut game.events, option);
        assert_eq!(
            trickster_triggers(&mut game),
            u32::from(option != "Search graveyard")
        );
        let mine = &game.runner.state().objects[&game.mine];
        assert_eq!(
            (mine.power(Reader::Outside), mine.toughness(Reader::Outside)),
            (Some(12), Some(12)),
            "{option}"
        );
        assert!(mine.has_keyword(&Keyword::Haste), "{option}");
    }
}

/// CR 608.2d + CR 101.2: a prohibited library is an impossible option and isn't offered.
#[test]
fn prohibited_library_is_not_offered() {
    let mut game = finale(
        2,
        &[Zone::Graveyard],
        Some(("Mindlock Orb", MINDLOCK, 0, 0)),
    );
    // One searchable zone is left, so there is no zone choice.
    assert_eq!(offered(&game.runner), game.bears);
    pick(&mut game.runner, &mut game.events, game.bears.clone());
    done(&game.runner);
    assert_eq!(shuffles(&game.events), 0);
    assert_eq!(searches(&game.events), 0);
}

/// Opposition Agent controls the searcher only while a library is searched, so the searcher picks
/// the zones and the pick of zones decides who makes the finds.
#[test]
fn searcher_picks_the_zones_under_opposition_agent() {
    for (option, submitter, destination) in [
        ("Search graveyard", P0, Zone::Battlefield),
        ("Search library", P1, Zone::Exile),
        ("Search graveyard and library", P1, Zone::Exile),
    ] {
        let mut game = finale(
            2,
            &[Zone::Graveyard, Zone::Library],
            Some(("Opposition Agent", AGENT, 3, 2)),
        );
        assert_eq!(zone_prompt(&game.runner).0, P0);
        assert_eq!(
            authorized_submitter_for_player(game.runner.state(), P0),
            P0,
            "{option}: the caster chooses the zones"
        );
        choose_zones(&mut game.runner, &mut game.events, option);
        assert_eq!(
            authorized_submitter_for_player(game.runner.state(), P0),
            submitter,
            "{option}"
        );
        let cards = offered(&game.runner);
        let expected = match option {
            "Search graveyard" => vec![game.bears[0]],
            "Search library" => vec![game.bears[1]],
            _ => game.bears.clone(),
        };
        assert_eq!(cards, expected, "{option}");
        pick(&mut game.runner, &mut game.events, vec![cards[0]]);
        trickster_triggers(&mut game);
        assert_eq!(zone_of(&game.runner, cards[0]), destination, "{option}");
    }
}

/// CR 701.23f: Aven Mindcensor narrows the library portion, which is still a library search.
#[test]
fn mindcensor_narrows_only_the_library_portion() {
    let mut game = finale(
        2,
        &[Zone::Library],
        Some(("Aven Mindcensor", MINDCENSOR, 2, 1)),
    );
    assert_eq!(
        library(&game.runner)[4],
        game.bears[0],
        "fifth from the top"
    );
    choose_zones(&mut game.runner, &mut game.events, "Search library");
    assert_eq!(trickster_triggers(&mut game), 1);
    assert_eq!(zone_of(&game.runner, game.bears[0]), Zone::Library);
    assert_eq!(shuffles(&game.events), 1);

    let mut game = finale(
        2,
        &[Zone::Library],
        Some(("Aven Mindcensor", MINDCENSOR, 2, 1)),
    );
    choose_zones(&mut game.runner, &mut game.events, "Search graveyard");
    assert_eq!(trickster_triggers(&mut game), 0);
    assert_eq!(shuffles(&game.events), 0);
}

/// CR 400.2: the zone choice and a graveyard-only search show another player no library card.
#[test]
fn zone_choice_reveals_no_library_card_to_an_opponent() {
    let mut game = finale(2, &[Zone::Graveyard], None);
    let hidden = |runner: &GameRunner, viewer: PlayerId| {
        let view = filter_state_for_viewer(runner.state(), viewer);
        library(runner)
            .iter()
            .all(|card| view.objects[card].name == HIDDEN_CARD_NAME)
    };
    let view = filter_state_for_viewer(game.runner.state(), P2);
    match &view.waiting_for {
        WaitingFor::ChooseOneOfBranch {
            player,
            branch_descriptions,
            continuation,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(branch_descriptions, &EITHER);
            assert!(continuation.is_none());
        }
        other => panic!("expected the zone choice, got {other:?}"),
    }
    assert!(hidden(&game.runner, P2));
    choose_zones(&mut game.runner, &mut game.events, "Search graveyard");
    assert_eq!(offered(&game.runner), game.bears);
    assert!(hidden(&game.runner, P2));
    assert!(hidden(&game.runner, P0));

    let mut game = finale(2, &[Zone::Library], None);
    choose_zones(&mut game.runner, &mut game.events, "Search library");
    assert!(!hidden(&game.runner, P0), "the searcher sees the library");
    assert!(hidden(&game.runner, P2));
}

/// The open zone choice survives a save and restore.
#[test]
fn restored_zone_choice_finishes_the_search() {
    let mut game = finale(2, &[Zone::Graveyard], None);
    game.runner = round_trip(&game.runner);
    choose_zones(&mut game.runner, &mut game.events, "Search graveyard");
    pick(&mut game.runner, &mut game.events, game.bears.clone());
    done(&game.runner);
    assert_eq!(zone_of(&game.runner, game.bears[0]), Zone::Battlefield);
    assert_eq!(shuffles(&game.events), 0);
}

/// Liliana's Scorn: the printed "may" is asked first, then the zones; one copy is found and moved
/// to hand once.
#[test]
fn optional_search_asks_to_search_then_which_zones() {
    let spec = spec_named("Liliana's Scorn");
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    scn.add_card_to_library_top(P0, "Cover One");
    let copies = [
        add_found(&mut scn, spec.found),
        add_found(&mut scn, spec.found),
    ];
    let spell = scn
        .add_spell_to_hand_from_oracle(P0, spec.name, false, spec.oracle)
        .with_mana_cost(mana_cost(spec))
        .id();
    let target = scn.add_creature(P1, "Opp Bear", 2, 2).id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    move_to(&mut runner, copies[0], Zone::Graveyard);
    move_to(&mut runner, copies[1], Zone::Library);
    let _ = runner.cast(spell).target_object(target).commit();
    let mut events = Vec::new();
    for _ in 0..10 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
    }
    act_and_advance(
        &mut runner,
        &mut events,
        GameAction::DecideOptionalEffect { accept: true },
    );
    choose_zones(&mut runner, &mut events, "Search graveyard and library");
    let cards = offered(&runner);
    assert_eq!(cards, copies);
    refuses(&mut runner, vec![]);
    refuses(&mut runner, cards.clone());
    pick(&mut runner, &mut events, vec![copies[1]]);
    done(&runner);
    assert_eq!(zone_of(&runner, copies[1]), Zone::Hand);
    assert_eq!(zone_of(&runner, copies[0]), Zone::Graveyard);
    let moves = events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ZoneChanged { object_id, .. } if copies.contains(object_id))
        })
        .count();
    assert_eq!(moves, 1);
    assert_eq!(shuffles(&events), 1);
}

/// CR 608.2d: with three listed zones every non-empty set can be chosen, and only a chosen library
/// is searched and shuffled.
#[test]
fn three_zone_searches_offer_every_set_of_zones() {
    for card in ["Dark Supplicant", "Gate to the Afterlife"] {
        for (option, zones) in [
            ("Search hand", &[Zone::Hand][..]),
            ("Search graveyard and hand", &[Zone::Graveyard, Zone::Hand]),
            (
                "Search graveyard, hand, and library",
                &[Zone::Graveyard, Zone::Hand, Zone::Library],
            ),
        ] {
            let (mut runner, mut events, copies) = three_zone_search(card, false);
            assert_eq!(
                zone_prompt(&runner),
                (P0, OF_THREE.map(String::from).to_vec()),
                "{card}"
            );
            choose_zones(&mut runner, &mut events, option);
            let cards = offered(&runner);
            assert_eq!(cards.len(), zones.len(), "{card}: {option}");
            assert!(
                cards
                    .iter()
                    .all(|id| zones.contains(&zone_of(&runner, *id))),
                "{card}: {option}"
            );
            pick(&mut runner, &mut events, vec![cards[0]]);
            done(&runner);
            assert_eq!(zone_of(&runner, cards[0]), Zone::Battlefield, "{card}");
            assert!(copies.contains(&cards[0]));
            let library = usize::from(zones.contains(&Zone::Library));
            assert_eq!(shuffles(&events), library, "{card}: {option}");
            assert_eq!(searches(&events), library, "{card}: {option}");
        }
    }
    let (runner, events, _) = three_zone_search("Dark Supplicant", true);
    assert_eq!(
        zone_prompt(&runner).1,
        [
            "Search graveyard and hand",
            "Search graveyard",
            "Search hand"
        ]
    );
    assert_eq!(shuffles(&events), 0);
}

/// Dark Supplicant or Gate to the Afterlife activated, with one copy of the sought card in each of
/// the graveyard, hand and library.
fn three_zone_search(card: &str, muzzled: bool) -> (GameRunner, Vec<GameEvent>, Vec<ObjectId>) {
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    scn.add_card_to_library_top(P0, "Cover One");
    scn.add_card_to_library_top(P0, "Cover Two");
    if muzzled {
        scn.add_artifact_from_oracle(P1, "Mindlock Orb", MINDLOCK);
    }
    let supplicant = card == "Dark Supplicant";
    let copies: Vec<_> = (0..3)
        .map(|_| {
            if supplicant {
                scn.add_creature_to_hand_from_oracle(P0, "Scion of Darkness", 6, 6, SCION)
                    .id()
            } else {
                add_found(&mut scn, Found::Named("God-Pharaoh's Gift"))
            }
        })
        .collect();
    let spec = spec_named("Gate to the Afterlife");
    let (source, clerics) = if supplicant {
        let source = scn
            .add_creature_from_oracle(
                P0,
                "Dark Supplicant",
                1,
                1,
                "{T}, Sacrifice three Clerics: Search your graveyard, hand, and/or library for a card named Scion of Darkness and put it onto the battlefield. If you search your library this way, shuffle.",
            )
            .with_subtypes(vec!["Human", "Cleric"])
            .id();
        let clerics: Vec<_> = (0..3)
            .map(|_| {
                scn.add_creature(P0, "Cleric", 1, 1)
                    .with_subtypes(vec!["Cleric"])
                    .id()
            })
            .collect();
        (source, clerics)
    } else {
        for i in 0..6 {
            scn.add_creature_to_graveyard(P0, &format!("Graveyard Filler {i}"), 1, 1);
        }
        let source = scn
            .add_artifact_from_oracle(P0, spec.name, spec.oracle)
            .id();
        (source, vec![])
    };
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    move_to(&mut runner, copies[0], Zone::Graveyard);
    move_to(&mut runner, copies[2], Zone::Library);
    let mut activation = runner.activate(source, 0);
    if !clerics.is_empty() {
        activation = activation.pay_with(&clerics);
    }
    let mut events = activation.resolve().events().to_vec();
    advance(&mut runner, &mut events);
    (runner, events, copies)
}

/// CR 608.2c: "If you do, search" still holds after the zone choice.
#[test]
fn last_light_keeps_its_if_you_do_across_the_zone_choice() {
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    let spec = spec_named("Last Light of Durin's Day");
    let source = scn
        .add_enchantment_from_oracle(P0, spec.name, spec.oracle)
        .id();
    scn.with_counter(source, CounterType::Generic("quest".to_string()), 5);
    let dragon = add_found(&mut scn, spec.found);
    let mountain = scn.add_real_card(
        P0,
        "Mountain",
        Zone::Hand,
        shared_card_db().expect("integration card fixture"),
    );
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    let card_id = runner.state().objects[&mountain].card_id;
    let mut events = Vec::new();
    act_and_advance(
        &mut runner,
        &mut events,
        GameAction::PlayLand {
            object_id: mountain,
            card_id,
        },
    );
    assert_eq!(
        zone_prompt(&runner).1,
        ["Search hand and library", "Search hand", "Search library"]
    );
    choose_zones(&mut runner, &mut events, "Search hand");
    pick(&mut runner, &mut events, vec![dragon]);
    done(&runner);
    assert_eq!(zone_of(&runner, dragon), Zone::Battlefield);
    assert_eq!(zone_of(&runner, source), Zone::Graveyard);
    assert_eq!(shuffles(&events), 0);
}

/// CR 608.2d: the target player of Auditore Ambush is the searcher, so they choose the zones. The
/// shuffle isn't asserted: the parser drops its condition.
#[test]
fn auditore_ambush_asks_the_searching_player() {
    let mut scn = GameScenario::new();
    scn.at_phase(Phase::PreCombatMain);
    scn.add_card_to_library_top(P1, "Their Cover");
    let spell = scn
        .add_spell_to_hand_from_oracle(P0, "Auditore Ambush", false, AUDITORE)
        .with_mana_cost(printed_cost(
            2,
            &[ManaCostShard::Blue, ManaCostShard::Black],
        ))
        .id();
    scn.with_mana_pool(P0, pool());
    let mut runner = scn.build();
    runner.state_mut().active_player = P0;
    let _ = runner.cast(spell).modes(&[1]).target_player(P1).commit();
    let mut events = Vec::new();
    advance(&mut runner, &mut events);
    assert_eq!(
        zone_prompt(&runner),
        (P1, EITHER.map(String::from).to_vec())
    );
    choose_zones(&mut runner, &mut events, "Search graveyard");
    done(&runner);
}
