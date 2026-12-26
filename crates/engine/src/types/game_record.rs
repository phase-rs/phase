//! Who left the game, when and why, and how each finished game of the match ended.
//!
//! History for the end-of-game screen. No game rule reads it. Written only by
//! `game::game_record`, and public: every viewer receives the same record. Only
//! [`DamageTally`] and [`LossNotes`] are never sent; what they lead to is published in the record.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::card::{PrintedCardRef, TokenArtDescriptor, TokenImageRef};
use super::card_printing::SharedPrinting;
use super::events::LossReason;
use super::identifiers::{ObjectId, ObjectIncarnationRef};
use super::object_data::DisplaySource;
use super::player::PlayerId;

/// The departures of the game on the board and the finished games of its match.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameRecord {
    /// The game on the board: who has left it so far, in order.
    #[serde(default)]
    pub departures: Vec<GameDeparture>,
    /// Finished games of this match, oldest first. A match forfeit adds none.
    #[serde(default)]
    pub finished: Vec<FinishedGame>,
}

/// CR 104.3 + CR 800.4a: the players who left the game at the same moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameDeparture {
    /// The turn it happened on: 1 during the mulligans, `None` until the starting player is known.
    pub turn: Option<u32>,
    pub players: Vec<DepartedPlayer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartedPlayer {
    pub player: PlayerId,
    /// CR 104.3: every reason that applied, as `GameEvent::PlayerLost` reported them.
    pub reasons: BTreeSet<LossReason>,
    /// CR 810.8a: the player left only because a teammate they share life with lost;
    /// `reasons` are then the teammate's.
    pub with_teammate: bool,
    /// The place the player has now that they are out. Absent while a teammate is still
    /// in, because their side can still win (CR 104.2c).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<usize>,
    /// The life total they left with, the team's where it is shared (CR 810.9a). Absent
    /// without a life total and where a loop made it unbounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life: Option<i32>,
    /// CR 903.10a: the commander whose combat damage they lost to. Absent unless it is certain
    /// which one it was, and every player could see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commander: Option<LethalCommander>,
    /// The one card that made them lose. Absent when more than one did, when it is not certain
    /// that one did alone, and when not every player could see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_blow: Option<FinalBlow>,
}

/// CR 704.5a + CR 903.10a: the one source that brought a player from above the limit to a loss
/// since the check before. Teammates who leave together have the same one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalBlow {
    pub card: Arc<ShownCard>,
    /// Who controlled it then.
    pub controller: PlayerId,
    pub cause: BlowCause,
    /// What it did since that check, not the total: for `Damage` the damage it dealt, whatever
    /// life that cost; for `CommanderDamage` only the damage to each player it reached the
    /// limit on, leaving out a teammate still below the limit.
    pub amount: u32,
    /// Who took that amount. Absent when several teammates did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_by: Option<PlayerId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlowCause {
    Damage,
    /// CR 119.3: life lost without damage. No version writes it yet.
    LifeLoss,
    /// CR 704.5c: poison counters. No version writes it yet.
    Poison,
    CommanderDamage,
}

/// A commander as it was when it dealt its last combat damage to the player who lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LethalCommander {
    pub name: String,
    pub controller: PlayerId,
}

/// CR 104.1: the frozen result of one finished game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedGame {
    pub game_number: u8,
    /// CR 104.2c: the whole winning side, including members who left earlier. Empty is a draw.
    pub winners: Vec<PlayerId>,
    /// The turn the game ended on, numbered like [`GameDeparture::turn`].
    pub turn: Option<u32>,
    pub departures: Vec<GameDeparture>,
    /// Best place first, then seat order.
    pub standings: Vec<GameStanding>,
    /// A player is out whose departure was not recorded: the game was saved by a version
    /// without this record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Each player's card with the most damage to opponents, in seat order. A player whose
    /// cards dealt none has no entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_cards: Vec<TopCard>,
    /// The winning side's best card. Absent in a draw, and when none of its cards has an entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline_card: Option<TopCard>,
    /// Whether all of the game's damage was counted. Always written: a version without the count
    /// left it out, so a result that lacks it was not counted.
    #[serde(rename = "damage_partial", default = "DamageCount::not_counted")]
    pub damage_count: DamageCount,
}

/// Whether a count of damage has all the damage of its game. A boolean on the wire, `true` for
/// partial.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum DamageCount {
    #[default]
    Complete,
    /// Some damage was not counted: the game began before this count existed, or the engine
    /// ruled an endless loop won and skipped its repetitions.
    Partial,
}

impl DamageCount {
    fn is_complete(&self) -> bool {
        *self == Self::Complete
    }

    /// The state of a result that says nothing about its count.
    fn not_counted() -> Self {
        Self::Partial
    }
}

impl From<bool> for DamageCount {
    fn from(partial: bool) -> Self {
        if partial {
            Self::Partial
        } else {
            Self::Complete
        }
    }
}

impl From<DamageCount> for bool {
    fn from(count: DamageCount) -> Self {
        count == DamageCount::Partial
    }
}

/// What every player could see of a card at the moment it dealt damage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownCard {
    pub name: String,
    #[serde(default, skip_serializing_if = "is_card_display")]
    pub display_source: DisplaySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printing: Option<SharedPrinting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_image_ref: Option<TokenImageRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_art: Option<TokenArtDescriptor>,
}

fn is_card_display(source: &DisplaySource) -> bool {
    *source == DisplaySource::Card
}

/// The damage all cards of one name dealt to opponents of the player who controlled them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopCard {
    pub player: PlayerId,
    #[serde(flatten)]
    pub card: Arc<ShownCard>,
    pub damage: u32,
}

/// The running count of the game on the board. Never sent to a viewer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DamageTally {
    /// In the order each card first dealt damage.
    #[serde(default)]
    pub cards: Vec<TopCard>,
    #[serde(
        rename = "partial",
        default,
        skip_serializing_if = "DamageCount::is_complete"
    )]
    pub count: DamageCount,
    /// Which commander's last combat damage to which player came from a source every player could
    /// see at that moment. What happens to the commander afterwards doesn't change it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_commander_hits: Vec<SeenCommanderHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenCommanderHit {
    pub commander: ObjectId,
    pub player: PlayerId,
}

/// What has brought each player closer to a loss since the last check for one. Never sent to a
/// viewer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LossNotes {
    #[serde(default)]
    pub notes: Vec<LossNote>,
    /// Each source's name when its first hit entered delivery, including unknown names.
    #[serde(default, with = "first_name_entries")]
    pub first_names: BTreeMap<ObjectIncarnationRef, Option<String>>,
}

// Keep the sequence of source/name records used by saved games, in source order.
mod first_name_entries {
    use super::{BTreeMap, ObjectIncarnationRef};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct FirstName<Name> {
        source: ObjectIncarnationRef,
        name: Option<Name>,
    }

    pub(super) fn serialize<S: Serializer>(
        names: &BTreeMap<ObjectIncarnationRef, Option<String>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(names.iter().map(|(&source, name)| FirstName {
            source,
            name: name.as_deref(),
        }))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<ObjectIncarnationRef, Option<String>>, D::Error> {
        let mut names = BTreeMap::new();
        for FirstName { source, name } in Vec::<FirstName<String>>::deserialize(deserializer)? {
            names.entry(source).or_insert(name);
        }
        Ok(names)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LossNote {
    pub total: LossTotal,
    /// Where the total stood before the first change noted here.
    pub before: TotalBefore,
    pub by: NotedSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TotalBefore {
    Safe,
    /// It already meant a loss, which something held back.
    AtLimit,
}

/// A total a loss is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LossTotal {
    /// A life total, by the first seat that shares it.
    Life(PlayerId),
    /// CR 704.5c / CR 704.6b: a poison total, by the first seat that shares it. No version
    /// writes it yet.
    Poison(PlayerId),
    /// CR 903.10a: the combat damage of one commander to one player.
    Commander {
        player: PlayerId,
        commander: ObjectId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotedSource {
    Alone {
        source: ObjectIncarnationRef,
        controller: PlayerId,
        /// What every player saw of it. Absent if one of its hits was hidden from someone.
        card: Option<Arc<ShownCard>>,
        cause: BlowCause,
        amount: u32,
        /// Absent when several teammates took it.
        taken_by: Option<PlayerId>,
    },
    /// More than one source, or one nobody named.
    SeveralOrUnknown,
}

/// The damage behind a life loss, carried by the proposed loss for [`LossNotes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DamageDealer {
    pub source: ObjectIncarnationRef,
    pub controller: PlayerId,
    /// The damage dealt, before anything changed the life loss.
    pub damage: u32,
}

impl DamageDealer {
    /// `None` without an incarnation: the id may belong to a later object (CR 400.7).
    pub fn new(
        source_id: ObjectId,
        incarnation: Option<u64>,
        controller: PlayerId,
        damage: u32,
    ) -> Option<Self> {
        Some(Self {
            source: ObjectIncarnationRef::of(source_id, incarnation?),
            controller,
            damage,
        })
    }
}

/// One life total's place in a finished game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameStanding {
    /// The seats that share the life total, in seat order.
    pub players: Vec<PlayerId>,
    /// One more than the number of standings that did better, so ties share a place.
    pub place: usize,
    pub won: bool,
    /// The life total when the game ended, or when its last player left. Absent like
    /// [`DepartedPlayer::life`], and when that departure was not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life: Option<i32>,
}
