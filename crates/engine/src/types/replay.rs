use serde::{Deserialize, Serialize};

use super::actions::{GameAction, ResolveAllScope};
use super::events::{GameEvent, LibraryPileDisclosure};
use super::format::FormatConfig;
use super::match_config::MatchConfig;
use super::player::PlayerId;
use crate::game::deck_loading::{AcceptedLimitedRegistration, DeckList};

/// Version 3 adds atomic Resolve All boundaries and verified AI pass markers.
/// Version 2 recordings remain readable because they contain neither feature.
/// Version 4 records the CR 103.1 game-one choice as an ordinary
/// `ChooseStartingPlayer` action; versions 2 and 3 predate it, and their
/// contest winner took the first turn.
/// Version 5 gives the active player priority between the first-strike and the
/// regular combat damage step even with an empty stack (CR 510.3 + CR 510.4).
/// Versions 2 through 4 recorded such a combat, when the first step left the
/// stack empty, as one action that dealt both steps; `ReplayPlayer` rejects a pre-5 recording that reaches that window
/// (see `COMBAT_DAMAGE_WINDOW_FORMAT_VERSION`) instead of replaying it into a
/// different combat state.
/// Version 6 selects sticker sheets after companions and uses the game RNG
/// to sample constructed registrations. It also rebuilds registered Attraction
/// and Contraption decks when starting the next game of a match.
/// Version 7 preserves the remainder in fresh fixed-team starting-life deals.
/// Versions 2–6 reconstruct the floor shares their writers actually dealt.
/// Version 8 makes `PriorityPassingMode::AutoPass` pass over new opposing stack
/// objects. Versions 2–7 stopped there, so `ReplayPlayer` rejects an older
/// recording that selects Auto-pass instead of replaying it into other windows.
/// Version 9 records the seat named by an interaction or ordinary AI priority
/// pass. Older untyped passes are rejected when they could replay with different
/// attribution. Verified AI passes already carried their owner.
/// Version 10 preserves the exact seat registrations used to load Limited decks.
/// Version 11 ends Auto-pass when its owner's next turn begins, and resumes the
/// beginning-of-game queue when the player an opening-hand exile choice waits on
/// concedes (CR 103.6 + CR 103.8). Versions 2–10 did neither, so `ReplayPlayer`
/// rejects an older recording that selects Auto-pass, or that holds such a
/// concession while the game continues; a concession that ends the game replays
/// as before (CR 104.1). A concession at the opt-in prompt is not covered.
/// Version 12 publishes an explore only once it completes: a nonland explore
/// after its revealed card's disposition settles, including after a CR 616.1
/// replacement choice (CR 701.44b); with the explorer's snapshot, its last known
/// information if it left (CR 701.44c); and a replaced explore triggers nothing
/// (CR 603.2g). It also collects the observers of a replacement answer that
/// settles a batch and pauses again, and completes an explore whose chooser
/// leaves the game (CR 608.2m). Replay format 12 records these explore
/// semantics; ReplayPlayer rejects a format 2–11 recording at the first step
/// where they can diverge: while an explore trigger observer is present, a step
/// with a replaced explore or an explore-kind unless-payment record, a departed
/// or changed explorer, a nonland reveal, or any explore with a
/// revealed-card-qualified observer (Nicanzil, Current Conductor); a replacement
/// answer that settles a batch, pauses again and queues triggers; a departure
/// that removes an open explore prompt's chooser while the game continues; or
/// an explore whose counter waits on a replacement order choice (CR 616.1) (see
/// `EXPLORE_COMPLETION_FORMAT_VERSION`).
/// Version 13 distinguishes face-only coin flips from called wins and losses
/// (CR 705.2). An earlier recording is rejected when it settles a face-only flip.
/// Version 14 lets an ability that came from another card use that card's
/// spellbook and "To solve" condition (CR 707.2a), and lets a solve ability do
/// nothing to a permanent that left and came back (CR 400.7). Older recordings
/// replay with the rules they were made with (see `CopiedCardData`).
/// Version 15 lets a level ability do nothing to a permanent that left and came back (CR 400.7), and keeps the own face of a card that lies face down in a merged permanent
/// (CR 708.9 + CR 731.2f). Older recordings replay with the rules they were made with (see
/// `CardIdentityRules`).
/// Version 16 installs an equip from a token's own text once (CR 111.3, CR
/// 113.2c). Recordings from format 5 on (v0.127.0, when layer 6 began comparing
/// only granted abilities) also granted it again through the token's own
/// static, as a later, granted instance. Formats 2–4 deduplicated against the
/// whole list, which may have collapsed it; the reader cannot tell, so it
/// treats them the same. Version 16 also reads "… are Equipment in addition to
/// their other types and have … equip {N}" grants that older builds dropped or
/// read twice, and gives Covert Sunglasses its equip. `ReplayPlayer` rejects a
/// format 2–15 recording at an activation, or a mana ability selection, on a
/// token, or on an object under a copy or merge effect (CR 707.2, CR 702.140e),
/// whose copiable abilities include an equip: at or after its first equip
/// ability, except at that equip when no ability follows it, and at every
/// index once its own abilities were removed. It also rejects one at or after
/// an object's first granted equip while an "are Equipment … and equip" grant is
/// in play, or when that equip may have been gained with another permanent's
/// activated abilities (see `EQUIP_NUMBERING_FORMAT_VERSION`). Other abilities
/// replay as before.
/// Version 17 flips every coin of one instruction before a player keeps any
/// (Krark's Thumb ruling, 2019-01-25: "You will know the results of all simultaneous
/// flips before choosing which to ignore"), so one action answers for all of them;
/// publishes those results together, ahead of the branches; finishes the run after a
/// branch that pauses; and creates the tokens, or puts the counters, of all won flips in
/// one event (Mirror March ruling, 2019-01-25: "All of the tokens enter the battlefield at
/// the same time"). Earlier formats did all four one flip at a time. `ReplayPlayer` rejects
/// such a recording at the first step with a keep choice over several flips, a paused
/// branch above flips or rewards still owed, a run of several flips that followed a
/// branch, a flip-until-you-lose run that created tokens or put counters for its wins,
/// a concession that leaves the game going while a run is parked, or an action that made
/// several flips, or finished a parked run, and also passed into a new turn. Version 17
/// also finishes a surviving player's draws when another player leaves the game at a choice inside
/// a substitute for one of them (Notion Thief, then Abundance; CR 800.4a), where earlier
/// formats dropped them; an older recording is rejected at such a departure unless it ends
/// the game. Every other recording replays: within a turn, a single flip, several flips
/// with no branch to follow, and any other flip-until-you-lose run are unchanged.
/// Version 18 reads "that many" after a lone "choose a number" as the chosen number
/// (CR 608.2c), and counts the flips of a finished run for the instructions after it
/// (Yusri, Fortune's Flame). Earlier formats read another amount; `ReplayPlayer` rejects
/// such a recording at the answer to that number choice.
/// Version 19 removes an old object's effects from the stored face as well as from the face
/// that is up when a permanent leaves the battlefield, and the can't-untap lock also when
/// control of its source is lost (CR 400.7, CR 611.2b). The engine restores the
/// destination-zone characteristics before it sweeps the departing object's effects. That can
/// move the old battlefield face into storage before the sweep, so an effect put on it, such as
/// the can't-untap lock or the exile clause, came back when the next object turned that face
/// over. CR 712.6a and CR 710.4 describe the card after departure. Earlier formats kept it; they replay with the rules they were made with
/// (see `StoredFaceCleanupRules`).
/// Version 20 keeps a player whose loss is due in the game until the resolving spell or
/// ability is done (CR 704.3, CR 704.4), so they make the rest of its choices (Torment of
/// Hailfire). Earlier formats removed a player at 0 or less life as soon as a resolution
/// asked them for a choice; `ReplayPlayer` rejects such a recording at that choice.
/// Version 21 gives a spell the target player its leading "if target player has exactly N life"
/// names, and checks that life total as the spell resolves (CR 601.2c, CR 608.2c; Hidetsugu's
/// Second Rite). Earlier formats cast such a spell without a target, and it dealt its damage to
/// its caster at any life total. `ReplayPlayer` rejects such a recording at the step that casts
/// the spell, or stops at a prompt while it is being cast. While no player is a legal target
/// the spell can no longer be cast. A step in which an older recording cast it (Sunforger), was
/// offered it, or stopped for a player who could cast it is rejected too. Version 21 also
/// creates the copy of an exiled card that the next instruction casts ("you may copy the exiled
/// card. If you do, you may cast the copy", Spellbinder, Isochron Scepter), and those of "copy
/// each card exiled with …" (Arcane Bombardment), in exile (CR 707.12). Earlier formats put
/// that copy onto the stack first, and left it there if it wasn't cast. `ReplayPlayer` rejects
/// such a recording at the step that makes the copy, or in which Arcane Bombardment has no card
/// to copy; one that declines the copy, or never gets there, replays. Version 21 also finishes
/// a resolution before anyone gets priority when a spell cast during it divides its effect
/// (CR 608.2g, CR 601.2d), and `ReplayPlayer` rejects an older recording at that division,
/// unless the cast goes back to the offer it came from (Invoke Calamity). Version 21 also ends
/// the casting of copies for a player who has left the game (CR 800.4b, CR 800.4d);
/// `ReplayPlayer` rejects an older recording at such a concession, or at the step that offered
/// them a copy later (Wildfire Devils).
/// Version 22 lets a Case's "Solved" triggered ability trigger only while the Case is solved
/// (CR 702.169c; Case of the Crimson Pulse). Earlier formats let it trigger from the moment the
/// Case entered; they replay with the rules they were made with (see `SolvedTriggerRules`).
/// Version 23 applies stack-exit exile through replacement ordering and
/// treats Hinder's unsupported redirect as a parse gap. `ReplayPlayer` rejects
/// earlier recordings at new stack-exit choices and affected moves, and
/// conservatively rejects casts from another player's graveyard or library.
/// Version 24 takes the cards of a player who leaves out of the game (CR 800.4a, CR 400.11).
/// Earlier formats kept them in exile, so they replay with the rules they were made with
/// (see `DepartedOwnedObjectsRules`). The copies that another player may still cast of them
/// (Flawless Forgery, Mnemonic Deluge) are made as their owner leaves (CR 707.12), so they and
/// every later object have other ids, and the remaining copies of one card are offered together.
/// `ReplayPlayer` rejects an older recording at such a departure unless it ends the game.
pub const REPLAY_FORMAT_VERSION: u32 = DEPARTED_OWNED_OBJECTS_FORMAT_VERSION;

/// First format version in which a leaving player's owned objects leave the game rather than
/// staying in exile (CR 800.4a, CR 400.11).
pub const DEPARTED_OWNED_OBJECTS_FORMAT_VERSION: u32 = 24;

/// First format version in which the copies still owed of a leaving player's cards are made
/// before those cards leave the game.
pub const DEPARTED_CARD_COPY_FORMAT_VERSION: u32 = DEPARTED_OWNED_OBJECTS_FORMAT_VERSION;

/// First format version with stack-exit exile handled by replacement ordering.
pub const STACK_EXIT_EXILE_FORMAT_VERSION: u32 = 23;

/// First format version in which a "Solved" triggered ability needs its Case to be solved.
pub const SOLVED_TRIGGER_FORMAT_VERSION: u32 = 22;

/// First format version in which "if target player has exactly N life" targets that player.
pub const TARGET_LIFE_CHECK_FORMAT_VERSION: u32 = 21;

/// First format version in which the copy of an exiled card is made in exile, not on the stack,
/// and a division during a resolution no longer gives priority. All changes of version 21 share
/// the number.
pub const EXILE_CARD_COPY_FORMAT_VERSION: u32 = TARGET_LIFE_CHECK_FORMAT_VERSION;

/// First format version in which a player whose loss is due still makes the choices of the
/// spell or ability that is resolving.
pub const RESOLUTION_LOSS_TIMING_FORMAT_VERSION: u32 = 20;

/// First format version whose departure clean-up also removes an effect from the stored face
/// of a permanent that leaves the battlefield.
pub const STORED_FACE_CLEANUP_FORMAT_VERSION: u32 = 19;

/// First format version in which "that many" after a lone number choice is that number.
pub const CHOSEN_NUMBER_COUNT_FORMAT_VERSION: u32 = 18;

/// First format version whose multi-coin instructions flip every coin at once.
pub const SIMULTANEOUS_FLIP_FORMAT_VERSION: u32 = 17;

/// First format version whose equip abilities are numbered as this engine
/// numbers them: a token's equip from its own text is one ability instance,
/// and an "are Equipment … and have … equip {N}" grant installs each equip once
/// (CR 111.3, CR 113.2c, CR 702.6a).
pub const EQUIP_NUMBERING_FORMAT_VERSION: u32 = 16;

/// First format version in which a returned permanent is a new object to a level ability,
/// and a face-down component keeps its own face.
pub const CARD_IDENTITY_FORMAT_VERSION: u32 = 15;

/// First format version in which a copied or granted ability brings its card's
/// spellbook and "To solve" condition.
pub const COPIED_CARD_DATA_FORMAT_VERSION: u32 = 14;

/// First format version recorded with face-only coin-flip semantics.
pub const FACE_ONLY_COIN_FORMAT_VERSION: u32 = 13;

/// Last format version whose recordings can hold a Resolve All that asked every player for consent.
/// Its engines followed the last answer in three ways: v0.64.0 and v0.65.0 waited for the app to
/// resolve the stack, and later ones resolved it at once; a refusal passed priority for the requester,
/// or didn't. `ReplayPlayer` replays such a recording up to that answer and rejects it there.
pub const SHARED_RESOLVE_ALL_LAST_FORMAT_VERSION: u32 = 3;

/// First format version that records the named owner of a priority pass.
pub const OWNED_PRIORITY_PASS_FORMAT_VERSION: u32 = 9;

/// First format version with Auto-pass ending at its owner's next turn, and with
/// the beginning-of-game queue resumed after its chooser concedes.
pub const AUTO_PASS_EXPIRY_FORMAT_VERSION: u32 = 11;

/// First format version with explore completion publication (CR 701.44b, CR 701.44c, CR 603.2g).
pub const EXPLORE_COMPLETION_FORMAT_VERSION: u32 = 12;

pub const STICKER_SELECTION_FORMAT_VERSION: u32 = 6;

/// First version that loads registered Attraction and Contraption decks again
/// when starting the next game of a match.
pub const SUPPLEMENTARY_DECK_RESTART_FORMAT_VERSION: u32 = 6;

pub const EXACT_TEAM_DEAL_VERSION: u32 = 7;

/// First format version recorded with the CR 510.3 priority window between the
/// two combat damage steps of a first-strike or double-strike combat.
pub const COMBAT_DAMAGE_WINDOW_FORMAT_VERSION: u32 = 5;

/// Everything needed to reconstruct a game's starting state, deterministically,
/// from scratch. Mirrors the inputs `initialize_game` already accepts at the
/// WASM boundary — a replay's header is just those inputs captured at game
/// start instead of thrown away.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayHeader {
    /// Decoded with the values its game was recorded under, so reconstruction replays those rules.
    #[serde(deserialize_with = "FormatConfig::deserialize_recorded")]
    pub format_config: FormatConfig,
    pub match_config: MatchConfig,
    pub player_count: u8,
    /// CR 103.1: `Some(0)` / `Some(1)` for an explicit starting player,
    /// `None` for the engine's own d20 contest (the chooser's answer is then a
    /// recorded action, from version 4).
    pub first_player: Option<u8>,
    pub seed: u64,
    /// `None` when the game was started with empty libraries (no deck data
    /// supplied), mirroring `initialize_game`'s `deck_data: null` path.
    pub deck_data: Option<DeckList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_registrations: Option<Vec<Option<AcceptedLimitedRegistration>>>,
}

/// One submitted-and-accepted action, in submission order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedAction {
    /// Position of this action within the recording — equal to its index in
    /// `ReplayLog::actions`. Carried explicitly (rather than relying solely on
    /// vector position) so a recording can be sliced/filtered without losing
    /// the ability to report "this was action #N" to a human.
    pub seq: u32,
    pub actor: PlayerId,
    #[serde(deserialize_with = "deserialize_recorded_action")]
    pub action: GameAction,
    /// Distinguishes a bare submission from a named pass or a verified AI
    /// pass that carries stack continuation authority. Missing means the
    /// ordinary-action spelling.
    #[serde(default, skip_serializing_if = "RecordedActionKind::is_submitted")]
    pub kind: RecordedActionKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pile_disclosures: Vec<LibraryPileDisclosure>,
}

/// Decodes a recorded action with the meaning it had when it was recorded. Before
/// [`ResolveAllScope`] existed, `BeginResolveAll` asked every player for consent, so a recording that
/// names no scope means [`ResolveAllScope::Shared`]. A live submission without one gets the weaker
/// [`ResolveAllScope::Own`].
fn deserialize_recorded_action<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<GameAction, D::Error> {
    use serde::de::Error;

    let mut recorded = serde_json::Value::deserialize(deserializer)?;
    if recorded.get("type").and_then(serde_json::Value::as_str) == Some("BeginResolveAll") {
        if let Some(data) = recorded
            .get_mut("data")
            .and_then(serde_json::Value::as_object_mut)
        {
            if !data.contains_key("scope") {
                let scope =
                    serde_json::to_value(ResolveAllScope::Shared).map_err(D::Error::custom)?;
                data.insert("scope".to_string(), scope);
            }
        }
    }
    GameAction::deserialize(recorded).map_err(D::Error::custom)
}

impl RecordedAction {
    /// A viewer-facing history entry. The authoritative action retained for
    /// deterministic reconstruction is projected with its emission-time stamp.
    pub fn for_viewer(&self, viewer: Option<PlayerId>) -> Self {
        let mut entry = self.clone();
        for disclosure in &mut entry.pile_disclosures {
            *disclosure = disclosure.for_viewer(viewer);
            disclosure.project_action(&mut entry.action);
        }
        entry
    }
}

/// Replay-time authority for a successfully recorded action. Keeping the AI
/// marker typed prevents playback from silently downgrading a verified pass to
/// a raw `PassPriority`, which would reproduce the visible move but lose the
/// stack-local continuation behavior that followed it live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RecordedActionKind {
    #[default]
    Submitted,
    VerifiedAiPriorityPass {
        semantic_owner: PlayerId,
    },
    /// An interaction slot or AI proposal named this seat. Playback re-enters
    /// `apply_interaction` with that owner (CR 724.5 + CR 805.5b).
    OwnedPriorityPass {
        semantic_owner: PlayerId,
    },
}

impl RecordedActionKind {
    fn is_submitted(kind: &Self) -> bool {
        matches!(kind, Self::Submitted)
    }
}

/// One engine-owned Resolve All burst, anchored after the preceding submitted
/// action. Resolve All has no `GameAction` because its Ready latch is consumed
/// by the transport; replay therefore carries the whole burst as one atomic
/// boundary rather than manufacturing individual priority passes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedResolveAll {
    /// Number of ordinary actions already applied when this burst began.
    pub after_action_count: u32,
    pub requester: PlayerId,
}

/// A complete, deterministic recording of a game: the inputs needed to
/// reconstruct its starting state, plus every action that was submitted and
/// accepted afterward. Replaying `actions` against the state produced by
/// `header` reproduces the original game turn-for-turn — see
/// `crate::game::replay`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayLog {
    /// Replay schema version. `None` represents a legacy recording that
    /// predates explicit versioning and is rejected before reconstruction.
    #[serde(default)]
    pub format_version: Option<u32>,
    pub header: ReplayHeader,
    pub actions: Vec<RecordedAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolve_all_boundaries: Vec<RecordedResolveAll>,
}

impl ReplayLog {
    pub fn new(header: ReplayHeader) -> Self {
        Self {
            format_version: Some(REPLAY_FORMAT_VERSION),
            header,
            actions: Vec::new(),
            resolve_all_boundaries: Vec::new(),
        }
    }

    /// Append a successfully-applied action to the recording. Callers must
    /// only record actions after `apply` returned `Ok` — a rejected action
    /// never touched game state and replaying it would desync reconstruction.
    pub fn push_action(&mut self, actor: PlayerId, action: GameAction) {
        self.push_action_with_events(actor, action, &[]);
    }

    pub fn push_action_with_events(
        &mut self,
        actor: PlayerId,
        action: GameAction,
        events: &[GameEvent],
    ) {
        self.push_recorded_action(actor, action, RecordedActionKind::Submitted, events);
    }

    fn push_recorded_action(
        &mut self,
        actor: PlayerId,
        action: GameAction,
        kind: RecordedActionKind,
        events: &[GameEvent],
    ) {
        let seq = self.actions.len() as u32;
        let pile_disclosures = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LibraryPileDisclosed(disclosure) => Some(disclosure.as_ref().clone()),
                _ => None,
            })
            .collect();
        self.actions.push(RecordedAction {
            seq,
            actor,
            action,
            kind,
            pile_disclosures,
        });
    }

    /// Record the AI-only application seam rather than merely its visible
    /// `PassPriority` payload. Playback re-enters the same seam and reissues
    /// the current decision contract, preserving session/private-state and
    /// revision behavior exactly.
    pub fn push_verified_ai_priority_pass(&mut self, actor: PlayerId, semantic_owner: PlayerId) {
        self.push_verified_ai_priority_pass_with_events(actor, semantic_owner, &[]);
    }

    pub fn push_verified_ai_priority_pass_with_events(
        &mut self,
        actor: PlayerId,
        semantic_owner: PlayerId,
        events: &[GameEvent],
    ) {
        self.push_recorded_action(
            actor,
            GameAction::PassPriority,
            RecordedActionKind::VerifiedAiPriorityPass { semantic_owner },
            events,
        );
    }

    /// Records a named pass without the verified-AI stack continuation.
    pub fn push_owned_priority_pass(&mut self, actor: PlayerId, semantic_owner: PlayerId) {
        self.push_owned_priority_pass_with_events(actor, semantic_owner, &[]);
    }

    pub fn push_owned_priority_pass_with_events(
        &mut self,
        actor: PlayerId,
        semantic_owner: PlayerId,
        events: &[GameEvent],
    ) {
        self.push_recorded_action(
            actor,
            GameAction::PassPriority,
            RecordedActionKind::OwnedPriorityPass { semantic_owner },
            events,
        );
    }

    /// Records the transport-owned consumption of an already-ready Resolve All
    /// latch. Playback runs the same engine consumer after this many ordinary
    /// actions, preserving automatic follow-up without replaying its internal
    /// passes as independent user actions.
    pub fn push_resolve_all_boundary(&mut self, requester: PlayerId) {
        self.resolve_all_boundaries.push(RecordedResolveAll {
            after_action_count: self.actions.len() as u32,
            requester,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::format::FormatConfig;
    use crate::types::match_config::MatchConfig;

    fn header() -> ReplayHeader {
        ReplayHeader {
            accepted_registrations: None,
            format_config: FormatConfig::standard(),
            match_config: MatchConfig::default(),
            player_count: 2,
            first_player: Some(0),
            seed: 1,
            deck_data: None,
        }
    }

    #[test]
    fn verified_ai_pass_uses_a_typed_replay_marker() {
        let mut log = ReplayLog::new(header());
        log.push_verified_ai_priority_pass(PlayerId(1), PlayerId(0));

        assert!(matches!(
            log.actions[0].kind,
            RecordedActionKind::VerifiedAiPriorityPass {
                semantic_owner: PlayerId(0)
            }
        ));
        let json = serde_json::to_string(&log).expect("replay serializes");
        assert!(json.contains("VerifiedAiPriorityPass"));
        let restored: ReplayLog = serde_json::from_str(&json).expect("replay deserializes");
        assert!(matches!(
            restored.actions[0].kind,
            RecordedActionKind::VerifiedAiPriorityPass {
                semantic_owner: PlayerId(0)
            }
        ));
    }

    #[test]
    fn owned_pass_round_trips_and_bare_pass_omits_kind() {
        let mut log = ReplayLog::new(header());
        log.push_owned_priority_pass(PlayerId(0), PlayerId(1));
        log.push_action(PlayerId(0), GameAction::PassPriority);

        let json = serde_json::to_value(&log).expect("replay serializes");
        assert_eq!(json["actions"][0]["kind"]["type"], "OwnedPriorityPass");
        assert!(json["actions"][1].get("kind").is_none());
        let restored: ReplayLog = serde_json::from_value(json).expect("replay deserializes");
        assert_eq!(
            restored.actions[0].kind,
            RecordedActionKind::OwnedPriorityPass {
                semantic_owner: PlayerId(1),
            }
        );
        assert_eq!(restored.actions[1].kind, RecordedActionKind::Submitted);
    }
}
