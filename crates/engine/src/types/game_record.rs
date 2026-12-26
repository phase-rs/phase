//! Who left the game, when and why, and how each finished game of the match ended.
//!
//! History for the end-of-game screen. No game rule reads it. Written only by
//! `game::game_record`, and public: every viewer receives the same record.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::events::LossReason;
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
