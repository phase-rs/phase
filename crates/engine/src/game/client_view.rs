//! What one viewer may see of a game. `client_view` is the only way to build the types
//! below, so a message that holds them cannot carry an unfiltered game by mistake.
//!
//! The seal stops mistakes, not forgery. It does not cover the browser's `to_js`,
//! `WireState::from_game_state`, decoding a state that carries `viewer_projection`,
//! `ClientState::into_projected_state`, or TypeScript.

use std::ops::Deref;

use serde::{Deserialize, Deserializer, Serialize};

use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::interaction::ViewerInteraction;
use crate::types::log::{GameLogEntry, LogSegment, LogVisibility};
use crate::types::player::PlayerId;

use super::derived_views::{derive_filtered_views, DerivedViews};
use super::interaction::derive_viewer_interaction;
use super::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer,
    filter_state_for_viewer_with_hand_disclosure, HandDisclosure, HIDDEN_CARD_NAME,
};

/// The seat id a message to an unseated audience carries. The state codec keys its
/// baseline on `viewer_projection`, so a spectator's view needs one.
pub const UNSEATED_VIEWER: PlayerId = PlayerId(u8::MAX);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    Spectator,
    Seat(PlayerId, HandDisclosure),
}

impl Viewer {
    /// A seat at the table, under the rules of the game.
    pub fn seat(player: PlayerId) -> Self {
        Self::Seat(player, HandDisclosure::Rules)
    }

    /// The id for APIs that take one.
    pub fn player_id(self) -> PlayerId {
        self.seated().unwrap_or(UNSEATED_VIEWER)
    }

    /// The seat, or `None` for the unseated audience.
    pub fn seated(self) -> Option<PlayerId> {
        match self {
            Self::Spectator => None,
            Self::Seat(player, _) => Some(player),
        }
    }
}

/// A state only [`client_view`] produces. Boxed: inline, `GameState` makes every message
/// that holds it about 20 KB, which overflows thread stacks in unoptimized builds.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct ClientState(Box<GameState>);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientEvents(Vec<GameEvent>);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientLog(Vec<GameLogEntry>);

/// One viewer's state, events and log, all projected from the same authoritative state.
#[derive(Debug, Clone)]
pub struct ClientView {
    viewer: Viewer,
    state: ClientState,
    events: ClientEvents,
    log: ClientLog,
}

/// CR 400.2 + CR 402.3: everything `viewer` may see of `state`, and of the events and log
/// entries that led to it. The one route from an authoritative game to a client.
pub fn client_view(
    state: &GameState,
    events: &[GameEvent],
    log: &[GameLogEntry],
    viewer: Viewer,
) -> ClientView {
    let projected = match viewer {
        Viewer::Seat(player, disclosure) => {
            filter_state_for_viewer_with_hand_disclosure(state, player, disclosure)
        }
        Viewer::Spectator => {
            let mut projected = filter_state_for_unseated_viewer(state);
            projected.viewer_projection = Some(UNSEATED_VIEWER);
            projected
        }
    };
    let log = log_entries_for_viewer(log, &projected);
    ClientView {
        viewer,
        state: ClientState(Box::new(projected)),
        events: ClientEvents(filter_events_for_viewer(events, state, viewer.player_id())),
        log: ClientLog(log),
    }
}

/// CR 400.2: a log entry marked as holding hidden information keeps only the card names
/// the projection shows. A public entry passes unchanged: a bounced card was named in
/// public, though the viewer may not see it now.
fn log_entries_for_viewer(log: &[GameLogEntry], projected: &GameState) -> Vec<GameLogEntry> {
    log.iter()
        .cloned()
        .map(|mut entry| {
            if entry.presentation.visibility == LogVisibility::HiddenInformation {
                for segment in &mut entry.segments {
                    if let LogSegment::CardName { name, object_id } = segment {
                        let visible = projected
                            .objects
                            .get(object_id)
                            .is_some_and(|object| object.display_visible_to_viewer);
                        if !visible {
                            *name = HIDDEN_CARD_NAME.to_string();
                        }
                    }
                }
                entry.token_image_ref = None;
            }
            entry
        })
        .collect()
}

impl ClientView {
    pub fn viewer(&self) -> Viewer {
        self.viewer
    }

    pub fn state(&self) -> &ClientState {
        &self.state
    }

    pub fn events(&self) -> &ClientEvents {
        &self.events
    }

    pub fn log(&self) -> &ClientLog {
        &self.log
    }

    /// What this viewer may do now. `authoritative` is the state this view was built from.
    pub fn interaction(&self, authoritative: &GameState) -> ViewerInteraction {
        derive_viewer_interaction(authoritative, &self.state, self.viewer.player_id())
    }

    /// The display fields for this viewer. `authoritative` is the state this view was built
    /// from.
    pub fn derived(&self, authoritative: &GameState) -> DerivedViews {
        derive_filtered_views(authoritative, &self.state, self.viewer.seated())
    }

    /// The parts a message holds. Call `interaction` and `derived` first.
    pub fn into_parts(self) -> (ClientState, ClientEvents, ClientLog) {
        (self.state, self.events, self.log)
    }
}

impl ClientState {
    /// The projected state as a plain value, for a consumer that rewrites its display
    /// copy. It cannot be turned back into a `ClientState`.
    pub fn into_projected_state(self) -> GameState {
        *self.0
    }

    /// Builds the type from a raw state. Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(state: GameState) -> Self {
        Self(Box::new(state))
    }

    /// Edits the inner state. Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests_mut(&mut self) -> &mut GameState {
        &mut self.0
    }
}

impl ClientEvents {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(events: Vec<GameEvent>) -> Self {
        Self(events)
    }
}

impl ClientLog {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// For `skip_serializing_if`, which needs a path on this type.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(entries: Vec<GameLogEntry>) -> Self {
        Self(entries)
    }
}

impl Deref for ClientState {
    type Target = GameState;
    fn deref(&self) -> &GameState {
        &self.0
    }
}

impl Deref for ClientEvents {
    type Target = [GameEvent];
    fn deref(&self) -> &[GameEvent] {
        &self.0
    }
}

impl Deref for ClientLog {
    type Target = [GameLogEntry];
    fn deref(&self) -> &[GameLogEntry] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ClientState {
    /// Unfiltered JSON never carries `viewer_projection`, so it does not decode.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state = Box::<GameState>::deserialize(deserializer)?;
        if state.viewer_projection.is_none() {
            return Err(serde::de::Error::custom(
                "a client state must be a viewer projection",
            ));
        }
        Ok(Self(state))
    }
}
