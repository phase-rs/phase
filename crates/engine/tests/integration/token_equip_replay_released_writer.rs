//! Replays recorded by the released v0.148.0 writer (replay format version
//! 12), read through the production loader `ReplayPlayer::load` and seeked
//! across the equip-numbering change that replay format version 16 records.
//!
//! Cards (verbatim Oracle text):
//!
//! - **U.S.Agent, John Walker**: "When U.S.Agent enters, create a colorless
//!   Equipment artifact token named Sturdy Shield with "Equipped creature gets
//!   +1/+2" and equip {2}. Attach it to U.S.Agent."
//! - **The Covert Blue Mage**: "… When The Covert Blue Mage enters, create a
//!   colorless Equipment artifact token named Covert Sunglasses. It has
//!   "Equipped creature can't be blocked" and equip {2}{W/U}."
//! - **Puresteel Paladin**: "Whenever an Equipment you control enters, you may
//!   draw a card." / "Metalcraft — Equipment you control have equip {0} as long
//!   as you control three or more artifacts."
//! - **Armed with Proof**: "When this enchantment enters, investigate twice. …"
//!   / "Clues you control are Equipment in addition to their other types and
//!   have "Equipped creature gets +2/+0" and equip {2}."
//! - **Bonesplitter**: "Equipped creature gets +2/+0." / "Equip {1}"
//! - **Sol Ring**: "{T}: Add {C}{C}." **Ornithopter**: "Flying".
//! - **Ensoul Artifact**: "Enchant artifact" / "Enchanted artifact is a creature
//!   with base power and toughness 5/5 in addition to its other types."
//! - **Parcelbeast**: "Mutate {G}{U}" / "{1}, {T}: Look at the top card of your
//!   library. If it's a land card, you may put it onto the battlefield. If you
//!   don't put the card onto the battlefield, put it into your hand."
//! - **Quicksilver Elemental**: "{U}: This creature gains all activated
//!   abilities of target creature until end of turn. …" / "You may spend blue
//!   mana as though it were mana of any color to pay the activation costs of
//!   this creature's abilities."
//!
//! A replay stores an activation as `(source, ability index)`. v0.148.0 gave a
//! token's own equip (Sturdy Shield's {2}) a second, granted instance through
//! the token's own static, so the Shield's list under Puresteel Paladin was
//! `[{2}, {2}, {0}]`; this engine lists `[{2}, {0}]` (CR 111.3 + CR 113.2c).
//! v0.148.0 also gave Covert Sunglasses no equip of its own, and read Armed with
//! Proof's grant without its equip, so a Clue under Puresteel Paladin was
//! `[{2} sacrifice-draw, {0}]` and is now `[{2} sacrifice-draw, {2}, {0}]`. With
//! Parcelbeast merged under animated Sunglasses, the list was `[look]` and is
//! now `[{2}{W/U}, look]` (CR 702.140e). The loader refuses an older recording at
//! an activation whose index could name a different ability, naming replay format
//! version 16, and replays the rest.
//!
//! How the fixtures were produced (full record, including the generator source
//! and its verbatim output, in `tests/fixtures/token_equip_v0_148_v12.provenance`):
//! a clean worktree at tag v0.148.0 (commit
//! 7b2e7baa436d05a26ec6136357613f8d4aea9784) ran a scratch generator registered
//! in `shard_5.rs` as `cargo test -p phase-engine --test integration_5
//! generate_token_equip_v148_fixtures -- --nocapture` (with `FIXTURE_DIR` set).
//! It plays public actions only from v0.148.0's `reconstruct_initial_state`
//! with that tag's integration card database, writes every applied action with
//! `ReplayLog::push_action`, and serializes the log with `serde_json::to_string`.
//! The tested activation is the last `ActivateAbility` in each recording. An
//! earlier one is a Sol Ring tap, or in game F Quicksilver Elemental's own
//! ability; the loader checks each earlier one separately.
//!
//! The merged-token recordings (games D, E and F) have their own record,
//! `tests/fixtures/token_equip_merged_v0_148_v12.provenance`: same writer and
//! method, with v0.148.0's own Parcelbeast record added to that tag's card
//! database, which did not hold the card.
//!
//! The fixtures are plain JSON, so they are not gzipped. Never regenerate them
//! with a newer engine: their value is that the released writer wrote them.

use std::sync::Arc;

use engine::ai_support::legal_actions;
use engine::database::{CardDatabase, ComboTable};
use engine::game::casting::activated_ability_definitions;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::GameRunner;
use engine::types::ability::{AbilityCost, AbilityTag, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayLog, EQUIP_NUMBERING_FORMAT_VERSION, OCTOPUS_GIFT_FORMAT_VERSION,
};

/// Game A: Sturdy Shield's index 1 (v0.148.0's duplicate {2}) targeting
/// Puresteel Paladin, after Sol Ring was tapped for {C}{C}.
const SHIELD_SECOND_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_shield_second_equip.json");
/// Game A: the Shield's index 0 (its own equip {2}).
const SHIELD_FIRST_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_shield_first_equip.json");
/// Game A: the Shield's index 2 (Puresteel Paladin's equip {0} in v0.148.0).
const SHIELD_PURESTEEL_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_shield_puresteel_equip.json");
/// Game A, early ready point (Puresteel Paladin not cast): the Shield's index 0
/// targeting Ornithopter.
const SHIELD_OWN_EQUIP_WITHOUT_GRANTS: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_shield_own_equip_without_grants.json");
/// Game A, early ready point: the Shield's index 1 (v0.148.0's duplicate {2})
/// targeting Ornithopter.
const SHIELD_DUPLICATE_WITHOUT_GRANTS: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_shield_duplicate_without_grants.json");
/// Game B: Covert Sunglasses' index 0, which in v0.148.0 was Puresteel
/// Paladin's equip {0} (the token had no equip of its own then).
const SUNGLASSES_PURESTEEL_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_sunglasses_puresteel_equip.json");
/// Game B: Bonesplitter's index 1 (Puresteel Paladin's equip {0}).
const BONESPLITTER_PURESTEEL_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_bonesplitter_puresteel_equip.json");
/// Game C: a Clue's index 1 (Puresteel Paladin's equip {0} in v0.148.0).
const CLUE_PURESTEEL_EQUIP: &[u8] =
    include_bytes!("../fixtures/token_equip_v0_148_v12_clue_puresteel_equip.json");
/// Game C: a Clue's index 0 ({2}, sacrifice: draw), after Sol Ring was tapped.
const CLUE_DRAW: &[u8] = include_bytes!("../fixtures/token_equip_v0_148_v12_clue_draw.json");

/// Game D: Parcelbeast merged under animated Covert Sunglasses; index 0, which in
/// v0.148.0 was Parcelbeast's ability (the token had no equip of its own then).
const BEAST_UNDER_SUNGLASSES: &[u8] =
    include_bytes!("../fixtures/token_equip_merged_v0_148_v12_beast_under_sunglasses.json");
/// Game E: Parcelbeast merged over animated Covert Sunglasses; its index 0.
const BEAST_OVER_SUNGLASSES: &[u8] =
    include_bytes!("../fixtures/token_equip_merged_v0_148_v12_beast_over_sunglasses.json");
/// Game F: Quicksilver Elemental gained the activated abilities of game D's
/// merged permanent; the Elemental's index 1, Parcelbeast's ability in v0.148.0.
const ELEMENTAL_GAINS_BEAST: &[u8] =
    include_bytes!("../fixtures/token_equip_merged_v0_148_v12_elemental_gains_beast.json");

/// Saved by the released v0.148.0 writer (`PersistedGameState::capture`) at game
/// A's ready point, right after Sol Ring was tapped. Full record in
/// `tests/fixtures/legacy_saves/v0_148_0.provenance`.
const SHIELD_SAVE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_148_0/sturdy_shield_puresteel_metalcraft_pool_cc.json.gz"
);

/// The replay format the v0.148.0 writer stamped.
const RELEASED_FORMAT: u32 = 12;

const P0: PlayerId = PlayerId(0);
const PALADIN: &str = "Puresteel Paladin";
const SOL_RING: &str = "Sol Ring";
const ORNITHOPTER: &str = "Ornithopter";
const US_AGENT: &str = "U.S.Agent, John Walker";
const SHIELD: &str = "Sturdy Shield";
const SUNGLASSES: &str = "Covert Sunglasses";
const BONESPLITTER: &str = "Bonesplitter";
const COVERT_BLUE_MAGE: &str = "The Covert Blue Mage";
const CLUE: &str = "Clue";
const ARMED_WITH_PROOF: &str = "Armed with Proof";

/// A released recording loaded through the production loader, with its one
/// recorded activation located.
struct Released {
    player: ReplayPlayer,
    /// The seq of the recorded `ActivateAbility`; `seek(act_seq)` is the state
    /// it was recorded against.
    act_seq: u32,
    source: ObjectId,
    ability_index: usize,
}

fn load_released(fixture: &[u8]) -> Released {
    load_released_after(fixture, SOL_RING)
}

/// As `load_released`, for a recording whose earlier activations (index 0) are
/// all of P0's permanent named `earlier_source`.
fn load_released_after(fixture: &[u8], earlier_source: &str) -> Released {
    let log: ReplayLog = serde_json::from_slice(fixture).expect("decode the released recording");
    assert_eq!(
        log.format_version,
        Some(RELEASED_FORMAT),
        "the released writer's format"
    );
    let activations: Vec<(u32, ObjectId, usize)> = log
        .actions
        .iter()
        .filter_map(|recorded| match recorded.action {
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } => Some((recorded.seq, source_id, ability_index)),
            _ => None,
        })
        .collect();
    // v0.148.0 records the Sol Ring tap as `ActivateAbility { ability_index: 0 }`, so a
    // branch that taps it first holds two activations; the branch's own is the last.
    let (&(act_seq, source, ability_index), earlier) = activations
        .split_last()
        .expect("the recording holds the branch's activation");
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    let mut player = ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the released recording");
    for &(seq, source, index) in earlier {
        let before = player.seek(seq).expect("the prefix replays");
        assert_eq!(
            (Some(source), index),
            (p0_named(before, earlier_source), 0),
            "the only earlier activations are {earlier_source}'s index 0 (seq {seq})"
        );
    }
    Released {
        player,
        act_seq,
        source,
        ability_index,
    }
}

/// P0's permanent named `name` on the battlefield, if any.
fn p0_named(state: &GameState, name: &str) -> Option<ObjectId> {
    state.battlefield.iter().copied().find(|id| {
        let object = &state.objects[id];
        object.name == name && object.controller == P0
    })
}

fn p0_count(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.name == name && object.controller == P0
        })
        .count()
}

fn p0_pool(state: &GameState) -> usize {
    state.players[P0.0 as usize].mana_pool.total()
}

fn attached_to(state: &GameState, id: ObjectId) -> Option<AttachTarget> {
    state.objects[&id].attached_to
}

/// The recorded activation is rejected with the format-16 compatibility error,
/// at the activation's own seq.
fn assert_refused_at_activation(released: &mut Released) {
    let act_seq = released.act_seq;
    let error = released
        .player
        .seek(act_seq + 1)
        .expect_err("the activation is refused");
    assert!(
        matches!(
            &error,
            ReplayError::Desync { index, message }
                if *index == act_seq
                    && message.contains(&format!(
                        "replay format version {EQUIP_NUMBERING_FORMAT_VERSION}"
                    ))
                    && message.contains("which older formats may have numbered differently")
        ),
        "{error:?}"
    );
}

/// Game A's ready point: Sturdy Shield on U.S.Agent;
/// Puresteel Paladin, Sol Ring and Ornithopter in play (metalcraft); Sol Ring
/// tapped for {C}{C}. Returns the Shield and the Paladin.
fn assert_game_a_ready(released: &mut Released) -> (ObjectId, ObjectId) {
    let act_seq = released.act_seq;
    let source = released.source;
    let state = released
        .player
        .seek(act_seq)
        .unwrap_or_else(|error| panic!("the prefix before seq {act_seq} replays: {error:?}"));
    let shield = p0_named(state, SHIELD).expect("Sturdy Shield is on the battlefield");
    let agent = p0_named(state, US_AGENT).expect("U.S.Agent is on the battlefield");
    let paladin = p0_named(state, PALADIN).expect("Puresteel Paladin is on the battlefield");
    assert!(p0_named(state, SOL_RING).is_some());
    assert!(p0_named(state, ORNITHOPTER).is_some());
    assert_eq!(
        attached_to(state, shield),
        Some(AttachTarget::Object(agent))
    );
    assert_eq!(p0_pool(state), 2, "Sol Ring made {{C}}{{C}}");
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    assert_eq!(source, shield, "the recording activates the Shield");
    (shield, paladin)
}

/// R-F1, the review's sequence (CR 113.2c): the Shield's old index 1 was
/// v0.148.0's duplicate {2}; at this engine it names Puresteel Paladin's {0}.
/// The loader stops with the compatibility error instead of playing a
/// different equip.
#[test]
fn released_v0_148_shield_second_equip_is_refused() {
    let mut released = load_released(SHIELD_SECOND_EQUIP);
    assert_eq!(released.ability_index, 1);
    assert_game_a_ready(&mut released);
    assert_refused_at_activation(&mut released);
}

/// R-F2, accepted over-refusal: while Puresteel Paladin grants the Shield a
/// slot, the Shield's own index 0 is refused too, because without card data it
/// cannot be told apart from Covert Sunglasses' index 0 (R-F4).
#[test]
fn released_v0_148_shield_first_equip_is_refused() {
    let mut released = load_released(SHIELD_FIRST_EQUIP);
    assert_eq!(released.ability_index, 0);
    assert_game_a_ready(&mut released);
    assert_refused_at_activation(&mut released);
}

/// R-F3: the Shield's old index 2 (Puresteel Paladin's {0}) no longer exists;
/// it is refused with the compatibility error, not apply's generic one.
#[test]
fn released_v0_148_shield_puresteel_equip_is_refused() {
    let mut released = load_released(SHIELD_PURESTEEL_EQUIP);
    assert_eq!(released.ability_index, 2);
    assert_game_a_ready(&mut released);
    assert_refused_at_activation(&mut released);
}

/// Game B's ready point: Covert Sunglasses, Bonesplitter, Puresteel Paladin,
/// Sol Ring and Ornithopter are P0's, The Covert Blue Mage is on the
/// battlefield, and nothing has been tapped for mana. Returns the Paladin.
fn assert_game_b_ready(released: &mut Released, source_name: &str) -> ObjectId {
    let act_seq = released.act_seq;
    let source = released.source;
    let state = released
        .player
        .seek(act_seq)
        .unwrap_or_else(|error| panic!("the prefix before seq {act_seq} replays: {error:?}"));
    for name in [SUNGLASSES, BONESPLITTER, SOL_RING, ORNITHOPTER] {
        assert!(p0_named(state, name).is_some(), "{name} is P0's");
    }
    assert!(p0_named(state, COVERT_BLUE_MAGE).is_some());
    let paladin = p0_named(state, PALADIN).expect("Puresteel Paladin is on the battlefield");
    assert_eq!(p0_pool(state), 0);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    assert_eq!(
        Some(source),
        p0_named(state, source_name),
        "the recording activates {source_name}"
    );
    paladin
}

/// R-F4, the parser drift this PR introduces (CR 113.2c + CR 702.6a): in
/// v0.148.0 Covert Sunglasses' index 0 was Puresteel Paladin's {0}; at this
/// engine it names the token's own equip {2}{W/U}. The activation is refused.
#[test]
fn released_v0_148_sunglasses_puresteel_equip_is_refused() {
    let mut released = load_released(SUNGLASSES_PURESTEEL_EQUIP);
    assert_eq!(released.ability_index, 0);
    assert_game_b_ready(&mut released, SUNGLASSES);
    assert_refused_at_activation(&mut released);
}

/// R-F5, must still play (CR 702.6a): a printed Equipment's Puresteel slot
/// keeps its meaning. Same prefix and board as R-F4, so R-F4's refusal comes
/// from the token, not from the board. Bonesplitter ends on Puresteel Paladin
/// (2/2, +2/+0), and equip {0} spent nothing.
#[test]
fn released_v0_148_bonesplitter_puresteel_equip_replays() {
    let mut released = load_released(BONESPLITTER_PURESTEEL_EQUIP);
    assert_eq!(released.ability_index, 1);
    let paladin = assert_game_b_ready(&mut released, BONESPLITTER);
    let bonesplitter = released.source;
    let total = released.player.len();
    let end = released
        .player
        .seek(total)
        .unwrap_or_else(|error| panic!("the whole recording replays: {error:?}"));
    assert_eq!(
        attached_to(end, bonesplitter),
        Some(AttachTarget::Object(paladin))
    );
    let paladin_object = &end.objects[&paladin];
    assert_eq!(paladin_object.power(Reader::Outside), Some(4));
    assert_eq!(paladin_object.toughness(Reader::Outside), Some(2));
    assert_eq!(p0_pool(end), 0, "nothing was added or spent");
}

/// Game A's early ready point: U.S.Agent resolved, Puresteel Paladin not cast,
/// Sturdy Shield on U.S.Agent, Sol Ring tapped for {C}{C}. Returns Ornithopter.
fn assert_game_a_early_ready(released: &mut Released) -> ObjectId {
    let act_seq = released.act_seq;
    let source = released.source;
    let state = released
        .player
        .seek(act_seq)
        .unwrap_or_else(|error| panic!("the prefix before seq {act_seq} replays: {error:?}"));
    let shield = p0_named(state, SHIELD).expect("Sturdy Shield is on the battlefield");
    let agent = p0_named(state, US_AGENT).expect("U.S.Agent is on the battlefield");
    let ornithopter = p0_named(state, ORNITHOPTER).expect("Ornithopter is on the battlefield");
    assert!(p0_named(state, SOL_RING).is_some());
    assert!(
        p0_named(state, PALADIN).is_none(),
        "Puresteel Paladin is not on the battlefield"
    );
    assert_eq!(
        attached_to(state, shield),
        Some(AttachTarget::Object(agent))
    );
    assert_eq!(p0_pool(state), 2, "Sol Ring made {{C}}{{C}}");
    assert!(state.stack.is_empty());
    assert_eq!(source, shield, "the recording activates the Shield");
    ornithopter
}

/// R-F6, must still play (CR 702.6a + CR 701.3b): with nothing granting the
/// Shield an ability, its own index 0 names the same equip in both formats.
/// The Shield moves to Ornithopter and equip {2} spends the pool.
#[test]
fn released_v0_148_shield_own_equip_without_grants_replays() {
    let mut released = load_released(SHIELD_OWN_EQUIP_WITHOUT_GRANTS);
    assert_eq!(released.ability_index, 0);
    let ornithopter = assert_game_a_early_ready(&mut released);
    let shield = released.source;
    let total = released.player.len();
    let end = released
        .player
        .seek(total)
        .unwrap_or_else(|error| panic!("the whole recording replays: {error:?}"));
    assert_eq!(
        attached_to(end, shield),
        Some(AttachTarget::Object(ornithopter))
    );
    assert_eq!(p0_pool(end), 0, "equip {{2}} was paid");
}

/// R-F7 (CR 113.2c): with nothing granting the Shield an ability, its old index
/// 1 was v0.148.0's duplicate {2}, which no longer exists. The activation is
/// refused with the compatibility error.
#[test]
fn released_v0_148_shield_duplicate_without_grants_is_refused() {
    let mut released = load_released(SHIELD_DUPLICATE_WITHOUT_GRANTS);
    assert_eq!(released.ability_index, 1);
    assert_game_a_early_ready(&mut released);
    assert_refused_at_activation(&mut released);
}

/// Game C's ready point: two Clues, Armed with Proof, Sol Ring and Puresteel
/// Paladin are P0's. Returns the Paladin.
fn assert_game_c_ready(released: &mut Released, pool: usize) -> ObjectId {
    let act_seq = released.act_seq;
    let source = released.source;
    let state = released
        .player
        .seek(act_seq)
        .unwrap_or_else(|error| panic!("the prefix before seq {act_seq} replays: {error:?}"));
    assert_eq!(p0_count(state, CLUE), 2, "investigate twice made two Clues");
    assert!(p0_named(state, ARMED_WITH_PROOF).is_some());
    assert!(p0_named(state, SOL_RING).is_some());
    let paladin = p0_named(state, PALADIN).expect("Puresteel Paladin is on the battlefield");
    assert_eq!(p0_pool(state), pool);
    assert!(state.stack.is_empty());
    assert_eq!(
        state.objects[&source].name, CLUE,
        "the recording activates a Clue"
    );
    paladin
}

/// R-F8 (CR 613.7a): with Armed with Proof's grant in play, a Clue's old index
/// 1 (Puresteel Paladin's {0}) now names Armed with Proof's {2}, whose
/// timestamp is earlier. The activation is refused.
#[test]
fn released_v0_148_clue_puresteel_equip_is_refused() {
    let mut released = load_released(CLUE_PURESTEEL_EQUIP);
    assert_eq!(released.ability_index, 1);
    let act_seq = released.act_seq;
    assert_game_c_ready(&mut released, 0);
    let state = released.player.seek(act_seq).expect("the prefix replays");
    let sol_ring = p0_named(state, SOL_RING).expect("Sol Ring is on the battlefield");
    assert!(!state.objects[&sol_ring].tapped, "Sol Ring is untapped");
    assert_refused_at_activation(&mut released);
}

/// R-F9, must still play under the grant: a Clue's index 0 ({2}, sacrifice:
/// draw) sits before every shifted slot. Same board as R-F8, so R-F8's refusal
/// comes from the boundary, not from the board.
#[test]
fn released_v0_148_clue_draw_replays() {
    let mut released = load_released(CLUE_DRAW);
    assert_eq!(released.ability_index, 0);
    let act_seq = released.act_seq;
    assert_game_c_ready(&mut released, 2);
    let hand_before = {
        let state = released.player.seek(act_seq).expect("the prefix replays");
        state.players[P0.0 as usize].hand.len()
    };
    let total = released.player.len();
    let end = released
        .player
        .seek(total)
        .unwrap_or_else(|error| panic!("the whole recording replays: {error:?}"));
    assert_eq!(
        end.players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "the Clue drew a card"
    );
    assert_eq!(p0_count(end, CLUE), 1, "one Clue was sacrificed");
    assert_eq!(p0_pool(end), 0, "{{2}} was paid");
}

/// CR 111.4: an unnamed token is named after its subtypes plus the word "Token". Formats before 25 left
/// the word out, and such a recording replays with the names it was made with. Armed with Proof is cast
/// at action 72 and its two investigates have resolved by action 76.
#[test]
fn an_older_recording_keeps_its_names_for_unnamed_tokens() {
    for (format_version, name) in [
        (OCTOPUS_GIFT_FORMAT_VERSION - 1, "Clue"),
        (OCTOPUS_GIFT_FORMAT_VERSION, "Clue Token"),
    ] {
        let mut log: ReplayLog =
            serde_json::from_slice(CLUE_DRAW).expect("decode the released recording");
        log.format_version = Some(format_version);
        let db = Arc::new(
            CardDatabase::from_integration_fixture().expect("load the integration card database"),
        );
        let mut player = ReplayPlayer::load(log, Some(&db), &ComboTable::default())
            .expect("the production loader accepts the recording");
        let state = player
            .seek(100)
            .unwrap_or_else(|error| panic!("format {format_version} replays: {error:?}"));
        let clues: Vec<&str> = state
            .battlefield
            .iter()
            .map(|id| &state.objects[id])
            .filter(|object| {
                object.is_token && object.card_types.subtypes.iter().any(|s| s == "Clue")
            })
            .map(|object| object.name.as_str())
            .collect();
        assert_eq!(clues, [name; 2], "format {format_version}");
    }
}

/// Each of `source`'s activated abilities at the activation: `true` for an equip
/// (CR 702.6a), `false` for any other.
fn equips_at_activation(released: &mut Released) -> Vec<bool> {
    let act_seq = released.act_seq;
    let source = released.source;
    let state = released
        .player
        .seek(act_seq)
        .unwrap_or_else(|error| panic!("the prefix before seq {act_seq} replays: {error:?}"));
    activated_ability_definitions(state, source)
        .into_iter()
        .map(|(_, ability)| ability.ability_tag == Some(AbilityTag::Equip))
        .collect()
}

/// R-F10, the review's sequence (CR 702.140e): with Parcelbeast merged under
/// Covert Sunglasses, v0.148.0's index 0 was Parcelbeast's ability; at this
/// engine it names the token's own equip, although nothing grants the permanent
/// an ability. The activation is refused.
#[test]
fn released_v0_148_ability_under_covert_sunglasses_is_refused() {
    let mut released = load_released(BEAST_UNDER_SUNGLASSES);
    assert_eq!(released.ability_index, 0);
    assert_eq!(equips_at_activation(&mut released), vec![true, false]);
    let state = released.player.seek(released.act_seq).expect("replays");
    let merged = &state.objects[&released.source];
    assert_eq!(merged.name, SUNGLASSES);
    assert_eq!(merged.merged_components.len(), 2);
    assert_refused_at_activation(&mut released);
}

/// R-F11, must still play (CR 702.140e): with Parcelbeast on top, its ability is
/// index 0 in both formats and the token's equip comes after it. The recording
/// plays to its end and taps the merged permanent.
#[test]
fn released_v0_148_ability_over_covert_sunglasses_replays() {
    let mut released = load_released(BEAST_OVER_SUNGLASSES);
    assert_eq!(released.ability_index, 0);
    assert_eq!(equips_at_activation(&mut released), vec![false, true]);
    let source = released.source;
    let total = released.player.len();
    let end = released
        .player
        .seek(total)
        .unwrap_or_else(|error| panic!("the whole recording replays: {error:?}"));
    assert_eq!(end.objects[&source].name, "Parcelbeast");
    assert!(end.objects[&source].tapped, "Parcelbeast's {{T}} was paid");
    assert!(end.stack.is_empty());
}

/// R-F12 (CR 611.2c + CR 613.1f): Quicksilver Elemental gained the merged
/// permanent's activated abilities, now including the token's equip, so its old
/// index 1 (Parcelbeast's ability) names the equip. The Elemental's own index 0
/// before it plays; index 1 is refused.
#[test]
fn released_v0_148_ability_gained_with_covert_sunglasses_equip_is_refused() {
    let mut released = load_released_after(ELEMENTAL_GAINS_BEAST, "Quicksilver Elemental");
    assert_eq!(released.ability_index, 1);
    assert_eq!(
        equips_at_activation(&mut released),
        vec![false, true, false]
    );
    assert_refused_at_activation(&mut released);
}

/// The generic mana of each of `source`'s activated abilities, in index order.
fn generic_costs(state: &GameState, source: ObjectId) -> Vec<u32> {
    activated_ability_definitions(state, source)
        .into_iter()
        .map(|(_, ability)| match ability.cost {
            Some(AbilityCost::Mana {
                cost:
                    ManaCost::Cost {
                        generic,
                        ref shards,
                    },
            }) if shards.is_empty() => generic,
            other => panic!("the Shield's equips cost generic mana, got {other:?}"),
        })
        .collect()
}

/// V-S1 (CR 113.2c): a v0.148.0 save keeps the numbering it was taken with. A
/// spec token has no printed reference to re-derive, so the restored Shield
/// keeps its saved base equip and the static that granted it again: its list
/// is still `[{2}, {2}, {0}]`, and index 1 still costs {2}.
#[test]
fn released_v0_148_save_keeps_the_shields_second_equip() {
    let saved: PersistedGameState =
        serde_json::from_reader(flate2::read::GzDecoder::new(SHIELD_SAVE))
            .expect("decode the released save");
    let restored = saved
        .into_game_state()
        .unwrap_or_else(|error| panic!("the save restores: {error}"));
    let shield = p0_named(&restored, SHIELD).expect("Sturdy Shield is on the battlefield");
    let paladin = p0_named(&restored, PALADIN).expect("Puresteel Paladin is on the battlefield");
    assert_eq!(generic_costs(&restored, shield), vec![2, 2, 0]);
    assert_eq!(
        p0_pool(&restored),
        2,
        "saved after Sol Ring made {{C}}{{C}}"
    );
    assert!(
        legal_actions(&restored).iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 2, .. } if *source_id == shield
        )),
        "the saved Puresteel slot is offered"
    );

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::ActivateAbility {
            source_id: shield,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the saved second equip is activatable");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(paladin)),
            })
            .expect("choose Puresteel Paladin");
    }
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("finalize the equip payment from the pool");
    }
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        attached_to(runner.state(), shield),
        Some(AttachTarget::Object(paladin))
    );
    assert_eq!(p0_pool(runner.state()), 0, "index 1 cost {{2}}");
}
