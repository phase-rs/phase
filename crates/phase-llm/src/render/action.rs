//! Human-readable rendering of an engine [`GameAction`].
//!
//! Written as a generic walk over the action's own serialized payload rather
//! than a match over its ~100 variants. That is deliberate and is the only
//! approach that satisfies "build for the class, not the card": a new
//! `GameAction` variant's shape is described the day it is added. The
//! engine's `#[serde(tag = "type", content = "data")]` representation and its
//! `strum::IntoStaticStr` variant name are the two facts this relies on, and
//! both are structural.
//!
//! Ids are where structure runs out: an object id, a player id, a card id and
//! an amount all serialize as bare numbers. A number is named by the field that
//! carries it, from the explicit lists below (a vote's candidate index through
//! the pending decision), so a new id field whose name is not in them must be
//! added there. The engine's target types — [`TargetRef`], [`AttackTarget`],
//! [`AttachTarget`] and an announcement's [`AnnouncementSubject`] — are instead
//! read back as those types, so their variant, not the field they sit in,
//! decides whether an id is a player's or an object's. A mana-source
//! activation's [`ManaSourceSelection`] is read back the same way and named by
//! the mana it makes, since most of its fields are the engine's matching key
//! for the activation rather than facts about it.
//!
//! Some actions choose by position: an index into the source's abilities, or
//! an index, a permutation or a side of the decision the engine is waiting on.
//! For the actions [`ActionIds::field_ids`] lists, each position is named by the
//! text the engine records for what sits there: the ability's own text, a
//! mode's, a branch's, each trigger's or replacement effect's, the life totals
//! a redistribution sets, a pile's objects, an outside-game card's name. That
//! text is read, never rebuilt here. Where the pending decision is another one,
//! or records no text for the position, the number stays.
//!
//! A few fields are the engine's bookkeeping and say nothing a reader can use;
//! the walk leaves them out ([`INTERNAL_FIELDS`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use engine::analysis::decision_template::AnnouncementSubject;
use engine::game::combat::{AttackTarget, BlockRequirement, CombatRequirement};
use engine::game::game_object::AttachTarget;
use engine::game::mana_sources::produced_mana_for_action;
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, OutsideGameSelection};
use engine::types::game_state::{
    CastOfferKind, CollectEvidenceResume, CopyTargetSlot, CostResume, DamageRow, DistributionScope,
    GameState, ManaChoiceContext, OutsideGameChoiceSource, PendingManaAbility, PileSide,
    ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    ManaSourceOutput, ManaSourcePenalty, ManaSourceQuantity, ManaSourceSelection,
};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::cast_facts::effective_activated_ability;
use serde::Deserialize;
use serde_json::Value;

use super::game::{known_name, mana_symbols, object_label, seat_label};
use super::text::{clamp_text, mana_cost_text, one_line};

/// Payload fields whose numeric values name a player rather than an object.
/// An explicit list, not a heuristic: guessing wrong here would print
/// "Player 7" for an object id.
///
/// Checked before [`names_objects`], so `player_id` is never read as an object
/// id for its `_id` suffix.
const PLAYER_FIELDS: &[&str] = &[
    "player",
    "players",
    "player_id",
    "controller",
    "owner",
    "opponent",
    "recipient",
    "chooser",
    "representative",
    "defender",
    "attacking_player",
    "target_player",
    "protector",
];

/// Fields carrying object ids that do not follow the `_id` suffix convention.
const OBJECT_FIELDS: &[&str] = &["targets", "attackers", "blockers", "cards", "permanents"];

/// `_id` fields that hold some other engine id: a card in the card database, a
/// unit of mana in a pool, a loop-shortcut route or breakpoint, a continuous
/// effect. Resolving one through the object table would print an unrelated
/// card.
const NON_OBJECT_ID_FIELDS: &[&str] = &[
    "card_id",
    "card_ids",
    "pip_id",
    "route_id",
    "breakpoint_id",
    "continuous_effect_id",
];

/// More fields an action payload uses for object ids without the `_id` suffix.
///
/// Kept apart from [`OBJECT_FIELDS`] because the board's delayed-trigger
/// conditions are rendered through [`describe_tagged`] too, and the rules-text
/// structures they carry use some of these words for other things.
const ACTION_OBJECT_FIELDS: &[&str] = &[
    "attacks",
    "bands",
    "card",
    "choices",
    "creature",
    "creature_to_return",
    "hand_object",
    "keep",
    "kept",
    "partner",
    "pile_a",
    "selection",
    "source",
    "target",
];

/// Fields the walk leaves out, as bookkeeping that names nothing a reader can
/// act on. A card id indexes the card database: the object the action works on
/// is named beside it by its object id. A payment mode is how the engine pays a
/// cost it has already judged affordable; the engine offers one mode per
/// option, so the mode never tells two options apart.
///
/// A field the action itself names is kept: `LearnOption::Rummage` carries the
/// card it discards, an object, under `card_id` (see [`ActionIds::field_ids`]).
const INTERNAL_FIELDS: &[&str] = &["card_id", "payment_mode"];

/// A one-line description of what `action` does, with the players and objects
/// it refers to named as the seat `viewer` sees them.
///
/// `state` must be the viewer-filtered state the board is rendered from
/// (`engine::game::visibility::filter_state_for_viewer`), so the description
/// names a target in the board's own words and never names what the board
/// hides.
pub fn describe_action(state: &GameState, viewer: PlayerId, action: &GameAction) -> String {
    let verb = humanize_identifier(<&'static str>::from(action));
    let Ok(value) = serde_json::to_value(action) else {
        return verb;
    };
    if let Some(delve) = describe_delve_payment(state, viewer, action) {
        return delve;
    }
    if let Some(optional_cost) = describe_optional_cost_choice(state, action) {
        return optional_cost;
    }
    let ids = ActionIds {
        state,
        viewer,
        action,
    };
    // A unit variant (`PassPriority`) has no payload; the verb is the whole
    // description.
    describe_payload(&ids, verb, value.get("data"))
}

/// CR 702.66a: the engine offers delve's "exile a card from your graveyard to
/// pay {1}" through the same action as convoke's tap (CR 702.51a). The card is
/// exiled, not tapped. Whether the card is delve fuel is the engine's call
/// (`GameState::is_delve_selectable`). `None` for every other action.
fn describe_delve_payment(
    state: &GameState,
    viewer: PlayerId,
    action: &GameAction,
) -> Option<String> {
    let GameAction::TapForConvoke { object_id, .. } = action else {
        return None;
    };
    if !state.is_delve_selectable(viewer, *object_id) {
        return None;
    }
    let card = object_label(state, viewer, *object_id)?;
    Some(format!("Exile {card} for delve (pays {{1}})"))
}

/// A one-line description of any engine enum value, read from its serialized
/// form: a bare unit-variant string, an internally tagged object
/// (`{"type": "AtNextPhase", "phase": "End"}`), or an adjacently tagged one
/// (`{"type": .., "data": {..}}`). The same structural walk
/// [`describe_action`] uses, so a new variant of any such enum is described the
/// day it is added.
pub fn describe_tagged(state: &GameState, value: &Value) -> String {
    let ids = BoardIds { state };
    match value {
        Value::String(variant) => humanize_identifier(variant),
        Value::Object(fields) => {
            let Some(kind) = fields.get("type").and_then(Value::as_str) else {
                return render_value(&ids, "", value);
            };
            let verb = humanize_identifier(kind);
            match fields.get("data") {
                Some(data) => describe_payload(&ids, verb, Some(data)),
                None => {
                    let rest: serde_json::Map<String, Value> = fields
                        .iter()
                        .filter(|(field, _)| field.as_str() != "type")
                        .map(|(field, item)| (field.clone(), item.clone()))
                        .collect();
                    describe_payload(&ids, verb, Some(&Value::Object(rest)))
                }
            }
        }
        other => render_value(&ids, "", other),
    }
}

/// `verb` followed by the payload's non-empty fields, [`INTERNAL_FIELDS`] left
/// out: `Verb (Field: value, ..)`. An absent value is left out too, unless
/// `ids` says what its absence means ([`IdNames::absent`]).
fn describe_payload(ids: &impl IdNames, verb: String, data: Option<&Value>) -> String {
    let Some(data) = data.and_then(Value::as_object) else {
        return verb;
    };

    // `BTreeMap` for a stable field order: the same decision must render
    // identically on every call, or the fingerprint that guards against a stale
    // decision would flap.
    let ordered: BTreeMap<&String, &Value> = data.iter().collect();
    let details: Vec<String> = ordered
        .into_iter()
        .filter_map(|(field, value)| {
            let rendered = if value.is_null() {
                ids.absent(field)?
            } else if is_empty_value(value) {
                return None;
            } else {
                render_field(ids, field, value)?
            };
            Some(format!("{}: {rendered}", humanize_identifier(field)))
        })
        .collect();

    // Folded at the exit, not per leaf: a payload string is humanized word by
    // word and can still carry a line break, and every leaf would otherwise need
    // to remember that.
    if details.is_empty() {
        verb
    } else {
        one_line(&format!("{verb} ({})", details.join(", ")))
    }
}

/// The primary object an action operates on, when it has one. Used to lead a
/// candidate line with the card name — the highest-signal token for a model
/// that already knows the card.
///
/// `state` is the viewer-filtered state, as for [`describe_action`].
pub fn primary_object_name(state: &GameState, action: &GameAction) -> Option<String> {
    // The engine's exhaustive source-object authority, not a list kept here:
    // every action that works on one permanent or card — a mana ability on an
    // artifact or creature as much as a spell cast from hand — leads with that
    // object's name, including variants added after this was written.
    object_name(state, action.source_object()?)
}

fn object_name(state: &GameState, id: ObjectId) -> Option<String> {
    state.objects.get(&id).map(|object| one_line(&object.name))
}

/// What the lines of one combat declaration call its players and objects.
///
/// A player is named by seat and an object as the board names it
/// ([`object_label`]). Objects the declaration names that would read alike
/// (two untapped Grizzly Bears) are numbered in the order given,
/// `Grizzly Bears (controlled by Player 0) #2`, so one line names one of them
/// and two lines can name both. The numbers are the declaration's own: the
/// board does not print them, and objects that read alike are interchangeable.
#[derive(Debug)]
pub struct DeclarationNames<'a> {
    state: &'a GameState,
    viewer: PlayerId,
    objects: HashMap<ObjectId, String>,
}

impl<'a> DeclarationNames<'a> {
    /// The names of `objects`, each listed once, in the engine's order.
    ///
    /// `state` is the viewer-filtered state, as for [`describe_action`].
    pub fn new(state: &'a GameState, viewer: PlayerId, objects: &[ObjectId]) -> Self {
        let labels: Vec<(ObjectId, String)> = objects
            .iter()
            .map(|&id| (id, reference_label(state, viewer, TargetRef::Object(id))))
            .collect();
        let mut alike: HashMap<&str, usize> = HashMap::new();
        for (_, label) in &labels {
            *alike.entry(label.as_str()).or_default() += 1;
        }
        let mut numbered: HashMap<&str, usize> = HashMap::new();
        let mut names = HashMap::with_capacity(labels.len());
        for (id, label) in &labels {
            let name = if alike[label.as_str()] > 1 {
                let number = numbered.entry(label.as_str()).or_default();
                *number += 1;
                format!("{label} #{number}")
            } else {
                label.clone()
            };
            names.insert(*id, name);
        }
        Self {
            state,
            viewer,
            objects: names,
        }
    }

    /// CR 508.1a + CR 508.1b: one attack a declaration can hold, with the
    /// creature and what it attacks: `Serra Angel (controlled by You) attacks
    /// Player 1`.
    ///
    /// `requirement` is the engine's record of what the declaring prompt
    /// requires of the attacker (`attacker_constraints` on
    /// `WaitingFor::DeclareAttackers`). CR 508.1d: a requirement to attack is
    /// stated after the pair, so the model knows a declaration that leaves the
    /// creature home is refused:
    /// `Bloodrock Cyclops (controlled by You) attacks Player 1; it must attack if able`.
    pub fn attack(
        &self,
        (attacker, target): (ObjectId, AttackTarget),
        requirement: Option<&CombatRequirement>,
    ) -> String {
        let mut line = format!(
            "{} attacks {}",
            self.name(TargetRef::Object(attacker)),
            self.name(attack_target_reference(target)),
        );
        match requirement {
            Some(CombatRequirement::MustAttack { defenders, .. }) => {
                let defenders = defenders
                    .iter()
                    .map(|defender| attack_target_reference(*defender))
                    .collect();
                line.push_str("; ");
                line.push_str(&self.requirement("attack", defenders));
            }
            // A creature that can't attack is never offered, and the block
            // records say nothing about attacking.
            Some(
                CombatRequirement::CantAttack { .. }
                | CombatRequirement::MustBlock { .. }
                | CombatRequirement::CantBlock { .. },
            )
            | None => {}
        }
        line
    }

    /// CR 509.1a: one block a declaration can hold, with the blocking creature
    /// and the attacker it blocks: `Gray Ogre (controlled by You) blocks Hill
    /// Giant (controlled by Player 0)`.
    ///
    /// `requirement`, `must_be_blocked` and `minimum` are the engine's records
    /// of the declaring prompt, on `WaitingFor::DeclareBlockers`, stated after
    /// the pair: CR 509.1c, a requirement on the blocker to block
    /// (`blocker_constraints`) and a requirement on the attacker to be blocked
    /// that this block obeys (the blocker's `must_be_blocked_targets`), and CR
    /// 509.1b + CR 702.111b, an attacker that can't be blocked except by two or
    /// more creatures (`block_requirements`).
    pub fn block(
        &self,
        (blocker, attacker): (ObjectId, ObjectId),
        requirement: Option<&CombatRequirement>,
        must_be_blocked: Option<&[ObjectId]>,
        minimum: Option<&BlockRequirement>,
    ) -> String {
        let mut line = format!(
            "{} blocks {}",
            self.name(TargetRef::Object(blocker)),
            self.name(TargetRef::Object(attacker)),
        );
        match requirement {
            Some(CombatRequirement::MustBlock { attackers, .. }) => {
                let attackers = attackers.iter().copied().map(TargetRef::Object).collect();
                line.push_str("; ");
                line.push_str(&self.requirement("block", attackers));
            }
            // A creature that can't block is never offered, and the attack
            // records say nothing about blocking.
            Some(
                CombatRequirement::CantBlock { .. }
                | CombatRequirement::MustAttack { .. }
                | CombatRequirement::CantAttack { .. },
            )
            | None => {}
        }
        if must_be_blocked.is_some_and(|attackers| attackers.contains(&attacker)) {
            line.push_str("; this block obeys a requirement that the attacker be blocked");
        }
        if let Some(minimum) = minimum {
            line.push_str(&format!(
                "; the attacker can't be blocked except by {} or more creatures",
                minimum.count
            ));
        }
        line
    }

    /// A player by seat, an object by its name in this declaration, or as the
    /// board names it when the declaration does not name it.
    fn name(&self, reference: TargetRef) -> String {
        match reference {
            TargetRef::Object(id) => {
                self.objects.get(&id).cloned().unwrap_or_else(|| {
                    reference_label(self.state, self.viewer, TargetRef::Object(id))
                })
            }
            TargetRef::Player(player) => seat_label(player, self.viewer),
        }
    }

    /// A requirement to `verb` (attack or block) if able, naming whom it
    /// requires when it names anyone: `it must attack Player 2 if able`.
    fn requirement(&self, verb: &str, whom: Vec<TargetRef>) -> String {
        if whom.is_empty() {
            return format!("it must {verb} if able");
        }
        let named: Vec<String> = whom
            .into_iter()
            .map(|reference| self.name(reference))
            .collect();
        format!("it must {verb} {} if able", named.join(" or "))
    }
}

/// A player or object as the board names it: a player by seat (`You`,
/// `Player N`), an object by [`object_label`].
fn reference_label(state: &GameState, viewer: PlayerId, reference: TargetRef) -> String {
    match reference {
        TargetRef::Object(id) => {
            object_label(state, viewer, id).unwrap_or_else(|| format!("object #{}", id.0))
        }
        TargetRef::Player(player) => seat_label(player, viewer),
    }
}

/// `snake_case` / `CamelCase` -> `Title Case`, with the repository's existing
/// `id -> ID` convention preserved.
pub fn humanize_identifier(raw: &str) -> String {
    let spaced = split_camel_case(raw);
    spaced
        .split(['_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| match word.to_ascii_lowercase().as_str() {
            "id" => "ID".to_string(),
            "ids" => "IDs".to_string(),
            _ => {
                let mut chars = word.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().collect::<String>() + chars.as_str()
                })
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_camel_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for (index, c) in raw.char_indices() {
        if index > 0 && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

/// Render one payload value: the players and objects it names as `ids` names
/// them, everything else in a compact JSON-ish form.
fn render_value(ids: &impl IdNames, field: &str, value: &Value) -> String {
    ids.name(field, value)
        .unwrap_or_else(|| render_unnamed(ids, field, value))
}

/// Render one field of a payload, or of an object nested in one, as
/// [`render_value`] does; `None` for one of the [`INTERNAL_FIELDS`] that `ids`
/// does not name.
fn render_field(ids: &impl IdNames, field: &str, value: &Value) -> Option<String> {
    match ids.name(field, value) {
        Some(named) => Some(named),
        None if INTERNAL_FIELDS.contains(&field) => None,
        None => Some(render_unnamed(ids, field, value)),
    }
}

/// A value `ids` does not name, by its JSON shape.
fn render_unnamed(ids: &impl IdNames, field: &str, value: &Value) -> String {
    match value {
        Value::String(text) => humanize_identifier(text),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Null => "none".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| render_value(ids, field, item))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(fields) => fields
            .iter()
            .filter_map(|(key, item)| {
                let rendered = render_field(ids, key, item)?;
                Some(format!("{} {rendered}", humanize_identifier(key)))
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// How a payload walk names the players and objects it meets.
///
/// The board and an option label share the walk but not the naming: the board
/// describes rules-text structures (delayed-trigger conditions) where a field
/// name is weaker evidence of an id than it is in an action's payload.
trait IdNames {
    /// `value`, met under `field`, rendered as the players or objects it names,
    /// or `None` to let the walk render it and go on into it.
    fn name(&self, field: &str, value: &Value) -> Option<String>;

    /// What an absent optional value (`null`) under one of a payload's own
    /// fields means, or `None` to leave the field out, as the walk leaves out
    /// every empty value.
    fn absent(&self, _field: &str) -> Option<String> {
        None
    }
}

/// The board's naming, for the delayed-trigger conditions it describes: object
/// fields by card name, player fields as `Player N`.
struct BoardIds<'a> {
    state: &'a GameState,
}

impl IdNames for BoardIds<'_> {
    fn name(&self, field: &str, value: &Value) -> Option<String> {
        if names_players(field) {
            return Some(map_scalars(value, |number| format!("Player {number}")));
        }
        if names_objects(field) {
            return Some(map_scalars(value, |number| {
                object_name(self.state, ObjectId(number))
                    .unwrap_or_else(|| format!("object #{number}"))
            }));
        }
        None
    }
}

/// What the numbers in one field of an action's payload name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldIds {
    Objects,
    Players,
    /// A list of `(object, amount)` pairs: each object and the damage it is
    /// assigned.
    ObjectAmounts,
    /// CR 701.38b: an index into the pending object-pool vote's candidates,
    /// the objects the engine offers a voter by position so same-named
    /// candidates stay apart.
    VoteCandidates,
    /// CR 605.3a: the one mana-source activation a mana action selects, named
    /// by what it makes ([`ActionIds::mana_source`]).
    ManaSource,
    /// CR 602.1: an index into the activated object's abilities, named by that
    /// ability's text ([`ActionIds::ability`]).
    Ability,
    /// CR 700.2: indices into the pending modal choice's modes, each named by
    /// its recorded text and any additional cost ([`ActionIds::mode`]).
    Modes,
    /// CR 608.2d + CR 701.55a: an index into the pending choice's branches,
    /// named by the engine's description of that branch.
    Branch,
    /// CR 603.3b: an order of the pending triggers, named by trigger in the
    /// order they resolve ([`ActionIds::trigger_order`]).
    TriggerOrder,
    /// CR 616.1: an index into the pending choice's replacement effects, named
    /// by the effect's source and text.
    Replacement,
    /// CR 614.9: ordered shares of damage, including repeated recipients.
    DamageDistribution,
    /// CR 119.7 + CR 119.8: an index into the pending redistributions, named
    /// by the life total each one gives each player.
    LifeRedistribution,
    /// CR 700.3: the pile the chooser takes, named by its objects
    /// ([`ActionIds::pile`]).
    Pile,
    /// CR 400.11: a card the pending choice offers from outside the game,
    /// named by that choice's entry for it ([`ActionIds::outside_game_card`]).
    OutsideGameCard,
}

/// An option label's naming: every player and object id `action`'s payload
/// carries, as the seat `viewer` sees them in `state`, the viewer-filtered
/// state the board is rendered from, and each position [`Self::field_ids`]
/// lists by what sits there. A player is named by seat and an object by
/// [`object_label`], whatever field carries it: an option is only as clear as
/// the least clear object it names, and two same-named permanents the action
/// could mean either of are as ambiguous whether they are its targets, the
/// attackers it declares or the legend it keeps.
struct ActionIds<'a> {
    state: &'a GameState,
    viewer: PlayerId,
    action: &'a GameAction,
}

impl ActionIds<'_> {
    /// What the numbers in `field` of this action's payload name.
    fn field_ids(&self, field: &str) -> Option<FieldIds> {
        match (self.action, field) {
            // The engine reuses four field names for different kinds of
            // value, so for these the action decides. A block pairs each
            // blocker with the attacker it blocks, where a damage assignment
            // pairs a recipient with an amount; `LearnOption::Rummage` names
            // the card it discards by object; only `ReorderHand` orders
            // objects rather than indices; and a mana action's `selection` is
            // a mana-source activation, not an object.
            (GameAction::DeclareBlockers { .. }, "assignments")
            | (GameAction::LearnDecision { .. }, "card_id")
            | (GameAction::ReorderHand { .. }, "order") => Some(FieldIds::Objects),
            (
                GameAction::TapLandForMana { .. } | GameAction::ActivateManaSource { .. },
                "selection",
            ) => Some(FieldIds::ManaSource),
            (_, "assignments") => Some(FieldIds::ObjectAmounts),
            // Positions: an activated ability by its index on its source, and
            // the rest by their place in the decision the engine is waiting on.
            (GameAction::ActivateAbility { .. }, "ability_index") => Some(FieldIds::Ability),
            (GameAction::SubmitVoteCandidate { .. }, "candidate_index") => {
                Some(FieldIds::VoteCandidates)
            }
            (GameAction::SelectModes { .. }, "indices") => Some(FieldIds::Modes),
            (GameAction::ChooseBranch { .. }, "index") => Some(FieldIds::Branch),
            (GameAction::OrderTriggers { .. }, "order") => Some(FieldIds::TriggerOrder),
            (GameAction::ChooseReplacement { .. }, "index") => Some(FieldIds::Replacement),
            (GameAction::DistributeAmong { .. }, "distribution")
                if matches!(
                    self.state.waiting_for,
                    WaitingFor::DistributeAmong {
                        scope: DistributionScope::DamageReplacement { .. },
                        ..
                    }
                ) =>
            {
                Some(FieldIds::DamageDistribution)
            }
            (GameAction::SubmitLifeRedistribution { .. }, "option_index") => {
                Some(FieldIds::LifeRedistribution)
            }
            (GameAction::ChoosePile { .. }, "pile") => Some(FieldIds::Pile),
            (GameAction::ChooseOutsideGameCards { .. }, "selections") => {
                Some(FieldIds::OutsideGameCard)
            }
            (_, field) if names_players(field) => Some(FieldIds::Players),
            (_, field) if names_objects(field) || ACTION_OBJECT_FIELDS.contains(&field) => {
                Some(FieldIds::Objects)
            }
            _ => None,
        }
    }

    /// A player or object as the board names it ([`reference_label`]).
    fn named(&self, reference: TargetRef) -> String {
        reference_label(self.state, self.viewer, reference)
    }

    /// CR 109.5 + CR 616.1: the controller of a static ability's host can
    /// decide whether to prevent damage. Virtual and redacted sources have
    /// no visible host to name.
    fn damage_host(&self, id: ObjectId) -> Option<ObjectId> {
        let object = self.state.objects.get(&id)?;
        (id != ObjectId(0) && object.display_visible_to_viewer).then_some(id)
    }

    /// Number otherwise identical objects once across the whole prompt,
    /// so a host, origin, recipient or destination keeps its name in every option.
    fn damage_names(&self) -> DeclarationNames<'_> {
        let mut objects = BTreeSet::new();
        let mut include =
            |host: Option<ObjectId>, rows: &[DamageRow], destination: Option<&TargetRef>| {
                objects.extend(host);
                if let Some(TargetRef::Object(id)) = destination {
                    objects.insert(*id);
                }
                for row in rows {
                    objects.extend(row.source);
                    objects.extend(row.via.iter().copied());
                    for target in [&row.origin, &row.recipient]
                        .into_iter()
                        .chain(&row.additional_origins)
                    {
                        if let TargetRef::Object(id) = target {
                            objects.insert(*id);
                        }
                    }
                }
            };
        match &self.state.waiting_for {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                for candidate in candidates {
                    if let Some(option) = &candidate.damage {
                        include(
                            self.damage_host(candidate.source_id),
                            &option.rows,
                            option.destination.as_ref(),
                        );
                    }
                }
            }
            WaitingFor::DistributeAmong {
                scope: DistributionScope::DamageReplacement { rows, destination },
                ..
            } => include(None, rows, Some(destination)),
            _ => {}
        }
        DeclarationNames::new(
            self.state,
            self.viewer,
            &objects.into_iter().collect::<Vec<_>>(),
        )
    }

    /// CR 615.7 + CR 616.1: one shield can offer several operations.
    /// Keep the incoming sources and routes attached to the issued index.
    fn damage_option(
        names: &DeclarationNames<'_>,
        rows: &[DamageRow],
        destination: Option<&TargetRef>,
        shares: Option<&[(TargetRef, u32)]>,
    ) -> String {
        let object = |id| names.name(TargetRef::Object(id));
        let mut parts = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let source = row
                .source
                .map(object)
                .unwrap_or_else(|| "unknown source".to_owned());
            let mut hit = format!(
                "hit #{} from {source} to {}, {} incoming, max {}",
                row.occurrence,
                names.name(row.recipient.clone()),
                row.incoming,
                row.max,
            );
            if row.origin != row.recipient || !row.additional_origins.is_empty() {
                let origins = std::iter::once(&row.origin)
                    .chain(&row.additional_origins)
                    .map(|target| names.name(target.clone()))
                    .collect::<Vec<_>>();
                hit.push_str(&format!(", originally to {}", origins.join(" and ")));
            }
            if !row.via.is_empty() {
                let path = row.via.iter().copied().map(object).collect::<Vec<_>>();
                hit.push_str(&format!(", via {}", path.join(" then ")));
            }
            parts.push(match shares {
                Some(distribution) => format!("{} from {hit}", distribution[index].1),
                None => hit,
            });
        }
        if let Some(target) = destination {
            parts.push(format!("redirect to {}", names.name(target.clone())));
        }
        parts.join(", ")
    }

    /// `object, amount` for each pair, with the object named.
    fn object_amounts(&self, pairs: &[Value]) -> Option<String> {
        let rendered = pairs
            .iter()
            .map(|pair| match pair.as_array()?.as_slice() {
                [object, amount] => Some(format!(
                    "{}, {amount}",
                    self.named(TargetRef::Object(ObjectId(object.as_u64()?)))
                )),
                _ => None,
            })
            .collect::<Option<Vec<String>>>()?;
        Some(rendered.join(", "))
    }

    /// CR 605.3a + CR 106.6: a mana-source activation as what it does: which
    /// of its source's abilities, the mana it makes, any penalty for
    /// activating it, any restriction on spending that mana, and the source.
    ///
    /// `selection` is the engine's key for one live activation (`value` its
    /// serialized form), and parts of it describe nothing: the source's
    /// incarnation (CR 400.7), and `mana_type`, which is one representative
    /// type of the output and, while the color is still to be chosen, an inert
    /// colorless marker.
    ///
    /// CR 106.3: the mana is what the activation would add, read from the
    /// engine's own authority, `mana_sources::produced_mana_for_action`, which
    /// resolves the selection as the action's reducer does. That is every unit
    /// (Lotus Field's `{R}{R}{R}`, Sol Ring's `{C}{C}`, a filter land's
    /// `{W}{U}`), not the one type the selection names. A color still to be
    /// chosen on activation is said to be. A concrete selection the engine no
    /// longer resolves, or resolves to no mana, names no live activation, so
    /// its yield is unknown and no mana is stated.
    fn mana_source(&self, selection: &ManaSourceSelection, value: &Value) -> String {
        let mana = match selection.output {
            ManaSourceOutput::DeferredColorChoice {
                quantity: ManaSourceQuantity::Fixed(amount),
            } => Some(format!("{amount}, color chosen on activation")),
            ManaSourceOutput::DeferredColorChoice {
                quantity: ManaSourceQuantity::Variable,
            } => Some("amount and color set on activation".to_string()),
            ManaSourceOutput::Concrete(_) => produced_mana_for_action(self.state, self.action)
                .filter(|produced| !produced.is_empty())
                .map(|produced| mana_symbols(produced.iter().map(|unit| unit.mana_type))),
        };
        // The walk words the restrictions and the penalty as it words any
        // other engine value.
        let walked = |field: &str| {
            value
                .get(field)
                .map(|item| render_value(self, field, item))
                .unwrap_or_default()
        };

        let mut facts = Vec::new();
        if let Some(index) = selection.ability_index {
            facts.push(format!("Ability Index {index}"));
        }
        if let Some(mana) = mana {
            facts.push(format!("Mana {mana}"));
        }
        if selection.penalty != ManaSourcePenalty::None {
            facts.push(format!("Penalty {}", walked("penalty")));
        }
        if !selection.restrictions.is_empty() {
            facts.push(format!("Restrictions {}", walked("restrictions")));
        }
        facts.push(format!(
            "Source {}",
            self.named(TargetRef::Object(selection.source.object_id))
        ));
        facts.join(", ")
    }

    /// The name of object `id` as it stands for `~` in its own rules text.
    fn source_name(&self, id: ObjectId) -> Option<&str> {
        self.state
            .objects
            .get(&id)
            .map(|object| object.name.as_str())
    }

    /// CR 602.1: the activated ability this action activates, by the text the
    /// engine records for it (`AbilityDefinition::description`). The ability
    /// comes from `effective_activated_ability`, the AI's one reading of an
    /// `ActivateAbility` candidate's index, which numbers the source's
    /// abilities and then those granted to it at runtime, as the offer that
    /// issued this action numbers them.
    fn ability(&self) -> Option<String> {
        let GameAction::ActivateAbility { source_id, .. } = self.action else {
            return None;
        };
        let ability = effective_activated_ability(self.state, self.action)?;
        match ability_text(&ability) {
            Some(text) => Some(rules_text(&text, self.source_name(*source_id))),
            // CR 702.6a + CR 702.29a: a keyword's activated ability (equip,
            // cycling in hand) has no rules text of its own; it is named by
            // its keyword, cost and zone.
            None => granted_ability_label(self.state, &ability),
        }
    }

    /// CR 700.2: the mode at `index` of the pending modal choice, by the
    /// modal's own records: the mode's recorded text, then its additional cost
    /// (CR 700.2h) or its pawprints (CR 700.2i) as a fact of its own, as the
    /// engine's interaction labels give the text and the cost apart. A spell
    /// and an activated or triggered ability have their own prompts, and both
    /// carry the same modal record.
    ///
    /// The text is quoted as recorded, never rebuilt into a printed line. The
    /// recorded text of a Spree mode leaves its cost out, and a Tiered mode's
    /// keeps the label and cost its card prints before the effect, so for a
    /// Tiered mode the cost beside the quote repeats one the quote shows.
    fn mode(&self, index: usize) -> Option<String> {
        let (modal, source_id) = match &self.state.waiting_for {
            WaitingFor::ModeChoice {
                modal,
                pending_cast,
                ..
            } => (modal, pending_cast.object_id),
            WaitingFor::AbilityModeChoice {
                modal, source_id, ..
            } => (modal, *source_id),
            _ => return None,
        };
        let text = rules_text(
            modal.mode_descriptions.get(index)?,
            self.source_name(source_id),
        );
        Some(
            match (modal.mode_costs.get(index), modal.mode_pawprints.get(index)) {
                (Some(cost), _) => format!("{text} (additional cost {})", mana_cost_text(cost)),
                (None, Some(pawprints)) => {
                    format!(
                        "{text} (pawprints {})",
                        "{P}".repeat(usize::from(*pawprints))
                    )
                }
                (None, None) => text,
            },
        )
    }

    /// CR 603.3b: the pending triggers in the order `order` puts them on the
    /// stack, each by its source and text, named from the one that resolves
    /// first. Each goes on top of the one placed before it (CR 405.2) and the
    /// top resolves first (CR 405.5), so the last one placed resolves first.
    fn trigger_order(&self, order: &[Value]) -> Option<String> {
        let WaitingFor::OrderTriggers { triggers, .. } = &self.state.waiting_for else {
            return None;
        };
        let placed = order
            .iter()
            .map(|index| triggers.get(usize::try_from(index.as_u64()?).ok()?))
            .collect::<Option<Vec<_>>>()?;
        let mut resolving = placed
            .into_iter()
            .rev()
            .map(|trigger| sourced_text(&trigger.source_name, &trigger.description))
            .collect::<Option<Vec<_>>>()?
            .into_iter();
        let first = resolving.next()?;
        Some(
            resolving.fold(format!("{first} resolves first"), |sequence, next| {
                format!("{sequence}, then {next}")
            }),
        )
    }

    /// CR 700.3: the pile `side` names in the pending pile choice, by its
    /// objects as the board names them. A pile can hold no objects (CR 700.3d).
    fn pile(&self, side: PileSide) -> Option<String> {
        let WaitingFor::SeparatePilesChoice { current, .. } = &self.state.waiting_for else {
            return None;
        };
        let (letter, pile) = match side {
            PileSide::A => ("A", &current.pile_a),
            PileSide::B => ("B", &current.pile_b),
        };
        let objects = if pile.is_empty() {
            "empty".to_string()
        } else {
            pile.iter()
                .map(|id| self.named(TargetRef::Object(*id)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        Some(format!("{letter}: {objects}"))
    }

    /// CR 400.11: one card brought in from outside the game, by the pending
    /// choice's own entry for it and where it is: a sideboard slot (CR
    /// 400.11a), a booster pack's slot (CR 400.11b) or the revealed companion
    /// (CR 702.139a). A face-up exiled card (CR 406.3) is an object in the
    /// game, named as the board names it.
    fn outside_game_card(&self, selection: &OutsideGameSelection) -> Option<String> {
        if let OutsideGameSelection::FaceUpExile { object_id } = selection {
            return Some(self.named(TargetRef::Object(*object_id)));
        }
        let WaitingFor::OutsideGameChoice { choices, .. } = &self.state.waiting_for else {
            return None;
        };
        // Matched on the entry's source alone, so a new source cannot compile
        // without deciding how its card is named.
        choices.iter().find_map(|entry| {
            let place = match &entry.source {
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index, ..
                } => matches!(
                    selection,
                    OutsideGameSelection::Sideboard { sideboard_index: chosen }
                        if chosen == sideboard_index
                )
                .then_some("sideboard"),
                OutsideGameChoiceSource::BoosterPack { pack_slot, .. } => matches!(
                    selection,
                    OutsideGameSelection::BoosterPack { pack_slot: chosen } if chosen == pack_slot
                )
                .then_some("booster pack"),
                OutsideGameChoiceSource::Companion { .. } => {
                    matches!(selection, OutsideGameSelection::Companion).then_some("companion")
                }
                // An exiled card is an object in the game, already named by
                // its object label above.
                OutsideGameChoiceSource::FaceUpExile { .. } => None,
            }?;
            Some(format!("{} ({place})", one_line(&entry.name)))
        })
    }

    /// `ChooseTarget` with no target, as the pending decision reads it. In a
    /// copy's retarget walk it keeps the current target of the position being
    /// answered (CR 707.10c). Everywhere else it chooses no target: it declines
    /// an optional target (CR 115.6), or answers a choice with nothing to
    /// choose.
    fn no_target(&self) -> String {
        if let WaitingFor::CopyRetarget {
            target_slots,
            current_slot,
            ..
        } = &self.state.waiting_for
        {
            if let Some(CopyTargetSlot {
                current: Some(current),
                can_keep: true,
                ..
            }) = target_slots.get(*current_slot)
            {
                return format!("keep the current target, {}", self.named(current.clone()));
            }
        }
        "none".to_string()
    }
}

impl IdNames for ActionIds<'_> {
    fn name(&self, field: &str, value: &Value) -> Option<String> {
        if let Some(target) = engine_target(value) {
            return Some(self.named(target));
        }
        let index = || usize::try_from(value.as_u64()?).ok();
        // Matched on the field's kind alone, so a new kind cannot compile
        // without its arm. A value of another shape (a list, an absent
        // optional id, a nested value) returns `None` and the walk renders it:
        // a list's elements meet this field again, and an object's members are
        // named under their own keys.
        match self.field_ids(field)? {
            FieldIds::ObjectAmounts => self.object_amounts(value.as_array()?),
            FieldIds::Objects => Some(self.named(TargetRef::Object(ObjectId(value.as_u64()?)))),
            FieldIds::Players => {
                let player = u8::try_from(value.as_u64()?).ok()?;
                Some(self.named(TargetRef::Player(PlayerId(player))))
            }
            FieldIds::VoteCandidates => {
                let WaitingFor::VoteChoice {
                    candidate_objects, ..
                } = &self.state.waiting_for
                else {
                    return None;
                };
                let candidate = *candidate_objects.get(index()?)?;
                Some(self.named(TargetRef::Object(candidate)))
            }
            FieldIds::ManaSource => {
                let selection = ManaSourceSelection::deserialize(value).ok()?;
                Some(self.mana_source(&selection, value))
            }
            // The index is the action's own `ability_index`, which
            // `ActionIds::ability` reads off the action.
            FieldIds::Ability => self.ability(),
            FieldIds::Modes => self.mode(index()?),
            FieldIds::Branch => {
                let WaitingFor::ChooseOneOfBranch {
                    branch_descriptions,
                    source_id,
                    ..
                } = &self.state.waiting_for
                else {
                    return None;
                };
                let text = branch_descriptions.get(index()?)?;
                Some(rules_text(text, self.source_name(*source_id)))
            }
            FieldIds::TriggerOrder => self.trigger_order(value.as_array()?),
            FieldIds::Replacement => {
                let WaitingFor::ReplacementChoice { candidates, .. } = &self.state.waiting_for
                else {
                    return None;
                };
                let candidate = candidates.get(index()?)?;
                let Some(damage) = &candidate.damage else {
                    return sourced_text(&candidate.source_name, &candidate.description);
                };
                let names = self.damage_names();
                let host = self
                    .damage_host(candidate.source_id)
                    .map(|id| names.name(TargetRef::Object(id)));
                let effect = sourced_text(
                    host.as_deref().unwrap_or(&candidate.source_name),
                    &candidate.description,
                );
                let detail =
                    Self::damage_option(&names, &damage.rows, damage.destination.as_ref(), None);
                Some(match effect {
                    Some(effect) => format!("{effect}, {detail}"),
                    None => detail,
                })
            }
            FieldIds::DamageDistribution => {
                let (
                    GameAction::DistributeAmong { distribution },
                    WaitingFor::DistributeAmong {
                        scope: DistributionScope::DamageReplacement { rows, destination },
                        ..
                    },
                ) = (self.action, &self.state.waiting_for)
                else {
                    return None;
                };
                // CR 614.9: bind by occurrence order, never by recipient alone.
                if !distribution
                    .iter()
                    .map(|(target, _)| target)
                    .eq(rows.iter().map(|row| &row.recipient))
                {
                    // Never fall back to walking the unfiltered action's
                    // recipients when the projection withheld the rows.
                    return Some("allocation unavailable".to_string());
                }
                Some(Self::damage_option(
                    &self.damage_names(),
                    rows,
                    Some(destination),
                    Some(distribution),
                ))
            }
            FieldIds::LifeRedistribution => {
                let WaitingFor::RedistributeLifeTotals { options, .. } = &self.state.waiting_for
                else {
                    return None;
                };
                let option = options.get(index()?)?;
                let totals = option
                    .assignment
                    .iter()
                    .map(|(player, life)| {
                        format!("{} at {life} life", seat_label(*player, self.viewer))
                    })
                    .collect::<Vec<_>>();
                Some(totals.join(", "))
            }
            FieldIds::Pile => self.pile(PileSide::deserialize(value).ok()?),
            FieldIds::OutsideGameCard => {
                self.outside_game_card(&OutsideGameSelection::deserialize(value).ok()?)
            }
        }
    }

    fn absent(&self, field: &str) -> Option<String> {
        match (self.action, field) {
            (GameAction::ChooseTarget { .. }, "target") => Some(self.no_target()),
            _ => None,
        }
    }
}

/// Rules text the engine records, quoted and on one line, with its
/// self-reference token `~` read as `source_name`. CR 201.5: text that refers
/// to the object it is on by name means that object; the engine writes that
/// name as `~`, and the client prints it back the same way
/// (`client/src/utils/description.ts`). Quoted because rules text has commas
/// of its own and a label's fields are separated by commas.
pub(crate) fn rules_text(text: &str, source_name: Option<&str>) -> String {
    let named = match source_name {
        Some(name) => text.replace('~', name),
        None => text.to_string(),
    };
    format!("\"{}\"", one_line(&named))
}

/// A triggered ability or replacement effect by its source and its text, as
/// the engine's summary of it records them: `Source ("text")`, or whichever of
/// the two the summary records (a rule-based replacement option can have no
/// source name). `None` when it records neither, so the label keeps the
/// number.
fn sourced_text(source_name: &str, description: &str) -> Option<String> {
    let source = one_line(source_name);
    if description.trim().is_empty() {
        return (!source.is_empty()).then_some(source);
    }
    if source.is_empty() {
        return Some(rules_text(description, None));
    }
    Some(format!(
        "{source} ({})",
        rules_text(description, Some(source_name))
    ))
}

/// The player or object an engine target value names, read back as the
/// engine's own target types: [`TargetRef`] (`{"Object": 2}`, `{"Player":
/// 1}`), [`AttackTarget`] and [`AttachTarget`] (`{"type": "Player", "data":
/// 1}`), and the seat a loop shortcut's announcement names
/// ([`AnnouncementSubject::Seat`], `{"Seat": 1}`). Their variant decides
/// whether the id is a player's or an object's, so a player target is never
/// looked up in the object table.
fn engine_target(value: &Value) -> Option<TargetRef> {
    if !value.is_object() {
        return None;
    }
    if let Ok(target) = TargetRef::deserialize(value) {
        return Some(target);
    }
    if let Ok(target) = AttackTarget::deserialize(value) {
        return Some(attack_target_reference(target));
    }
    if let Ok(target) = AttachTarget::deserialize(value) {
        return Some(match target {
            AttachTarget::Object(id) => TargetRef::Object(id),
            AttachTarget::Player(player) => TargetRef::Player(player),
        });
    }
    // An announced object is a `DecisionSource` identity, not an object id; the
    // walk goes on into it and names a `ThisObject` source by its `source_id`
    // (an `AllCopies` source carries only a `card_id`, which names no object).
    match AnnouncementSubject::deserialize(value).ok()? {
        AnnouncementSubject::Seat(player) => Some(TargetRef::Player(player)),
        AnnouncementSubject::Object(_) => None,
    }
}

/// What an attack is aimed at, as a player or an object: CR 508.1b lets a
/// creature attack a player, a planeswalker or a battle.
fn attack_target_reference(target: AttackTarget) -> TargetRef {
    match target {
        AttackTarget::Player(player) => TargetRef::Player(player),
        AttackTarget::Planeswalker(id) | AttackTarget::Battle(id) => TargetRef::Object(id),
    }
}

/// `card_id` and the other [`NON_OBJECT_ID_FIELDS`] are deliberately excluded:
/// they index other tables, not the object table.
fn names_objects(field: &str) -> bool {
    if NON_OBJECT_ID_FIELDS.contains(&field) {
        return false;
    }
    OBJECT_FIELDS.contains(&field) || field.ends_with("_id") || field.ends_with("_ids")
}

fn names_players(field: &str) -> bool {
    PLAYER_FIELDS.contains(&field)
}

/// A short description of the decision the engine is waiting on, from the
/// `WaitingFor` variant name and (when the prompt has one) the engine-latched
/// display name of the source that raised it.
pub fn describe_waiting_for(waiting_for: &engine::types::game_state::WaitingFor) -> String {
    let Ok(value) = serde_json::to_value(waiting_for) else {
        return "a decision".to_string();
    };
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .map_or_else(|| "a decision".to_string(), humanize_identifier);
    let source = value
        .get("data")
        .and_then(|data| data.get("source"))
        .and_then(|source| source.get("display_name"))
        .and_then(Value::as_str);
    match source {
        Some(name) => format!("{kind} (from {})", one_line(name)),
        None => kind,
    }
}

/// The decision the engine is waiting on, as a prompt shows it: the kind of
/// decision and, when it belongs to a spell or ability being put on the stack
/// or a trigger choosing targets, which one and what it says.
///
/// `state` is the seat's viewer-filtered state. A bare "Target Selection"
/// leaves the seat to guess what is targeting: the decision before may have
/// been an activation of a different permanent than the one it remembers, and
/// a trigger's targets read like any other's. The engine already carries the
/// answer — the cast or activation in progress (`WaitingFor::pending_cast_ref`,
/// or `GameState::pending_cast` while mana is being paid) and the triggering
/// source and its text — so it is named here.
pub fn describe_decision(state: &GameState) -> String {
    let base = describe_waiting_for(&state.waiting_for);
    let described = match decision_subject(state) {
        Some(subject) => format!("{base} for {subject}"),
        None => base,
    };
    match optional_cost_progress(state) {
        Some(progress) => one_line(&format!("{described} — {progress}")),
        None => one_line(&described),
    }
}

/// `offered: squad {3}, paid 2 times so far` for an optional-cost prompt.
///
/// CR 601.2b + CR 702.157a: a cost that may be paid any number of times is
/// offered again after each payment, and the offer looks the same every
/// time; without the count a seat cannot tell its first payment from its
/// fifth.
fn optional_cost_progress(state: &GameState) -> Option<String> {
    let WaitingFor::OptionalCostChoice {
        cost,
        times_kicked,
        origin,
        gift_kind,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let offered = offered_cost(state, cost, *origin, gift_kind.as_ref())?;
    if !repeatable(cost) {
        return Some(format!("offered: {offered}"));
    }
    Some(match times_kicked {
        0 => format!("offered: {offered}, not paid yet"),
        1 => format!("offered: {offered}, paid 1 time so far"),
        count => format!("offered: {offered}, paid {count} times so far"),
    })
}

/// The cost an optional-cost prompt offers, named as its options name it.
/// `None` for a kicker prompt with no live cost, which offers nothing.
fn offered_cost(
    state: &GameState,
    cost: &engine::types::ability::AdditionalCost,
    origin: engine::types::ability::AdditionalCostOrigin,
    gift_kind: Option<&engine::types::keywords::GiftKind>,
) -> Option<String> {
    use engine::types::ability::{AdditionalCost, AdditionalCostOrigin};

    // CR 702.174a: a gift is promised to an opponent, and what is promised is
    // the choice; its cost to the caster is nothing ({0}).
    if origin == AdditionalCostOrigin::Gift {
        return Some(match gift_kind {
            Some(kind) => format!("gift {}", gift_text(kind)),
            None => "a gift".to_string(),
        });
    }
    let keyword = cost_keyword(cost, origin);
    let options = engine::game::optional_cost_options(cost);
    let mut paid = paid_costs(&options);
    Some(match cost {
        // CR 601.2b: "[cost A] or [cost B]": every option pays its own cost.
        AdditionalCost::Choice(_) => paid
            .map(|cost| ability_cost_text(state, cost))
            .collect::<Vec<_>>()
            .join(" or "),
        // One live cost, paid or not. CR 702.33b: "kicker [cost 1] and/or
        // [cost 2]" is two kicker costs, offered one at a time.
        AdditionalCost::Optional { .. }
        | AdditionalCost::Kicker { .. }
        | AdditionalCost::Required(_) => optional_cost_label(state, keyword, paid.next()?),
    })
}

/// The costs an optional-cost prompt's options pay, in the engine's option
/// order.
fn paid_costs(
    options: &[engine::game::OptionalCostOption],
) -> impl Iterator<Item = &engine::types::ability::AbilityCost> {
    use engine::game::OptionalCostOption;

    options.iter().filter_map(|option| match option {
        OptionalCostOption::Pay(cost) => Some(cost),
        OptionalCostOption::Decline => None,
    })
}

/// CR 702.174a: "Gift a [something]" — the [something].
fn gift_text(kind: &engine::types::keywords::GiftKind) -> &'static str {
    use engine::types::keywords::GiftKind;

    match kind {
        GiftKind::Card => "a card",
        GiftKind::Treasure => "a Treasure",
        GiftKind::Food => "a Food",
        GiftKind::TappedFish => "a tapped Fish",
        GiftKind::ExtraTurn => "an extra turn",
    }
}

/// CR 601.2b: an optional additional cost is announced pay-or-not. The flag
/// alone ("Pay: true") says neither which cost nor, for a cost that may be paid
/// any number of times (squad, multikicker), that paying again is a further
/// payment on top of those already made. `None` for every other action, or
/// when the engine is not waiting on an optional-cost choice.
///
/// What each index does is read from the engine's option list
/// (`engine::game::optional_cost_options`), the one its candidates, its
/// validation and its handler read; an index outside it falls back to the
/// generic label.
fn describe_optional_cost_choice(state: &GameState, action: &GameAction) -> Option<String> {
    use engine::game::OptionalCostOption;
    use engine::types::ability::{AdditionalCost, AdditionalCostOrigin};

    let GameAction::DecideOptionalCost { index } = action else {
        return None;
    };
    let WaitingFor::OptionalCostChoice {
        cost,
        times_kicked,
        origin,
        gift_kind,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let options = engine::game::optional_cost_options(cost);
    let option = options.get(*index)?;
    match cost {
        // CR 601.2b: "[cost A] or [cost B]": each option pays its own cost.
        AdditionalCost::Choice(_) => {
            return match option {
                OptionalCostOption::Pay(chosen) => {
                    let text = ability_cost_text(state, chosen);
                    Some(if is_instruction(None, chosen) {
                        text
                    } else {
                        format!("Pay {text}")
                    })
                }
                // The engine offers no decline of a choice of costs.
                OptionalCostOption::Decline => None,
            };
        }
        // One live cost, paid or declined.
        AdditionalCost::Optional { .. }
        | AdditionalCost::Kicker { .. }
        | AdditionalCost::Required(_) => {}
    }
    let keyword = cost_keyword(cost, *origin);
    let live = paid_costs(&options).next()?;
    let offered = offered_cost(state, cost, *origin, gift_kind.as_ref())?;
    // CR 702.33c + CR 702.157a: only a cost that may be paid any number of
    // times (multikicker, squad) is offered again after a payment. A
    // once-only cost offered after another one was paid ("kicker {B}
    // and/or {R}" after {B}) is a first offer of ITS cost.
    let again = repeatable(cost) && *times_kicked > 0;
    if *origin == AdditionalCostOrigin::Gift {
        return Some(match option {
            OptionalCostOption::Pay(_) => format!("Promise {offered}"),
            OptionalCostOption::Decline => format!("Don't promise {offered}"),
        });
    }
    // A cost whose text is already an instruction ("Pay 2 life", "Sacrifice
    // ...") is not prefixed with "Pay".
    Some(match (option, again, is_instruction(keyword, live)) {
        (OptionalCostOption::Pay(_), true, true) => format!("{offered} again"),
        (OptionalCostOption::Pay(_), false, true) => offered,
        (OptionalCostOption::Decline, true, true) => format!("Stop: {offered}"),
        (OptionalCostOption::Decline, false, true) => format!("Decline: {offered}"),
        (OptionalCostOption::Pay(_), true, false) => format!("Pay {offered} again"),
        (OptionalCostOption::Pay(_), false, false) => format!("Pay {offered}"),
        (OptionalCostOption::Decline, true, false) => format!("Stop paying {offered}"),
        (OptionalCostOption::Decline, false, false) => format!("Don't pay {offered}"),
    })
}

/// Whether a cost's text reads as the instruction to pay it ("Pay 2 life",
/// "Discard this card"), rather than as symbols paid ("{2}") or a keyword's
/// cost ("kicker {2}").
fn is_instruction(keyword: Option<&str>, cost: &engine::types::ability::AbilityCost) -> bool {
    use engine::types::ability::AbilityCost;

    if keyword.is_some() {
        return false;
    }
    match cost {
        // Symbols paid, or parts each named on their own.
        AbilityCost::Mana { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Composite { .. } => false,
        AbilityCost::ManaDynamic { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Sacrifice(..)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => true,
    }
}

fn repeatable(cost: &engine::types::ability::AdditionalCost) -> bool {
    use engine::types::ability::{AdditionalCost, AdditionalCostRepeatability};

    match cost {
        AdditionalCost::Optional { repeatability, .. }
        | AdditionalCost::Kicker { repeatability, .. } => match repeatability {
            AdditionalCostRepeatability::Repeatable => true,
            AdditionalCostRepeatability::Once => false,
        },
        AdditionalCost::Choice(..) | AdditionalCost::Required(_) => false,
    }
}

fn optional_cost_label(
    state: &GameState,
    keyword: Option<&str>,
    cost: &engine::types::ability::AbilityCost,
) -> String {
    let cost = ability_cost_text(state, cost);
    match keyword {
        Some(keyword) => format!("{keyword} {cost}"),
        None => cost,
    }
}

fn cost_keyword(
    cost: &engine::types::ability::AdditionalCost,
    origin: engine::types::ability::AdditionalCostOrigin,
) -> Option<&'static str> {
    use engine::types::ability::{
        AdditionalCost, AdditionalCostOrigin, AdditionalCostRepeatability,
    };

    match cost {
        AdditionalCost::Kicker { repeatability, .. } => {
            return Some(match repeatability {
                AdditionalCostRepeatability::Repeatable => "multikicker",
                AdditionalCostRepeatability::Once => "kicker",
            });
        }
        AdditionalCost::Optional { .. }
        | AdditionalCost::Choice(_)
        | AdditionalCost::Required(_) => {}
    }
    match origin {
        AdditionalCostOrigin::Kicker => Some("kicker"),
        AdditionalCostOrigin::Casualty => Some("casualty"),
        AdditionalCostOrigin::Offspring => Some("offspring"),
        AdditionalCostOrigin::Squad => Some("squad"),
        AdditionalCostOrigin::Replicate => Some("replicate"),
        AdditionalCostOrigin::Bargain => Some("bargain"),
        AdditionalCostOrigin::Teamwork => Some("teamwork"),
        AdditionalCostOrigin::Gift => Some("gift"),
        AdditionalCostOrigin::Conspire => Some("conspire"),
        AdditionalCostOrigin::Printed | AdditionalCostOrigin::Other => None,
    }
}

fn ability_text(ability: &engine::types::ability::AbilityDefinition) -> Option<String> {
    ability
        .description
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty())
}

/// A granted activated ability with no rules text, named by its keyword (or
/// effect), its cost and the zone it is activated from: "Equip ({1})",
/// "Cycling ({2}, Discard this card) from your hand".
fn granted_ability_label(
    state: &GameState,
    ability: &engine::types::ability::AbilityDefinition,
) -> Option<String> {
    let name = match &ability.ability_tag {
        // The engine's keyword word for the tag ("equip", "power-up").
        Some(tag) => capitalized(tag.keyword_str()),
        None => serde_json::to_value(ability.effect.as_ref())
            .ok()?
            .get("type")
            .and_then(Value::as_str)
            .map(humanize_identifier)?,
    };
    let mut label = name;
    if let Some(cost) = &ability.cost {
        label.push_str(&format!(" ({})", ability_cost_text(state, cost)));
    }
    match ability.activation_zone {
        Some(Zone::Hand) => label.push_str(" from your hand"),
        Some(Zone::Graveyard) => label.push_str(" from your graveyard"),
        Some(Zone::Library) => label.push_str(" from the top of your library"),
        Some(Zone::Exile) => label.push_str(" from exile"),
        Some(Zone::Command) => label.push_str(" from the command zone"),
        Some(Zone::Battlefield | Zone::Stack) | None => {}
    }
    Some(label)
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn ability_cost_text(state: &GameState, cost: &engine::types::ability::AbilityCost) -> String {
    use engine::types::ability::AbilityCost;

    match cost {
        AbilityCost::Mana { cost } => {
            let printed = mana_cost_text(cost);
            if printed.is_empty() {
                "its mana cost".to_string()
            } else {
                printed
            }
        }
        AbilityCost::Tap => "{T}".to_string(),
        AbilityCost::Untap => "{Q}".to_string(),
        // CR 602.1a: an activation cost of several parts is printed as its
        // parts in order ("{2}, Discard this card").
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(|cost| ability_cost_text(state, cost))
            .collect::<Vec<_>>()
            .join(", "),
        AbilityCost::Discard {
            self_scope: engine::types::ability::DiscardSelfScope::SourceCard,
            ..
        } => "Discard this card".to_string(),
        AbilityCost::PayLife {
            amount: engine::types::ability::QuantityExpr::Fixed { value },
        } => format!("Pay {value} life"),
        // Described from the cost's own fields.
        other @ (AbilityCost::ManaDynamic { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Sacrifice(..)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. }) => serde_json::to_value(other)
            .map(|value| describe_tagged(state, &value))
            .unwrap_or_else(|_| "a cost".to_string()),
    }
}

/// `Volatile Fault's activated ability: Destroy target ...` for the spell,
/// ability or trigger a decision belongs to: the cast or activation in
/// progress, the trigger choosing targets, or the source of the spell or
/// ability resolving. `None` for a decision that belongs to none (priority,
/// combat declarations).
fn decision_subject(state: &GameState) -> Option<String> {
    use engine::types::game_state::WaitingFor;

    let pending = match &state.waiting_for {
        WaitingFor::TriggerTargetSelection {
            source_id,
            description,
            ..
        } => {
            // CR 111.7 + CR 400.7: a token (or a copy) whose trigger is
            // choosing targets may already have ceased to exist. The name
            // latched as it triggered still says whose trigger it is
            // (CR 113.7a), and the trigger's latched text says what it does
            // even with no name at all.
            let source = source_id
                .and_then(|id| constructing_source_name(state, id))
                .filter(|name| !name.is_empty());
            if source.is_none() && description.is_none() {
                return None;
            }
            let subject = match source {
                Some(source) => format!("{source}'s triggered ability"),
                None => "a triggered ability".to_string(),
            };
            return Some(with_text(subject, description.as_deref()));
        }
        // CR 602.2b + CR 700.2a: an activated ability's modes are chosen as it
        // is activated, before the activation holds a pending cast; a
        // triggered ability's as it is put on the stack (CR 603.3c).
        WaitingFor::AbilityModeChoice {
            source_id,
            is_activated,
            ability_index,
            ..
        } => {
            let name = constructing_source_name(state, *source_id)?;
            return Some(match (*is_activated, *ability_index) {
                (true, Some(index)) => {
                    activated_ability_subject(state, &name, *source_id, index, None)
                }
                (true, None) => format!("{name}'s activated ability"),
                (false, _) => format!("{name}'s triggered ability"),
            });
        }
        // CR 601.2g + CR 601.2h: mana payment does not embed its cast; the cast being
        // paid for is the state's pending cast. A Phyrexian mana choice (CR 107.4f)
        // is made while paying it, as is an assist (CR 702.132a).
        WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::PhyrexianPayment { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. } => state.pending_cast.as_deref()?,
        // CR 601.2d: a division among announced targets is announced as the
        // spell is cast; CR 603.3d: a triggered ability announces it as it is
        // put on the stack, with no pending cast.
        WaitingFor::DistributeAmong {
            scope: DistributionScope::AnnouncedTargets,
            ..
        } => match (state.pending_cast.as_deref(), state.pending_trigger.as_deref()) {
            (Some(pending), _) => pending,
            (None, Some(trigger)) => {
                let subject = match constructing_source_name(state, trigger.source_id) {
                    Some(source) => format!("{source}'s triggered ability"),
                    None => "a triggered ability".to_string(),
                };
                return Some(with_text(subject, trigger.description.as_deref()));
            }
            (None, None) => return None,
        },
        // CR 608.2d: a division among candidates the resolving ability found.
        WaitingFor::DistributeAmong {
            scope: DistributionScope::ResolutionCandidates { pending_effect },
            ..
        } => return resolving_source_name(state, pending_effect.source_id),
        // A cost paid for a spell or ability, by what it is paid for.
        WaitingFor::PayCost { resume, .. } => match resume {
            CostResume::Spell { spell } | CostResume::SpellCost { spell, .. } => spell.as_ref(),
            CostResume::ManaAbility { mana_ability } => {
                return mana_ability_subject(state, mana_ability)
            }
            CostResume::TeamTapPayment { ability, .. } => {
                return resolving_source_name(state, ability.source_id)
            }
            // CR 116.2b: turning a face-down permanent face up.
            CostResume::TurnFaceUp { source, .. } => {
                return known_name(state, source.object_id)
            }
            // The resolving spell or ability is not recorded with the cost.
            CostResume::Resolution => return None,
        },
        // CR 701.59a: evidence is collected for what records it.
        WaitingFor::CollectEvidenceChoice { resume, .. } => match resume.as_ref() {
            CollectEvidenceResume::Casting { pending_cast, .. } => pending_cast.as_ref(),
            CollectEvidenceResume::Effect { pending_ability } => {
                return resolving_source_name(state, pending_ability.source_id)
            }
            CollectEvidenceResume::Resolution { source_id } => {
                return resolving_source_name(state, *source_id)
            }
            CollectEvidenceResume::ManaAbility {
                pending_mana_ability,
            } => return mana_ability_subject(state, pending_mana_ability),
        },
        // CR 701.42a: meld is an instruction of one card in the pair.
        WaitingFor::MeldPairChoice { choices, .. } => {
            return choices
                .first()
                .and_then(|choice| resolving_source_name(state, choice.source_id))
        }
        WaitingFor::MeldAttackTargetChoice { context, .. } => {
            return resolving_source_name(state, context.source_id)
        }
        // The prompts the engine classifies as carrying a cast in progress.
        WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::ModeChoice { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. } => state.waiting_for.pending_cast_ref()?,
        // CR 601.2a + CR 601.2b: the card being cast chooses its face, its
        // permanent type, its alternative cost or its casting variant before the
        // cast holds a pending cast. CR 702.94a: a miracle card is revealed as
        // it is drawn.
        WaitingFor::ChoosePermanentTypeSlot { object_id, .. }
        | WaitingFor::ModalFaceChoice { object_id, .. }
        | WaitingFor::AlternativeCastChoice { object_id, .. }
        | WaitingFor::CastingVariantChoice { object_id, .. }
        | WaitingFor::MiracleReveal { object_id, .. } => return known_name(state, *object_id),
        // CR 602.2b + CR 601.2h: mana-ability costs are paid during activation.
        // CR 605.3b: the ability resolves immediately afterward. The source
        // identifies both its payment prompts and its resolution prompts.
        WaitingFor::PayManaAbilityMana {
            pending_mana_ability,
            ..
        }
        | WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        }
        | WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ManaAbility(pending_mana_ability),
            ..
        } => return mana_ability_subject(state, pending_mana_ability),
        WaitingFor::RevealChoice {
            pending_mana_ability,
            ..
        } => {
            return pending_mana_ability
                .as_deref()
                .and_then(|pending| mana_ability_subject(state, pending))
        }
        WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ResolvingEffect(ability),
            ..
        } => return resolving_source_name(state, ability.source_id),
        // CR 702.6a + CR 702.122a + CR 702.171a + CR 702.184a: equip, crew,
        // saddle and station are activated abilities of the permanent that
        // asks for the creatures or the target.
        WaitingFor::EquipTarget {
            equipment_id: source_id,
            ..
        }
        | WaitingFor::CrewVehicle {
            vehicle_id: source_id,
            ..
        }
        | WaitingFor::SaddleMount {
            mount_id: source_id,
            ..
        }
        | WaitingFor::StationTarget {
            spacecraft_id: source_id,
            ..
        }
        // CR 701.43a + CR 702.154a: an attacker is exerted, or enlists, as it
        // attacks.
        | WaitingFor::ExertChoice {
            attacker: source_id,
            ..
        }
        | WaitingFor::EnlistChoice {
            attacker: source_id,
            ..
        }
        // CR 510.1a: each attacking or blocking creature assigns its own
        // combat damage.
        | WaitingFor::AssignCombatDamage {
            attacker_id: source_id,
            ..
        }
        | WaitingFor::AssignBlockerDamage {
            blocker_id: source_id,
            ..
        }
        // CR 702.140c + CR 702.99a: a mutating spell merges as it resolves; a
        // cipher spell encodes itself as it resolves.
        | WaitingFor::MutateMergeChoice {
            merging_id: source_id,
            ..
        }
        | WaitingFor::CipherEncodeChoice {
            card_id: source_id,
            ..
        }
        // CR 310.9a: a battle's controller chooses its protector as it enters.
        | WaitingFor::BattleProtectorChoice {
            battle_id: source_id,
            ..
        }
        | WaitingFor::ChooseRoomDoor {
            object_id: source_id,
            ..
        }
        | WaitingFor::SpecializeColor {
            object_id: source_id,
            ..
        }
        | WaitingFor::SecretAgendaChoice {
            object_id: source_id,
            ..
        }
        | WaitingFor::HeroEventChoice {
            event_id: source_id,
            ..
        } => return known_name(state, *source_id),
        // CR 608.2g: a cast offered mid-resolution (Toshiro Umezawa's) belongs to
        // the resolving ability's source.
        WaitingFor::CastOffer { kind, .. } => {
            return cast_offer_source(kind).and_then(|id| resolving_source_name(state, id))
        }
        // CR 608.2: a choice made while a spell or ability resolves belongs to
        // its source.
        WaitingFor::CopyTargetChoice { source_id, .. }
        | WaitingFor::ExploreChoice { source_id, .. }
        | WaitingFor::ReturnAsAuraTarget { source_id, .. }
        | WaitingFor::ChooseTokenHost { source_id, .. }
        | WaitingFor::RippleRevealChoice { source_id, .. }
        | WaitingFor::RippleBottomOrder { source_id, .. }
        | WaitingFor::RevealUntilBottomOrder { source_id, .. }
        | WaitingFor::DigBottomOrder { source_id, .. }
        | WaitingFor::SearchPartitionChoice { source_id, .. }
        | WaitingFor::OutsideGameChoice { source_id, .. }
        | WaitingFor::ChooseFromZoneChoice { source_id, .. }
        | WaitingFor::EmpowerJaceChoice { source_id, .. }
        | WaitingFor::MemberOrderChoice { source_id, .. }
        | WaitingFor::ChooseOneOfBranch { source_id, .. }
        | WaitingFor::ConniveDiscard { source_id, .. }
        | WaitingFor::DiscardChoice { source_id, .. }
        | WaitingFor::EffectZoneChoice { source_id, .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { source_id, .. }
        | WaitingFor::ManifestDreadChoice { source_id, .. }
        | WaitingFor::SpellbookDraft { source_id, .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { source_id, .. }
        | WaitingFor::PairChoice { source_id, .. }
        | WaitingFor::TributeChoice { source_id, .. }
        | WaitingFor::RevealUntilKeptChoice { source_id, .. }
        | WaitingFor::PopulateChoice { source_id, .. }
        | WaitingFor::PhysicalContest { source_id, .. }
        | WaitingFor::VoteChoice { source_id, .. }
        | WaitingFor::SeparatePilesChooseOpponent { source_id, .. }
        | WaitingFor::SeparatePilesPartition { source_id, .. }
        | WaitingFor::SeparatePilesChoice { source_id, .. }
        | WaitingFor::CategoryChoice { source_id, .. }
        | WaitingFor::EachPlayerCopyChosenSelection { source_id, .. }
        | WaitingFor::KeepWithinTotalPowerChoice { source_id, .. }
        | WaitingFor::KeepExactPermanentsChoice { source_id, .. }
        | WaitingFor::PayAmountChoice { source_id, .. } => {
            return resolving_source_name(state, *source_id)
        }
        // CR 113.7a: a triggered ability exists independently of its source.
        // The name the engine latched as the prompt was raised still names it
        // after the source changed (a Clone that copied Solemn Simulacrum is
        // Clone again in the graveyard). The engine says when the source has
        // no name (CR 708.2a) and when its visible name stands in for one the
        // viewer can't see (CR 400.2, a pregame offer from a hand, CR 103.6).
        WaitingFor::OptionalEffectChoice {
            source_id,
            source_display_name,
            ..
        }
        | WaitingFor::OpponentMayChoice {
            source_id,
            source_display_name,
            ..
        } => {
            use engine::game::triggers::StackSourceName;
            return match engine::game::triggers::optional_prompt_source_name(
                state,
                *source_id,
                source_display_name.get().as_deref(),
            ) {
                StackSourceName::Named(name) => {
                    Some(one_line(name)).filter(|name| !name.is_empty())
                }
                StackSourceName::Nameless => None,
                StackSourceName::Unrecorded => known_name(state, *source_id),
            };
        }
        WaitingFor::DigChoice { source_id, .. }
        | WaitingFor::DigRestSplitChoice { source_id, .. }
        | WaitingFor::CopyRetarget {
            effect_source_id: source_id,
            ..
        } => return source_id.and_then(|id| resolving_source_name(state, id)),
        // CR 608.2: the resolving ability these prompts hold names their source.
        WaitingFor::MultiTargetSelection {
            pending_ability: ability,
            ..
        }
        | WaitingFor::RemoveCountersChoice {
            pending_effect: ability,
            ..
        }
        // CR 122.5 + CR 608.2d: its `source_id` is the creature the counters
        // move from; the ability moving them is the held one.
        | WaitingFor::MoveCountersDistribution {
            pending_effect: ability,
            ..
        }
        | WaitingFor::RepeatDecision { ability, .. }
        | WaitingFor::ClashChooseOpponent { ability, .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { ability, .. } => {
            return resolving_source_name(state, ability.source_id)
        }
        // CR 118.12a + CR 702.21a: "unless" costs (Mana Leak, ward) belong to the ability that
        // imposes them.
        WaitingFor::UnlessPayment { pending_effect, .. }
        | WaitingFor::UnlessPaymentChooseCost { pending_effect, .. }
        | WaitingFor::WardDiscardChoice { pending_effect, .. }
        | WaitingFor::UnlessBlightChoice { pending_effect, .. }
        | WaitingFor::WardSacrificeChoice { pending_effect, .. }
        | WaitingFor::UnlessBounceChoice { pending_effect, .. } => {
            return resolving_source_name(state, pending_effect.ability.source_id)
        }
        // The source's name, latched as the prompt was raised (Conspiracy's
        // "as this enchantment enters, choose a creature type").
        WaitingFor::NamedChoice { source, .. } => {
            return source
                .as_ref()
                .map(|source| one_line(&source.prompt.display_name))
        }
        WaitingFor::OpponentGuess { source, .. } => {
            return Some(one_line(&source.prompt.display_name))
        }
        // One source's optional ("you may") replacement offered as accept or
        // decline (Clone's "you may have this creature enter as a copy").
        WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::OptionalBranch,
            candidates,
            ..
        } => {
            return candidates
                .first()
                .and_then(|candidate| known_name(state, candidate.source_id))
        }
        // CR 608.2c: these prompts hold only the cards they move or offer, and
        // an instruction of the spell or ability resolving asks for them (Opt's
        // "Scry 1", Consider's "Surveil 1"), so that spell or ability names
        // them. Asked for outside a resolution (a draw replaced in the draw
        // step), nothing is resolving and they name nothing.
        WaitingFor::ScryChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::TimeTravelChoice { .. } => {
            return state
                .resolving_stack_entry
                .as_ref()
                .and_then(|entry| resolving_source_name(state, entry.source_id))
        }
        // Decisions this rendering gives no subject: turn structure, game
        // setup and combat declarations, choices a game rule asks for (the
        // legend rule, a commander's zone), and choices whose prompt holds
        // only the objects it moves or offers (entering attacking or
        // blocking). Some of these can be asked for while a spell or ability
        // resolves (keeping a coin flip or die roll, a damage source, a
        // dungeon room, a Ring-bearer, a behold choice); their prompt doesn't
        // record what is asking, and none is named for them here.
        WaitingFor::Priority { .. }
        | WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::GameOver { .. }
        // CR 616.1: replacements from several sources, ordered or chosen
        // between, each named by its own option.
        | WaitingFor::ReplacementChoice {
            kind:
                ReplacementChoiceKind::Order
                | ReplacementChoiceKind::SearchFoundDestination
                | ReplacementChoiceKind::DamageBatch,
            ..
        }
        // CR 614.9: a shared damage redirect divided among the damage it
        // replaces, each row naming its own source.
        | WaitingFor::DistributeAmong {
            scope: DistributionScope::DamageReplacement { .. },
            ..
        }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. } => return None,
    };
    // CR 400.7 + CR 602.2a: a source that left its zone mid-cast (sacrificed as
    // a cost) still names the ability by the incarnation it was announced from,
    // else by its last known name.
    let name = pinned_source_name(
        state,
        pending.object_id,
        pending
            .ability
            .announced_source_incarnation
            .or(pending.ability.source_incarnation),
    )?;
    match pending.activation_ability_index {
        Some(index) => Some(activated_ability_subject(
            state,
            &name,
            pending.object_id,
            index,
            pending.ability.description.as_deref(),
        )),
        None => Some(with_text(name, pending.ability.description.as_deref())),
    }
}

/// CR 113.7a + CR 603.3c + CR 603.3d: the source of a triggered ability being
/// put on the stack is named by the name latched as it triggered (a Clone that
/// copied Perilous Myr and died is Clone again in the graveyard); any other
/// source by its known name.
fn constructing_source_name(state: &GameState, source_id: ObjectId) -> Option<String> {
    use engine::game::triggers::StackSourceName;
    match engine::game::triggers::constructing_trigger_source_name(state, source_id) {
        StackSourceName::Named(name) => Some(one_line(name)).filter(|name| !name.is_empty()),
        // CR 708.2a: triggered face down, it has no name to borrow from its face.
        StackSourceName::Nameless => None,
        StackSourceName::Unrecorded => known_name(state, source_id),
    }
}

/// CR 113.7a: the source of a resolving triggered ability is named by the
/// name it latched as it triggered; of a resolving activated ability, by the
/// source incarnation it was announced from, live or last known (CR 400.7 +
/// CR 608.2h). Either way a Clone that copied Toshiro Umezawa or Merfolk
/// Looter and died is named by the card it copied, though it is Clone again
/// in the graveyard. Any other source is named by its known name.
fn resolving_source_name(state: &GameState, source_id: ObjectId) -> Option<String> {
    use engine::game::triggers::StackSourceName;
    match engine::game::triggers::resolving_stack_source_name(state, source_id) {
        StackSourceName::Named(name) => Some(one_line(name)).filter(|name| !name.is_empty()),
        // CR 708.2a + CR 708.9: activated face down, and still face down or since
        // departed, it has no name to borrow from its face. Turned face up in
        // place it is still that object, and the engine names it (CR 708.8).
        StackSourceName::Nameless => None,
        StackSourceName::Unrecorded => known_name(state, source_id),
    }
}

/// CR 602.2: `name`'s activated ability at `index`, with the text the
/// activation records or else its definition's.
fn activated_ability_subject(
    state: &GameState,
    name: &str,
    source_id: ObjectId,
    index: usize,
    recorded_text: Option<&str>,
) -> String {
    let ability = engine::game::casting::activated_ability_definitions(state, source_id)
        .into_iter()
        .find_map(|(position, ability)| (position == index).then_some(ability));
    let text = recorded_text
        .map(str::to_string)
        .or_else(|| ability.as_ref().and_then(ability_text));
    let kind = match ability
        .as_ref()
        .filter(|_| text.is_none())
        .and_then(|ability| granted_ability_label(state, ability))
    {
        Some(label) => format!("{name}'s {label} ability"),
        None => format!("{name}'s activated ability"),
    };
    with_text(kind, text.as_deref())
}

/// CR 400.7 + CR 602.2a: an activation's source, named by the incarnation it
/// was announced from (live while that incarnation is current, else its last
/// known name), or else by its known name.
fn pinned_source_name(
    state: &GameState,
    source_id: ObjectId,
    incarnation: Option<u64>,
) -> Option<String> {
    use engine::game::triggers::StackSourceName;
    match incarnation.map(|incarnation| {
        engine::game::triggers::incarnation_display_name(state, source_id, incarnation)
    }) {
        Some(StackSourceName::Named(name)) => Some(one_line(name)).filter(|name| !name.is_empty()),
        // CR 708.2a + CR 708.9: announced face down, and still face down or since
        // departed, it has no name to borrow from its face (CR 708.8 aside).
        Some(StackSourceName::Nameless) => None,
        Some(StackSourceName::Unrecorded) | None => known_name(state, source_id),
    }
}

/// A mana ability being activated, named by its source as it was announced
/// (CR 113.7a + CR 400.7: a source sacrificed to pay for it keeps that name)
/// and, when the activation recorded its definition, its text.
fn mana_ability_subject(state: &GameState, pending: &PendingManaAbility) -> Option<String> {
    let name = pinned_source_name(
        state,
        pending.source_id,
        pending.announced_source_incarnation,
    )?;
    let recorded_text = pending
        .ability_snapshot
        .as_ref()
        .and_then(|ability| ability.description.as_deref());
    Some(match pending.ability_index {
        Some(index) => {
            activated_ability_subject(state, &name, pending.source_id, index, recorded_text)
        }
        None => with_text(format!("{name}'s mana ability"), recorded_text),
    })
}

/// The object a cast offer comes from: the card whose own ability offers it
/// (adventure, miracle, madness), the spell whose cascade, discover or ripple
/// found the card, or (CR 608.2g) the spell or ability whose resolution lets
/// its controller cast (Invoke Calamity's free-cast window, Toshiro Umezawa's
/// graveyard cast). A paradigm offer comes from no one source.
fn cast_offer_source(kind: &CastOfferKind) -> Option<ObjectId> {
    match kind {
        CastOfferKind::Adventure { object_id, .. }
        | CastOfferKind::Miracle { object_id, .. }
        | CastOfferKind::Madness { object_id, .. } => Some(*object_id),
        CastOfferKind::Cascade { source_id, .. }
        | CastOfferKind::Discover { source_id, .. }
        | CastOfferKind::Ripple { source_id, .. } => Some(*source_id),
        CastOfferKind::FreeCastWindow { face_policy, .. } => Some(face_policy.source_id),
        CastOfferKind::GraveyardPaidCast { cleanup, .. } => Some(cleanup.source_id),
        CastOfferKind::Paradigm { .. } => None,
    }
}

/// Characters of ability text kept in one decision line.
const ABILITY_TEXT_BUDGET: usize = 320;

fn with_text(subject: String, text: Option<&str>) -> String {
    match text.map(one_line).filter(|text| !text.is_empty()) {
        Some(text) => format!("{subject}: {}", clamp_text(&text, ABILITY_TEXT_BUDGET)),
        None => subject,
    }
}

/// Apply `render` to every number in `value`, preserving array structure.
fn map_scalars(value: &Value, render: impl Fn(u64) -> String + Copy) -> String {
    match value {
        Value::Number(number) => number.as_u64().map_or_else(|| number.to_string(), render),
        Value::Array(items) => items
            .iter()
            .map(|item| map_scalars(item, render))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => "none".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::types::identifiers::CardId;

    fn empty_state() -> GameState {
        GameState::default()
    }

    #[test]
    fn a_unit_variant_renders_as_its_verb_alone() {
        assert_eq!(
            describe_action(&empty_state(), PlayerId(0), &GameAction::PassPriority),
            "Pass Priority"
        );
    }

    #[test]
    fn a_payload_variant_lists_its_fields_in_a_stable_order() {
        let action = GameAction::PlayLand {
            object_id: ObjectId(7),
            card_id: CardId(3),
        };
        let state = empty_state();
        let rendered = describe_action(&state, PlayerId(0), &action);
        assert_eq!(rendered, describe_action(&state, PlayerId(0), &action));
        // The card id is left out: it indexes the card database, not the
        // object table, and the object id beside it names the card.
        assert_eq!(rendered, "Play Land (Object ID: object #7)");
    }

    /// Issue #10997: a cast option printed the card database's id and the
    /// engine's payment mode (`Card ID: 100, ..., Payment Mode: Type Auto`).
    #[test]
    fn a_cast_leaves_out_its_card_id_and_payment_mode() {
        let board = board();
        let cast = described(
            &board,
            GameAction::CastSpell {
                object_id: board.bolt,
                card_id: CardId(board.bolt.0),
                targets: vec![],
                payment_mode: Default::default(),
            },
        );
        assert_eq!(
            cast,
            "Cast Spell (Object ID: Lightning Bolt (hand, owned by You))"
        );
    }

    /// Every action on one object leads with that object's name — including
    /// mana-source actions, so an artifact a seat can tap for mana reads as
    /// that artifact rather than as an anonymous payload.
    #[test]
    fn the_primary_object_comes_from_the_engines_source_object_authority() {
        use engine::game::create_object;
        use engine::types::mana::ManaType;
        use engine::types::player::PlayerId;
        use engine::types::zones::Zone;

        let mut state = empty_state();
        let rock = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mind Stone".to_string(),
            Zone::Battlefield,
        );
        let action = GameAction::TapForConvoke {
            object_id: rock,
            mana_type: ManaType::Colorless,
        };
        assert_eq!(
            primary_object_name(&state, &action).as_deref(),
            Some("Mind Stone")
        );
        assert_eq!(primary_object_name(&state, &GameAction::PassPriority), None);
    }

    #[test]
    fn tagged_values_describe_as_their_variant_and_fields() {
        let state = empty_state();
        let internal = serde_json::json!({ "type": "AtNextPhase", "phase": "End" });
        assert_eq!(
            describe_tagged(&state, &internal),
            "At Next Phase (Phase: End)"
        );
        let adjacent = serde_json::json!({ "type": "WhenLeavesPlay", "data": { "object_id": 9 } });
        assert_eq!(
            describe_tagged(&state, &adjacent),
            "When Leaves Play (Object ID: object #9)"
        );
        assert_eq!(
            describe_tagged(&state, &serde_json::json!("EndOfTurn")),
            "End Of Turn"
        );
    }

    #[test]
    fn identifier_humanization_keeps_the_id_convention() {
        assert_eq!(humanize_identifier("source_id"), "Source ID");
        assert_eq!(humanize_identifier("CastSpell"), "Cast Spell");
        assert_eq!(
            humanize_identifier("card_instance_ids"),
            "Card Instance IDs"
        );
    }

    /// CR 702.66a: a delve payment exiles a graveyard card. It must not read
    /// as convoke, which taps a permanent.
    #[test]
    fn a_delve_payment_reads_as_delve_and_a_convoke_tap_as_convoke() {
        use engine::game::create_object;
        use engine::types::mana::ManaType;

        let mut state = empty_state();
        let fuel = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Urban Evolution".to_string(),
            Zone::Graveyard,
        );
        let elf = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        let tap = |object_id| GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        };
        let delve = describe_action(&state, PlayerId(0), &tap(fuel));
        assert_eq!(
            delve,
            "Exile Urban Evolution (graveyard, owned by You) for delve (pays {1})"
        );
        assert!(!delve.contains("Convoke"), "{delve}");
        assert!(describe_action(&state, PlayerId(0), &tap(elf)).starts_with("Tap For Convoke"));
    }

    /// A target choice names what is choosing the targets: the activation in
    /// progress, or the trigger and its text.
    #[test]
    fn a_target_choice_names_the_ability_it_is_for() {
        use engine::game::create_object;
        use engine::types::ability::{AbilityDefinition, AbilityKind, Effect, ResolvedAbility};
        use engine::types::game_state::{PendingCast, WaitingFor};
        use engine::types::mana::ManaCost;
        use engine::types::player::PlayerId;
        use std::sync::Arc;

        let mut state = empty_state();
        assert_eq!(
            describe_decision(&state),
            describe_waiting_for(&state.waiting_for)
        );

        let fault = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Volatile Fault".to_string(),
            Zone::Battlefield,
        );
        let text =
            "{1}, {T}, Sacrifice this land: Destroy target nonbasic land an opponent controls. \
             That player may search their library for a basic land card, put it onto the \
             battlefield, then shuffle. You create a Treasure token.";
        let mut definition = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
        );
        definition.description = Some(text.to_string());
        state.objects.get_mut(&fault).expect("created").abilities = Arc::new(vec![definition]);
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            Vec::new(),
            fault,
            PlayerId(0),
        );
        let mut pending = PendingCast::new(fault, CardId(1), ability, ManaCost::zero());
        pending.activation_ability_index = Some(0);
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast: Box::new(pending),
            target_slots: Vec::new(),
            mode_labels: Vec::new(),
            selection: Default::default(),
        };
        assert_eq!(
            describe_decision(&state),
            format!("Target Selection for Volatile Fault's activated ability: {text}")
        );

        let roc = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Aetherstorm Roc".to_string(),
            Zone::Battlefield,
        );
        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: PlayerId(0),
            trigger_controller: None,
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: Vec::new(),
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: Default::default(),
            source_id: Some(roc),
            description: Some(
                "Whenever this creature attacks, you may pay {E}{E}. If you do, put a +1/+1 \
                 counter on it and tap up to one target creature defending player controls."
                    .to_string(),
            ),
        };
        assert_eq!(
            describe_decision(&state),
            "Trigger Target Selection for Aetherstorm Roc's triggered ability: Whenever this \
             creature attacks, you may pay {E}{E}. If you do, put a +1/+1 counter on it and tap \
             up to one target creature defending player controls."
        );
    }

    /// A token's dies trigger chooses its targets after the token has ceased
    /// to exist (CR 111.7): the trigger's own text still names what is
    /// choosing targets.
    #[test]
    fn a_trigger_from_a_vanished_token_still_names_its_text() {
        use engine::game::create_object;
        use engine::types::game_state::WaitingFor;
        use engine::types::player::PlayerId;

        let mut state = empty_state();
        let token = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Devil".to_string(),
            Zone::Battlefield,
        );
        state.objects.remove(&token);
        state.lki_cache.remove(&token);
        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: PlayerId(0),
            trigger_controller: None,
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: Vec::new(),
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: Default::default(),
            source_id: Some(token),
            description: Some("When this token dies, it deals 1 damage to any target.".to_string()),
        };
        assert_eq!(
            decision_subject(&state).as_deref(),
            Some("a triggered ability: When this token dies, it deals 1 damage to any target.")
        );
    }

    /// CR 608.2c: a scry asked for while nothing is resolving belongs to no
    /// spell or ability, and names none.
    #[test]
    fn a_scry_outside_a_resolution_names_nothing() {
        use engine::types::game_state::WaitingFor;
        use engine::types::player::PlayerId;

        let mut state = empty_state();
        state.waiting_for = WaitingFor::ScryChoice {
            player: PlayerId(0),
            cards: Vec::new(),
        };
        assert_eq!(decision_subject(&state), None);
    }

    /// CR 601.2b + CR 702.157a: a repeatable optional cost says which cost,
    /// how many times it has been paid, and what each answer does.
    #[test]
    fn an_optional_cost_prompt_names_the_cost_and_the_payments_so_far() {
        use engine::game::create_object;
        use engine::types::ability::{
            AbilityCost, AdditionalCost, AdditionalCostOrigin, AdditionalCostRepeatability, Effect,
            ResolvedAbility,
        };
        use engine::types::game_state::{PendingCast, WaitingFor};
        use engine::types::mana::ManaCost;
        use engine::types::player::PlayerId;

        let mut state = empty_state();
        let squadron = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Securitron Squadron".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            Vec::new(),
            squadron,
            PlayerId(0),
        );
        let squad = AbilityCost::Mana {
            cost: ManaCost::generic(3),
        };
        let prompt = |times_kicked| WaitingFor::OptionalCostChoice {
            player: PlayerId(0),
            cost: AdditionalCost::Optional {
                cost: squad.clone(),
                repeatability: AdditionalCostRepeatability::Repeatable,
                printed_additional_cost_ordinal: None,
            },
            times_kicked,
            origin: AdditionalCostOrigin::Squad,
            gift_kind: None,
            pending_cast: Box::new(PendingCast::new(
                squadron,
                CardId(1),
                ability.clone(),
                ManaCost::generic(5),
            )),
        };
        let pay = GameAction::DecideOptionalCost { index: 0 };
        let skip = GameAction::DecideOptionalCost { index: 1 };

        state.waiting_for = prompt(0);
        assert_eq!(
            describe_decision(&state),
            "Optional Cost Choice for Securitron Squadron — offered: squad {3}, not paid yet"
        );
        assert_eq!(describe_action(&state, PlayerId(0), &pay), "Pay squad {3}");
        assert_eq!(
            describe_action(&state, PlayerId(0), &skip),
            "Don't pay squad {3}"
        );

        state.waiting_for = prompt(2);
        assert_eq!(
            describe_decision(&state),
            "Optional Cost Choice for Securitron Squadron — offered: squad {3}, paid 2 times so far"
        );
        assert_eq!(
            describe_action(&state, PlayerId(0), &pay),
            "Pay squad {3} again"
        );
        assert_eq!(
            describe_action(&state, PlayerId(0), &skip),
            "Stop paying squad {3}"
        );
    }

    fn optional_cost_prompt(
        state: &mut GameState,
        name: &str,
        cost: engine::types::ability::AdditionalCost,
        origin: engine::types::ability::AdditionalCostOrigin,
        gift_kind: Option<engine::types::keywords::GiftKind>,
    ) {
        use engine::game::create_object;
        use engine::types::ability::{Effect, ResolvedAbility};
        use engine::types::game_state::{PendingCast, WaitingFor};
        use engine::types::mana::ManaCost;

        let spell = create_object(state, CardId(1), PlayerId(0), name.to_string(), Zone::Stack);
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            Vec::new(),
            spell,
            PlayerId(0),
        );
        state.waiting_for = WaitingFor::OptionalCostChoice {
            player: PlayerId(0),
            cost,
            times_kicked: 0,
            origin,
            gift_kind,
            pending_cast: Box::new(PendingCast::new(
                spell,
                CardId(1),
                ability,
                ManaCost::generic(1),
            )),
        };
    }

    /// CR 702.174a: a gift is promised, and the prompt names what is
    /// promised rather than its {0} cost.
    #[test]
    fn a_gift_prompt_names_the_promised_gift() {
        use engine::types::ability::{
            AbilityCost, AdditionalCost, AdditionalCostOrigin, AdditionalCostRepeatability,
        };
        use engine::types::keywords::GiftKind;
        use engine::types::mana::ManaCost;

        let mut state = empty_state();
        optional_cost_prompt(
            &mut state,
            "Into the Flood Maw",
            AdditionalCost::Optional {
                cost: AbilityCost::Mana {
                    cost: ManaCost::zero(),
                },
                repeatability: AdditionalCostRepeatability::Once,
                printed_additional_cost_ordinal: None,
            },
            AdditionalCostOrigin::Gift,
            Some(GiftKind::TappedFish),
        );
        assert_eq!(
            describe_decision(&state),
            "Optional Cost Choice for Into the Flood Maw — offered: gift a tapped Fish"
        );
        let decide = |index| {
            describe_action(
                &state,
                PlayerId(0),
                &GameAction::DecideOptionalCost { index },
            )
        };
        assert_eq!(decide(0), "Promise gift a tapped Fish");
        assert_eq!(decide(1), "Don't promise gift a tapped Fish");
    }

    /// CR 601.2b: "[cost A] or [cost B]" offers each cost at its own index,
    /// and a required cost offers only its payment.
    #[test]
    fn choice_and_required_costs_name_each_payment() {
        use engine::types::ability::{
            AbilityCost, AdditionalCost, AdditionalCostOrigin, QuantityExpr,
        };
        use engine::types::mana::ManaCost;

        let life = |value| AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value },
        };
        let mana = AbilityCost::Mana {
            cost: ManaCost::generic(2),
        };
        let mut state = empty_state();
        // Redirect Lightning: "pay 5 life or pay {2}".
        optional_cost_prompt(
            &mut state,
            "Redirect Lightning",
            AdditionalCost::Choice(vec![life(5), mana]),
            AdditionalCostOrigin::Printed,
            None,
        );
        let decide = |state: &GameState, index| {
            describe_action(
                state,
                PlayerId(0),
                &GameAction::DecideOptionalCost { index },
            )
        };
        assert_eq!(decide(&state, 0), "Pay 5 life");
        assert_eq!(decide(&state, 1), "Pay {2}");
        assert!(
            describe_decision(&state).ends_with("— offered: Pay 5 life or {2}"),
            "{}",
            describe_decision(&state)
        );

        // The engine pays a required additional cost without prompting, so no
        // printed card reaches this prompt today; Fumarole's "pay 3 life" is
        // the nearest printed cost. The label still covers the shape.
        optional_cost_prompt(
            &mut state,
            "Fumarole",
            AdditionalCost::Required(life(3)),
            AdditionalCostOrigin::Printed,
            None,
        );
        assert_eq!(decide(&state, 0), "Pay 3 life");
        assert!(
            !decide(&state, 1).starts_with("Pay"),
            "{}",
            decide(&state, 1)
        );
    }

    /// CR 602.1: a granted activated ability with no rules text (Equip from a
    /// keyword) is named by its keyword and cost, never by its index.
    #[test]
    fn a_granted_activation_is_named_by_its_keyword_and_cost() {
        use engine::game::create_object;
        use engine::types::ability::{AbilityCost, DiscardSelfScope, QuantityExpr};
        use engine::types::keywords::Keyword;
        use engine::types::mana::ManaCost;

        let mut state = empty_state();
        let sword = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&sword)
            .expect("created")
            .keywords
            .push(Keyword::Equip(ManaCost::generic(1)));
        let index = state.objects[&sword].abilities.len();
        let equip = GameAction::ActivateAbility {
            source_id: sword,
            ability_index: index,
            payment_mode: Default::default(),
        };
        let described = describe_action(&state, PlayerId(0), &equip);
        assert!(described.contains("Equip ({1})"), "{described}");
        assert!(
            !described.contains(&format!("Ability Index: {index}")),
            "{described}"
        );

        // Cycling's synthesized cost reads as printed.
        let cycling = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(2),
                },
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: Default::default(),
                    self_scope: DiscardSelfScope::SourceCard,
                },
            ],
        };
        assert_eq!(
            ability_cost_text(&state, &cycling),
            "{2}, Discard this card"
        );
    }

    /// CR 601.2g + CR 601.2h: mana payment names the activation it pays for,
    /// a granted ability with no text by its keyword and cost (CR 702.6a),
    /// and a source that has left its zone by its last known name (CR 400.7).
    #[test]
    fn mana_payment_names_the_activation_it_pays_for() {
        use engine::game::create_object;
        use engine::types::ability::{Effect, ResolvedAbility};
        use engine::types::game_state::{PendingCast, WaitingFor};
        use engine::types::keywords::Keyword;
        use engine::types::mana::ManaCost;

        let mut state = empty_state();
        let sword = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&sword)
            .expect("created")
            .keywords
            .push(Keyword::Equip(ManaCost::generic(1)));
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            Vec::new(),
            sword,
            PlayerId(0),
        );
        let mut pending = PendingCast::new(sword, CardId(1), ability, ManaCost::generic(1));
        pending.activation_ability_index = Some(state.objects[&sword].abilities.len());
        state.pending_cast = Some(Box::new(pending));
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };
        let base = describe_waiting_for(&state.waiting_for);
        assert_eq!(
            describe_decision(&state),
            format!("{base} for Bonesplitter's Equip ({{1}}) ability")
        );

        let snapshot = state.objects[&sword].snapshot_public_characteristics();
        state.objects.remove(&sword);
        state.lki_cache.insert(sword, snapshot);
        assert_eq!(
            describe_decision(&state),
            format!("{base} for Bonesplitter's activated ability")
        );
    }

    /// CR 702.29a: a keyword ability activated outside the battlefield says
    /// where it is activated from.
    #[test]
    fn a_granted_ability_names_the_zone_it_is_activated_from() {
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, AbilityTag, DiscardSelfScope, Effect,
            QuantityExpr,
        };
        use engine::types::mana::ManaCost;

        let mut cycling = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
        );
        cycling.ability_tag = Some(AbilityTag::Cycling);
        cycling.activation_zone = Some(Zone::Hand);
        cycling.cost = Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(2),
                },
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: Default::default(),
                    self_scope: DiscardSelfScope::SourceCard,
                },
            ],
        });
        assert_eq!(
            granted_ability_label(&empty_state(), &cycling).as_deref(),
            Some("Cycling ({2}, Discard this card) from your hand")
        );
    }

    #[test]
    fn player_fields_render_as_players_and_object_fields_do_not() {
        assert!(names_players("controller"));
        assert!(names_players("player_id"));
        assert!(!names_players("source_id"));
        assert!(names_objects("targets"));
        assert!(names_objects("source_id"));
        for other_table in NON_OBJECT_ID_FIELDS {
            assert!(!names_objects(other_table), "{other_table}");
        }
    }

    const VIEWER: PlayerId = PlayerId(0);
    const OPPONENT: PlayerId = PlayerId(1);

    /// Issue #10939's board, with printed cards for every role the tests give
    /// them, the viewer as Player 0. The viewer's Grizzly Bears is object #1,
    /// the same number as the opponent, Player 1, so a player id looked up in
    /// the object table would print "Grizzly Bears".
    struct Board {
        state: GameState,
        bears: ObjectId,
        angel: ObjectId,
        jace: ObjectId,
        invasion: ObjectId,
        giant: ObjectId,
        thalia: ObjectId,
        bonesplitter: ObjectId,
        curse: ObjectId,
        bolt: ObjectId,
        glacial_ray: ObjectId,
        ninja: ObjectId,
        island: ObjectId,
        technique: ObjectId,
        heroes: [ObjectId; 2],
        revealed: [ObjectId; 2],
    }

    fn board() -> Board {
        use engine::game::create_object;
        use engine::types::zones::Zone;

        let mut state = empty_state();
        let mut card = |owner: PlayerId, name: &str, zone: Zone| {
            let card_id = CardId(state.next_object_id);
            create_object(&mut state, card_id, owner, name.to_string(), zone)
        };
        let bears = card(VIEWER, "Grizzly Bears", Zone::Battlefield);
        let angel = card(OPPONENT, "Serra Angel", Zone::Battlefield);
        let jace = card(OPPONENT, "Jace Beleren", Zone::Battlefield);
        let invasion = card(OPPONENT, "Invasion of Zendikar", Zone::Battlefield);
        let giant = card(OPPONENT, "Hill Giant", Zone::Battlefield);
        let thalia = card(VIEWER, "Thalia, Guardian of Thraben", Zone::Battlefield);
        let bonesplitter = card(VIEWER, "Bonesplitter", Zone::Battlefield);
        let curse = card(VIEWER, "Curse of the Pierced Heart", Zone::Battlefield);
        let bolt = card(VIEWER, "Lightning Bolt", Zone::Hand);
        let glacial_ray = card(VIEWER, "Glacial Ray", Zone::Hand);
        let ninja = card(VIEWER, "Ninja of the Deep Hours", Zone::Hand);
        let island = card(VIEWER, "Island", Zone::Hand);
        let technique = card(VIEWER, "Karai's Technique", Zone::Hand);
        let heroes = [
            card(VIEWER, "Benalish Hero", Zone::Battlefield),
            card(VIEWER, "Benalish Hero", Zone::Battlefield),
        ];
        // Steam Augury: "Reveal the top five cards of your library and
        // separate them into two piles." Two of them, put in one pile.
        let revealed = [
            card(VIEWER, "Counterspell", Zone::Library),
            card(VIEWER, "Brainstorm", Zone::Library),
        ];
        assert_eq!(bears, ObjectId(u64::from(OPPONENT.0)));
        Board {
            state,
            bears,
            angel,
            jace,
            invasion,
            giant,
            thalia,
            bonesplitter,
            curse,
            bolt,
            glacial_ray,
            ninja,
            island,
            technique,
            heroes,
            revealed,
        }
    }

    fn described(board: &Board, action: GameAction) -> String {
        describe_action(&board.state, VIEWER, &action)
    }

    /// Issue #10939: a `TargetRef` serializes as `{"Object": 2}` or
    /// `{"Player": 1}`. `SelectTargets` printed that JSON, and `ChooseTarget`,
    /// `DistributeAmong` and `RetargetSpell` printed `Object 2`. Each now names
    /// an object target as the board does and a player target by seat, with
    /// object #1 and Player 1 side by side.
    #[test]
    fn target_refs_name_objects_and_players_by_their_variant() {
        use engine::types::ability::TargetRef;

        let board = board();
        assert_eq!(
            described(
                &board,
                GameAction::SelectTargets {
                    targets: vec![
                        TargetRef::Object(board.bears),
                        TargetRef::Player(OPPONENT),
                        TargetRef::Player(VIEWER),
                    ],
                },
            ),
            "Select Targets (Targets: Grizzly Bears (controlled by You), Player 1, You)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(board.angel)),
                },
            ),
            "Choose Target (Target: Serra Angel (controlled by Player 1))"
        );
        assert_eq!(
            described(
                &board,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(OPPONENT)),
                },
            ),
            "Choose Target (Target: Player 1)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::DistributeAmong {
                    distribution: vec![
                        (TargetRef::Object(board.angel), 2),
                        (TargetRef::Player(OPPONENT), 1),
                    ],
                },
            ),
            "Distribute Among (Distribution: Serra Angel (controlled by Player 1), 2, Player 1, 1)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::RetargetSpell {
                    new_targets: vec![
                        Some(TargetRef::Object(board.bears)),
                        None,
                        Some(TargetRef::Player(VIEWER)),
                    ],
                },
            ),
            "Retarget Spell (New Targets: Grizzly Bears (controlled by You), none, You)"
        );
    }

    /// `AttackTarget` and `AttachTarget` are adjacently tagged
    /// (`{"type": "Player", "data": 1}`) and printed as `Data 1, Type Player`.
    #[test]
    fn attack_and_attach_targets_name_their_player_or_object() {
        use engine::game::combat::AttackTarget;
        use engine::game::game_object::AttachTarget;
        use engine::types::actions::DebugAction;

        let board = board();
        let entry = |target| described(&board, GameAction::ChooseEntryAttackTarget { target });
        assert_eq!(
            entry(AttackTarget::Player(OPPONENT)),
            "Choose Entry Attack Target (Target: Player 1)"
        );
        assert_eq!(
            entry(AttackTarget::Planeswalker(board.jace)),
            "Choose Entry Attack Target (Target: Jace Beleren (controlled by Player 1))"
        );
        assert_eq!(
            entry(AttackTarget::Battle(board.invasion)),
            "Choose Entry Attack Target (Target: Invasion of Zendikar (controlled by Player 1))"
        );
        assert_eq!(
            described(
                &board,
                GameAction::DeclareAttackers {
                    attacks: vec![
                        (board.bears, AttackTarget::Player(OPPONENT)),
                        (board.thalia, AttackTarget::Planeswalker(board.jace)),
                    ],
                    bands: vec![],
                },
            ),
            "Declare Attackers (Attacks: Grizzly Bears (controlled by You), Player 1, \
             Thalia, Guardian of Thraben (controlled by You), Jace Beleren (controlled by Player 1))"
        );
        // Never offered to an AI seat, but the same engine type.
        let on_player = described(
            &board,
            GameAction::Debug(DebugAction::Attach {
                object_id: board.curse,
                target: AttachTarget::Player(OPPONENT),
            }),
        );
        assert!(on_player.contains("Target Player 1"), "{on_player}");
        let on_object = described(
            &board,
            GameAction::Debug(DebugAction::Attach {
                object_id: board.bonesplitter,
                target: AttachTarget::Object(board.bears),
            }),
        );
        assert!(
            on_object.contains("Target Grizzly Bears (controlled by You)"),
            "{on_object}"
        );
    }

    /// Fields named for a target carry a bare `ObjectId`: `ChooseEnlist` and
    /// `ChooseRingBearer` printed `Target: 1`.
    #[test]
    fn target_fields_name_their_object_as_the_board_does() {
        let board = board();
        assert_eq!(
            described(
                &board,
                GameAction::ChooseEnlist {
                    target: Some(board.bears),
                },
            ),
            "Choose Enlist (Target: Grizzly Bears (controlled by You))"
        );
        assert_eq!(
            described(
                &board,
                GameAction::ChooseRingBearer {
                    target: board.bears,
                },
            ),
            "Choose Ring Bearer (Target: Grizzly Bears (controlled by You))"
        );
        assert_eq!(
            described(
                &board,
                GameAction::Equip {
                    equipment_id: board.bonesplitter,
                    target_id: board.bears,
                },
            ),
            "Equip (Equipment ID: Bonesplitter (controlled by You), \
             Target ID: Grizzly Bears (controlled by You))"
        );
        let cast = described(
            &board,
            GameAction::CastSpell {
                object_id: board.bolt,
                card_id: CardId(board.bolt.0),
                targets: vec![board.angel],
                payment_mode: Default::default(),
            },
        );
        assert!(
            cast.contains("Object ID: Lightning Bolt (hand, owned by You)"),
            "{cast}"
        );
        assert!(
            cast.contains("Targets: Serra Angel (controlled by Player 1)"),
            "{cast}"
        );
    }

    /// Every other field that carries an object id without the `_id` suffix
    /// printed the bare id. Each now names its object as the board does.
    #[test]
    fn every_other_object_field_names_its_object() {
        use engine::game::combat::AttackTarget;
        use engine::types::actions::LearnOption;

        let board = board();
        let you = |name: &str| format!("{name} (controlled by You)");
        let theirs = |name: &str| format!("{name} (controlled by Player 1)");
        let in_hand = |name: &str| format!("{name} (hand, owned by You)");
        let in_library = |name: &str| format!("{name} (library, owned by You)");
        let cases = [
            (
                GameAction::DeclareBlockers {
                    assignments: vec![(board.bears, board.giant)],
                },
                format!(
                    "Declare Blockers (Assignments: {}, {})",
                    you("Grizzly Bears"),
                    theirs("Hill Giant")
                ),
            ),
            (
                GameAction::AssignCombatDamage {
                    mode: Default::default(),
                    assignments: vec![(board.angel, 3)],
                    trample_damage: 1,
                    controller_damage: 0,
                },
                format!(
                    "Assign Combat Damage (Assignments: {}, 3, Controller Damage: 0, \
                     Mode: Normal, Trample Damage: 1)",
                    theirs("Serra Angel")
                ),
            ),
            (
                GameAction::AssignBlockerDamage {
                    assignments: vec![(board.giant, 2), (board.angel, 1)],
                },
                format!(
                    "Assign Blocker Damage (Assignments: {}, 2, {}, 1)",
                    theirs("Hill Giant"),
                    theirs("Serra Angel")
                ),
            ),
            (
                GameAction::ChooseLegend { keep: board.thalia },
                format!(
                    "Choose Legend (Keep: {})",
                    you("Thalia, Guardian of Thraben")
                ),
            ),
            (
                GameAction::ChoosePair {
                    partner: Some(board.bears),
                },
                format!("Choose Pair (Partner: {})", you("Grizzly Bears")),
            ),
            (
                GameAction::ChooseDamageSource {
                    source: board.giant,
                },
                format!("Choose Damage Source (Source: {})", theirs("Hill Giant")),
            ),
            (
                GameAction::CipherEncode {
                    creature: Some(board.bears),
                },
                format!("Cipher Encode (Creature: {})", you("Grizzly Bears")),
            ),
            (
                GameAction::RespondToSpliceOffer {
                    card: Some(board.glacial_ray),
                },
                format!("Respond To Splice Offer (Card: {})", in_hand("Glacial Ray")),
            ),
            (
                GameAction::FreeCastWindowChoice {
                    selection: Some(board.bolt),
                },
                format!(
                    "Free Cast Window Choice (Selection: {})",
                    in_hand("Lightning Bolt")
                ),
            ),
            (
                GameAction::SubmitPilePartition {
                    pile_a: board.revealed.to_vec(),
                },
                format!(
                    "Submit Pile Partition (Pile A: {}, {})",
                    in_library("Counterspell"),
                    in_library("Brainstorm")
                ),
            ),
            (
                GameAction::ChooseKeptCreatures {
                    kept: vec![board.bears],
                },
                format!("Choose Kept Creatures (Kept: {})", you("Grizzly Bears")),
            ),
            (
                GameAction::ChooseKeptPermanents {
                    kept: vec![board.bonesplitter],
                },
                format!("Choose Kept Permanents (Kept: {})", you("Bonesplitter")),
            ),
            (
                GameAction::SelectCategoryPermanents {
                    choices: vec![Some(board.bears), None],
                },
                format!(
                    "Select Category Permanents (Choices: {}, none)",
                    you("Grizzly Bears")
                ),
            ),
            (
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id: board.ninja,
                    creature_to_return: board.bears,
                },
                format!(
                    "Activate Ninjutsu (Creature To Return: {}, Ninjutsu Object ID: {})",
                    you("Grizzly Bears"),
                    in_hand("Ninja of the Deep Hours")
                ),
            ),
            (
                GameAction::CastSpellAsSneak {
                    hand_object: board.technique,
                    card_id: CardId(board.technique.0),
                    creature_to_return: board.bears,
                    payment_mode: Default::default(),
                },
                format!(
                    "Cast Spell As Sneak (Creature To Return: {}, Hand Object: {})",
                    you("Grizzly Bears"),
                    in_hand("Karai's Technique")
                ),
            ),
            (
                // CR 702.22c: two creatures with banding attack as one band.
                GameAction::DeclareAttackers {
                    attacks: board
                        .heroes
                        .iter()
                        .map(|hero| (*hero, AttackTarget::Player(OPPONENT)))
                        .collect(),
                    bands: vec![board.heroes.to_vec()],
                },
                format!(
                    "Declare Attackers (Attacks: {hero}, Player 1, {hero}, Player 1, \
                     Bands: {hero}, {hero})",
                    hero = you("Benalish Hero")
                ),
            ),
            (
                GameAction::LearnDecision {
                    choice: LearnOption::Rummage {
                        card_id: board.island,
                    },
                },
                format!(
                    "Learn Decision (Choice: Data Card ID {}, Type Rummage)",
                    in_hand("Island")
                ),
            ),
            (
                GameAction::ReorderHand {
                    order: vec![board.island, board.bolt],
                },
                format!(
                    "Reorder Hand (Order: {}, {})",
                    in_hand("Island"),
                    in_hand("Lightning Bolt")
                ),
            ),
        ];
        for (action, expected) in cases {
            assert_eq!(described(&board, action), expected);
        }
        // The engine reuses `order` for indices into a trigger ordering. With
        // none pending, those stay numbers.
        assert_eq!(
            described(&board, GameAction::OrderTriggers { order: vec![1, 0] }),
            "Order Triggers (Order: 1, 0)"
        );
    }

    /// Requirement: a player id is never looked up in the object table, nor is
    /// an id of another engine table. `Concede` printed `Player ID: Grizzly
    /// Bears` and `UnspendPoolMana` printed `Pip ID: Grizzly Bears`, object
    /// #1's name. A player field names the seat as the board does.
    #[test]
    fn ids_of_players_and_other_tables_are_never_read_as_objects() {
        use engine::types::actions::PrecastCopyShortcutResponse;
        use engine::types::mana::ManaPipId;

        let board = board();
        assert_eq!(
            described(
                &board,
                GameAction::Concede {
                    player_id: OPPONENT,
                },
            ),
            "Concede (Player ID: Player 1)"
        );
        assert_eq!(
            described(&board, GameAction::ChooseStartingPlayer { player: VIEWER }),
            "Choose Starting Player (Player: You)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::ChooseBattleProtector {
                    protector: OPPONENT,
                },
            ),
            "Choose Battle Protector (Protector: Player 1)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::UnspendPoolMana {
                    pip_id: ManaPipId(1),
                },
            ),
            "Unspend Pool Mana (Pip ID: 1)"
        );
        let shortcut = described(
            &board,
            GameAction::PrecastCopyShortcut {
                epoch: 1,
                response: PrecastCopyShortcutResponse::Propose { route_id: 1 },
            },
        );
        assert!(!shortcut.contains("Grizzly Bears"), "{shortcut}");
        assert!(shortcut.contains("Route ID 1"), "{shortcut}");
        let shortened = described(
            &board,
            GameAction::PrecastCopyShortcut {
                epoch: 1,
                response: PrecastCopyShortcutResponse::Shorten { breakpoint_id: 1 },
            },
        );
        assert!(shortened.contains("Breakpoint ID 1"), "{shortened}");
        // A copy effect's id, as a mana source's copied value carries it.
        let ids = ActionIds {
            state: &board.state,
            viewer: VIEWER,
            action: &GameAction::PassPriority,
        };
        assert_eq!(
            render_value(&ids, "continuous_effect_id", &serde_json::json!(1)),
            "1"
        );
    }

    /// A loop shortcut the engine offers an AI seat carries its suggested
    /// template, whose target pins can name a seat as an engine
    /// `AnnouncementSubject` (`{"Seat": 1}`). Seat 1 is the opponent, and
    /// object #1 is the viewer's Grizzly Bears.
    #[test]
    fn a_loop_shortcuts_announced_seat_is_named_as_the_board_names_seats() {
        use engine::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
            IterationCount, PinnedDecision, Ranking, ReplayMode, TargetPin, TargetSchedule,
        };
        use engine::game::create_object;
        use engine::types::game_state::YieldTarget;
        use engine::types::zones::Zone;

        let mut board = board();
        // The viewer's Blood Artist ("Whenever this creature or another
        // creature dies, target player loses 1 life and you gain 1 life."),
        // its trigger pinned to target one seat every time, as the engine
        // pins an announced target: once to Player 1, once to the viewer.
        let artist = create_object(
            &mut board.state,
            CardId(50),
            VIEWER,
            "Blood Artist".to_string(),
            Zone::Battlefield,
        );
        let source = YieldTarget::ThisObject {
            source_id: artist,
            incarnation: None,
            trigger_description: None,
        };
        for (seat, named) in [(OPPONENT, "Constant Player 1"), (VIEWER, "Constant You")] {
            let template = DecisionTemplate {
                owner: VIEWER,
                decisions: vec![PinnedDecision::Targets {
                    slot: DecisionSlot::first(source.clone(), ChoicePoint::AnnouncedTarget),
                    targets: vec![TargetPin::Scheduled(TargetSchedule::Constant(
                        Ranking::one(AnnouncementSubject::Seat(seat)),
                    ))],
                }],
                replay: ReplayMode::Static,
                key: DecisionGroupKey {
                    sources: vec![(source.clone(), 1)],
                    kind: DecisionKind::LoopChoice,
                },
            };
            let shortcut = described(
                &board,
                GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(3),
                    template: Some(template),
                },
            );
            assert!(shortcut.contains(named), "{shortcut}");
            assert!(!shortcut.contains("Grizzly Bears"), "{shortcut}");
        }
    }

    /// Off the battlefield a target is named with its zone and its owner, and
    /// on the stack by its place in the stack section's numbered list.
    #[test]
    fn a_target_off_the_battlefield_names_its_zone() {
        use engine::game::create_object;
        use engine::types::ability::{Effect, ResolvedAbility, TargetRef};
        use engine::types::game_state::{StackEntry, StackEntryKind};
        use engine::types::zones::Zone;

        let mut board = board();
        let state = &mut board.state;
        let mut card = |owner: PlayerId, name: &str, zone: Zone| {
            create_object(state, CardId(99), owner, name.to_string(), zone)
        };
        // Scavenging Ooze: "Exile target card from a graveyard."
        let buried = card(OPPONENT, "Grizzly Bears", Zone::Graveyard);
        // Pull from Eternity: "Put target face-up exiled card into its
        // owner's graveyard."
        let exiled = card(VIEWER, "Serra Angel", Zone::Exile);
        // Counterspell: "Counter target spell." Two Lightning Bolts, the
        // second cast on top of the first.
        let first_bolt = card(OPPONENT, "Lightning Bolt", Zone::Stack);
        let second_bolt = card(OPPONENT, "Lightning Bolt", Zone::Stack);
        // Stifle: "Counter target activated or triggered ability." Prodigal
        // Sorcerer's ability on top of both: a stack entry with no entry in
        // the object table.
        let sorcerer = card(OPPONENT, "Prodigal Sorcerer", Zone::Battlefield);
        let ability = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        for bolt in [first_bolt, second_bolt] {
            state.stack.push_back(StackEntry {
                id: bolt,
                source_id: bolt,
                controller: OPPONENT,
                kind: StackEntryKind::Spell {
                    card_id: CardId(99),
                    ability: None,
                    casting_variant: Default::default(),
                    actual_mana_spent: 0,
                },
            });
        }
        state.stack.push_back(StackEntry {
            id: ability,
            source_id: sorcerer,
            controller: OPPONENT,
            kind: StackEntryKind::ActivatedAbility {
                source_id: sorcerer,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    sorcerer,
                    OPPONENT,
                )),
            },
        });
        assert!(!state.objects.contains_key(&ability));

        let target = |id| {
            described(
                &board,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                },
            )
        };
        assert_eq!(
            target(buried),
            "Choose Target (Target: Grizzly Bears (graveyard, owned by Player 1))"
        );
        assert_eq!(
            target(exiled),
            "Choose Target (Target: Serra Angel (exile, owned by You))"
        );
        // CR 405.2: the last object put on the stack is on top, item 1.
        assert_eq!(
            target(ability),
            "Choose Target (Target: Prodigal Sorcerer (stack item 1, controlled by Player 1))"
        );
        assert_eq!(
            target(second_bolt),
            "Choose Target (Target: Lightning Bolt (stack item 2, controlled by Player 1))"
        );
        assert_eq!(
            target(first_bolt),
            "Choose Target (Target: Lightning Bolt (stack item 3, controlled by Player 1))"
        );
    }

    /// The board's delayed-trigger conditions keep the board's naming: a
    /// player field is `Player N` even for the viewer's own seat.
    #[test]
    fn the_board_path_keeps_its_own_naming() {
        let board = board();
        let condition = serde_json::json!({
            "type": "AtNextPhaseForPlayer",
            "phase": "End",
            "player": 0,
        });
        assert_eq!(
            describe_tagged(&board.state, &condition),
            "At Next Phase For Player (Phase: End, Player: Player 0)"
        );
    }

    /// Issue #10997: a mana option printed the engine's whole selection
    /// (`Atomic Combination none, Mana Type White, Output Data White, Type
    /// Concrete, Penalty None, ..., Source Incarnation 2, ...`). The engine's
    /// own land-tap action for a Plains now reads as the mana it makes.
    #[test]
    fn a_lands_mana_option_names_the_mana_it_makes() {
        use engine::game::mana_sources::activatable_mana_actions_for_player;
        use engine::game::scenario::GameScenario;
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(VIEWER, ManaColor::White);
        let runner = scenario.build();
        let visible = filter_state_for_viewer(runner.state(), VIEWER);

        let actions = activatable_mana_actions_for_player(runner.state(), VIEWER);
        let [action @ GameAction::TapLandForMana { .. }] = actions.as_slice() else {
            panic!("a Plains offers one land tap: {actions:?}");
        };
        let label = describe_action(&visible, VIEWER, action);
        assert!(
            label.starts_with("Tap Land For Mana (Selection: "),
            "{label}"
        );
        assert!(label.contains("Mana {W},"), "{label}");
        assert!(
            label.contains("Source Plains (controlled by You)"),
            "{label}"
        );
        for internal in [
            "Incarnation",
            "Mana Type",
            "Output",
            "Atomic Combination",
            "Penalty",
            "Taps For Mana",
        ] {
            assert!(!label.contains(internal), "{internal} in {label}");
        }
    }

    /// CR 106.3: a mana option states every mana the activation adds. Lotus
    /// Field's land tap for red named one `{R}`, the one type its selection
    /// carries, though the engine adds three.
    #[test]
    fn a_mana_option_states_all_the_mana_it_adds() {
        use engine::game::mana_sources::activatable_mana_actions_for_player;
        use engine::game::scenario::GameScenario;
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let lotus = scenario
            .add_land_from_oracle(
                VIEWER,
                "Lotus Field",
                "Hexproof\nThis land enters tapped.\nWhen this land enters, sacrifice two \
                 lands.\n{T}: Add three mana of any one color.",
            )
            .id();
        let runner = scenario.build();
        let state = runner.state();
        let visible = filter_state_for_viewer(state, VIEWER);
        assert!(!state.objects[&lotus].tapped, "Lotus Field can be tapped");

        // The engine's own land-tap actions for Lotus Field, one per color.
        let labels: Vec<(ManaType, String)> = activatable_mana_actions_for_player(state, VIEWER)
            .iter()
            .filter_map(|action| match action {
                GameAction::TapLandForMana { selection, .. } => {
                    let ManaSourceOutput::Concrete(color) = selection.output else {
                        return None;
                    };
                    // Reach guard: the engine records the complete same-color activation.
                    // Keep that source contract alongside the exact rendered-mana checks.
                    assert_eq!(
                        selection.atomic_combination,
                        Some(vec![color; 3]),
                        "{selection:?}"
                    );
                    Some((color, describe_action(&visible, VIEWER, action)))
                }
                _ => None,
            })
            .collect();
        let red = labels
            .iter()
            .find(|(color, _)| *color == ManaType::Red)
            .map(|(_, label)| label)
            .unwrap_or_else(|| panic!("Lotus Field offers a red land tap: {labels:?}"));
        assert!(red.starts_with("Tap Land For Mana (Selection: "), "{red}");
        assert!(red.contains("Mana {R}{R}{R},"), "{red}");
        assert!(
            red.contains("Source Lotus Field (controlled by You)"),
            "{red}"
        );
        // One row per color, each its own three mana.
        assert_eq!(labels.len(), 5, "{labels:?}");
        let distinct: std::collections::BTreeSet<&String> =
            labels.iter().map(|(_, label)| label).collect();
        assert_eq!(distinct.len(), 5, "{labels:?}");
    }

    /// The same authority reads an artifact's `ActivateManaSource`
    /// activation: Sol Ring's option states both `{C}` it adds.
    #[test]
    fn a_mana_artifacts_option_states_all_the_mana_it_adds() {
        use engine::game::mana_sources::activatable_mana_source_selections;
        use engine::game::scenario::GameScenario;
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_artifact_from_oracle(VIEWER, "Sol Ring", "{T}: Add {C}{C}.");
        let runner = scenario.build();
        let visible = filter_state_for_viewer(runner.state(), VIEWER);

        let selections = activatable_mana_source_selections(runner.state(), VIEWER);
        let [selection] = selections.as_slice() else {
            panic!("Sol Ring offers one activation: {selections:?}");
        };
        // Reach guard: a concrete selection, which the label reads through the
        // engine's output rather than as a color still to be chosen. The
        // planner records Sol Ring's two mana as one atomic combination row.
        assert_eq!(
            selection.output,
            ManaSourceOutput::Concrete(ManaType::Colorless)
        );
        assert_eq!(
            selection.atomic_combination,
            Some(vec![ManaType::Colorless; 2])
        );
        let label = describe_action(
            &visible,
            VIEWER,
            &GameAction::ActivateManaSource {
                selection: selection.clone(),
            },
        );
        assert!(label.contains("Mana {C}{C},"), "{label}");
        assert!(
            label.contains("Source Sol Ring (controlled by You)"),
            "{label}"
        );
    }

    /// While a source's color is still to be chosen, the engine marks the
    /// selection's mana type colorless. The option says the color is chosen
    /// on activation rather than calling the mana colorless.
    #[test]
    fn a_color_chosen_on_activation_is_never_called_colorless() {
        use engine::game::mana_sources::activatable_mana_source_selections;
        use engine::game::scenario::GameScenario;
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaContribution, ManaProduction,
            QuantityExpr,
        };
        use engine::types::mana::{ManaColor, ManaType};
        use engine::types::phase::Phase;

        // Manalith: "{T}: Add one mana of any color."
        let any_color = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: ManaColor::ALL.to_vec(),
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature(VIEWER, "Manalith", 0, 0)
            .as_artifact()
            .with_ability_definition(any_color);
        let runner = scenario.build();
        let visible = filter_state_for_viewer(runner.state(), VIEWER);

        let selections = activatable_mana_source_selections(runner.state(), VIEWER);
        let [selection] = selections.as_slice() else {
            panic!("Manalith offers one activation: {selections:?}");
        };
        // Reach guard: the engine's selection is the deferred one this test is
        // about, with its colorless marker.
        assert!(
            matches!(
                selection.output,
                ManaSourceOutput::DeferredColorChoice { .. }
            ),
            "{selection:?}"
        );
        assert_eq!(selection.mana_type, ManaType::Colorless);

        let label = describe_action(
            &visible,
            VIEWER,
            &GameAction::ActivateManaSource {
                selection: selection.clone(),
            },
        );
        assert!(
            label.contains("Mana 1, color chosen on activation"),
            "{label}"
        );
        assert!(
            !label.contains("Colorless") && !label.contains("{C}"),
            "{label}"
        );
    }

    /// A painland's colored activation carries its damage, Cavern of Souls'
    /// colored mana its spend restriction, and Selvala's an amount set on
    /// activation; each option says so. These are manual activations whose
    /// color is chosen on activation, so their selections carry everything
    /// the label states.
    #[test]
    fn mana_options_state_their_penalty_and_restrictions() {
        use engine::game::create_object;
        use engine::types::identifiers::ObjectIncarnationRef;
        use engine::types::mana::{ManaRestriction, ManaType};
        use engine::types::zones::Zone;

        let mut board = board();
        let mut permanent = |name: &str| {
            create_object(
                &mut board.state,
                CardId(80),
                VIEWER,
                name.to_string(),
                Zone::Battlefield,
            )
        };
        // "{T}: Add {W} or {U}. This land deals 1 damage to you."
        let wastes = permanent("Adarkar Wastes");
        // "{T}: Add one mana of any color. Spend this mana only to cast a
        // creature spell of the chosen type, and that spell can't be
        // countered."
        let cavern = permanent("Cavern of Souls");
        // "{G}, {T}: Add X mana in any combination of colors, where X is the
        // greatest power among creatures you control."
        let selvala = permanent("Selvala, Heart of the Wilds");
        // Dark Depths has no mana ability, so no live activation matches a
        // concrete selection of it.
        let depths = permanent("Dark Depths");

        let selection = |source: ObjectId, quantity: ManaSourceQuantity| ManaSourceSelection {
            source: ObjectIncarnationRef::of(source, 2),
            ability_index: Some(1),
            mana_type: ManaType::Colorless,
            output: ManaSourceOutput::DeferredColorChoice { quantity },
            atomic_combination: None,
            restrictions: Vec::new(),
            penalty: ManaSourcePenalty::None,
            taps_for_mana: Vec::new(),
        };
        let activated = |chosen: ManaSourceSelection| {
            described(&board, GameAction::ActivateManaSource { selection: chosen })
        };

        let painful = ManaSourceSelection {
            penalty: ManaSourcePenalty::DealsDamageOnResolution {
                fixed_amount: Some(1),
            },
            ..selection(wastes, ManaSourceQuantity::Fixed(1))
        };
        assert_eq!(
            activated(painful),
            "Activate Mana Source (Selection: Ability Index 1, \
             Mana 1, color chosen on activation, \
             Penalty Deals Damage On Resolution Fixed Amount 1, \
             Source Adarkar Wastes (controlled by You))"
        );

        let restricted = ManaSourceSelection {
            restrictions: vec![ManaRestriction::OnlyForCreatureType("Angel".to_string())],
            ..selection(cavern, ManaSourceQuantity::Fixed(1))
        };
        assert_eq!(
            activated(restricted),
            "Activate Mana Source (Selection: Ability Index 1, \
             Mana 1, color chosen on activation, \
             Restrictions Only For Creature Type Angel, \
             Source Cavern of Souls (controlled by You))"
        );

        assert_eq!(
            activated(selection(selvala, ManaSourceQuantity::Variable)),
            "Activate Mana Source (Selection: Ability Index 1, \
             Mana amount and color set on activation, \
             Source Selvala, Heart of the Wilds (controlled by You))"
        );

        // A concrete selection no live activation matches has no known yield,
        // and the option states no mana rather than the one type it names.
        let stale = ManaSourceSelection {
            mana_type: ManaType::Black,
            output: ManaSourceOutput::Concrete(ManaType::Black),
            ..selection(depths, ManaSourceQuantity::Fixed(1))
        };
        assert_eq!(
            described(
                &board,
                GameAction::TapLandForMana {
                    selection: stale,
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto
                }
            ),
            "Tap Land For Mana (Selection: Ability Index 1, \
             Source Dark Depths (controlled by You))"
        );
    }

    /// A position names what sits there only in the decision it indexes. With
    /// that decision not pending, or an ability the engine records no text
    /// for, the number is all the payload says, and the label keeps it.
    #[test]
    fn a_position_stays_a_number_outside_the_decision_it_indexes() {
        use engine::types::game_state::PileSide;

        let board = board();
        let cases = [
            (
                GameAction::ChooseBranch { index: 1 },
                "Choose Branch (Index: 1)",
            ),
            (
                GameAction::SelectModes {
                    indices: vec![0, 2],
                },
                "Select Modes (Indices: 0, 2)",
            ),
            (
                GameAction::ChooseReplacement { index: 1 },
                "Choose Replacement (Index: 1)",
            ),
            (
                GameAction::SubmitLifeRedistribution { option_index: 0 },
                "Submit Life Redistribution (Option Index: 0)",
            ),
            (
                GameAction::ChoosePile { pile: PileSide::A },
                "Choose Pile (Pile: Type A)",
            ),
            // Grizzly Bears has no activated abilities.
            (
                GameAction::ActivateAbility {
                    source_id: board.bears,
                    ability_index: 0,
                    payment_mode: Default::default(),
                },
                "Activate Ability (Ability Index: 0, \
                 Source ID: Grizzly Bears (controlled by You))",
            ),
        ];
        for (action, expected) in cases {
            assert_eq!(described(&board, action), expected);
        }
    }

    /// CR 700.2h + CR 700.2i: a mode's additional cost (Spree, Tiered) or its
    /// pawprints. Each mode option quotes the mode's text as the modal record
    /// the pending choice carries records it, and gives the cost or the
    /// pawprints after it; a mode chosen more than once is named each time.
    /// Spree's recorded text leaves the cost out, and Tiered's keeps the label
    /// and cost the card prints, so nothing is added to the quote.
    #[test]
    fn a_mode_option_names_its_text_and_its_cost() {
        use engine::types::ability::{Effect, ModalChoice, ResolvedAbility};
        use engine::types::game_state::PendingCast;
        use engine::types::mana::{ManaCost, ManaCostShard};

        /// The viewer casting `name`, at the choice of its modes.
        fn cast(board: &mut Board, name: &str, modal: ModalChoice) {
            let spell = engine::game::create_object(
                &mut board.state,
                CardId(70),
                VIEWER,
                name.to_string(),
                engine::types::zones::Zone::Hand,
            );
            let ability = ResolvedAbility::new(Effect::NoOp, vec![], spell, VIEWER);
            let pending = PendingCast::new(spell, CardId(70), ability, ManaCost::zero());
            board.state.waiting_for = WaitingFor::ModeChoice {
                player: VIEWER,
                modal,
                pending_cast: Box::new(pending),
                unavailable_modes: Vec::new(),
            };
        }

        let mut board = board();
        let generic = |amount: u32| ManaCost::Cost {
            shards: Vec::new(),
            generic: amount,
        };

        // Final Showdown: "Spree / + {1} — All creatures lose all abilities
        // until end of turn. / + {1} — Choose a creature you control. It gains
        // indestructible until end of turn. / + {3}{W}{W} — Destroy all
        // creatures."
        cast(
            &mut board,
            "Final Showdown",
            ModalChoice {
                min_choices: 1,
                max_choices: 3,
                mode_count: 3,
                mode_descriptions: vec![
                    "All creatures lose all abilities until end of turn.".to_string(),
                    "Choose a creature you control. It gains indestructible until end of turn."
                        .to_string(),
                    "Destroy all creatures.".to_string(),
                ],
                mode_costs: vec![
                    generic(1),
                    generic(1),
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::White, ManaCostShard::White],
                        generic: 3,
                    },
                ],
                ..Default::default()
            },
        );
        assert_eq!(
            described(
                &board,
                GameAction::SelectModes {
                    indices: vec![0, 2],
                },
            ),
            "Select Modes (Indices: \"All creatures lose all abilities until end of turn.\" \
             (additional cost {1}), \"Destroy all creatures.\" (additional cost {3}{W}{W}))"
        );

        // Cloud's Limit Break, as the parser records a Tiered card's modes:
        // "Tiered (Choose one additional cost.) / • Cross-Slash — {0} — Destroy
        // target tapped creature. / • Blade Beam — {1} — Destroy any number of
        // target tapped creatures with different controllers. / • Omnislash —
        // {3}{W} — Destroy all tapped creatures."
        cast(
            &mut board,
            "Cloud's Limit Break",
            ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 3,
                mode_descriptions: vec![
                    "Cross-Slash — {0} — Destroy target tapped creature.".to_string(),
                    "Blade Beam — {1} — Destroy any number of target tapped creatures with \
                     different controllers."
                        .to_string(),
                    "Omnislash — {3}{W} — Destroy all tapped creatures.".to_string(),
                ],
                mode_costs: vec![
                    generic(0),
                    generic(1),
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::White],
                        generic: 3,
                    },
                ],
                ..Default::default()
            },
        );
        assert_eq!(
            described(&board, GameAction::SelectModes { indices: vec![1] }),
            "Select Modes (Indices: \"Blade Beam — {1} — Destroy any number of target tapped \
             creatures with different controllers.\" (additional cost {1}))"
        );
        assert_eq!(
            described(&board, GameAction::SelectModes { indices: vec![0] }),
            "Select Modes (Indices: \"Cross-Slash — {0} — Destroy target tapped creature.\" \
             (additional cost {0}))"
        );

        // Season of the Burrow: "Choose up to five {P} worth of modes. You may
        // choose the same mode more than once. / {P} — Create a 1/1 white
        // Rabbit creature token. / {P}{P} — Exile target nonland permanent. Its
        // controller draws a card. / {P}{P}{P} — Return target permanent card
        // with mana value 3 or less from your graveyard to the battlefield with
        // an indestructible counter on it."
        cast(
            &mut board,
            "Season of the Burrow",
            ModalChoice {
                max_choices: 5,
                mode_count: 3,
                mode_descriptions: vec![
                    "Create a 1/1 white Rabbit creature token.".to_string(),
                    "Exile target nonland permanent. Its controller draws a card.".to_string(),
                    "Return target permanent card with mana value 3 or less from your \
                     graveyard to the battlefield with an indestructible counter on it."
                        .to_string(),
                ],
                allow_repeat_modes: true,
                mode_pawprints: vec![1, 2, 3],
                pawprint_block: None,
                ..Default::default()
            },
        );
        assert_eq!(
            described(
                &board,
                GameAction::SelectModes {
                    indices: vec![0, 0, 1],
                },
            ),
            "Select Modes (Indices: \"Create a 1/1 white Rabbit creature token.\" (pawprints \
             {P}), \"Create a 1/1 white Rabbit creature token.\" (pawprints {P}), \"Exile \
             target nonland permanent. Its controller draws a card.\" (pawprints {P}{P}))"
        );
    }

    /// CR 700.2: a modal activated ability's modes come in a prompt of their
    /// own, carrying the same modal record as a spell's. Cankerbloom: "{1},
    /// Sacrifice this creature: Choose one — • Destroy target artifact. •
    /// Destroy target enchantment. • Proliferate."
    #[test]
    fn a_modal_abilitys_mode_options_name_its_modes() {
        use engine::types::ability::ModalChoice;

        let mut board = board();
        let cankerbloom = engine::game::create_object(
            &mut board.state,
            CardId(71),
            VIEWER,
            "Cankerbloom".to_string(),
            engine::types::zones::Zone::Battlefield,
        );
        board.state.waiting_for = WaitingFor::AbilityModeChoice {
            player: VIEWER,
            modal: ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 3,
                mode_descriptions: vec![
                    "Destroy target artifact.".to_string(),
                    "Destroy target enchantment.".to_string(),
                    "Proliferate.".to_string(),
                ],
                ..Default::default()
            },
            source_id: cankerbloom,
            mode_abilities: Vec::new(),
            is_activated: true,
            ability_index: Some(0),
            ability_cost: None,
            activation_cost_snapshot: None,
            activation_payment_mode: Default::default(),
            unavailable_modes: Vec::new(),
        };
        let modes: Vec<String> = (0..3)
            .map(|index| {
                described(
                    &board,
                    GameAction::SelectModes {
                        indices: vec![index],
                    },
                )
            })
            .collect();
        assert_eq!(
            modes,
            [
                "Select Modes (Indices: \"Destroy target artifact.\")",
                "Select Modes (Indices: \"Destroy target enchantment.\")",
                "Select Modes (Indices: \"Proliferate.\")",
            ]
        );
    }

    /// CR 616.1: the affected player chooses which replacement effect applies
    /// first, and the engine offers them by index. A Lightning Bolt aimed at
    /// the viewer meets Furnace of Rath ("If a source would deal damage to a
    /// permanent or player, it deals double that damage to that permanent or
    /// player instead.") and Benevolent Unicorn ("If a spell would deal damage
    /// to a permanent or player, it deals that much damage minus 1 to that
    /// permanent or player instead."). Each option names its effect by source
    /// and text.
    #[test]
    fn a_replacement_option_names_the_effect_it_applies() {
        use engine::types::game_state::ReplacementCandidateSummary;

        let mut board = board();
        let furnace = "If a source would deal damage to a permanent or player, it deals \
                       double that damage to that permanent or player instead.";
        let unicorn = "If a spell would deal damage to a permanent or player, it deals that \
                       much damage minus 1 to that permanent or player instead.";
        let mut candidate = |name: &str, description: &str| {
            let source_id = engine::game::create_object(
                &mut board.state,
                CardId(72),
                OPPONENT,
                name.to_string(),
                engine::types::zones::Zone::Battlefield,
            );
            ReplacementCandidateSummary {
                source_id,
                source_name: name.to_string(),
                description: description.to_string(),
                damage: None,
            }
        };
        let candidates = vec![
            candidate("Furnace of Rath", furnace),
            candidate("Benevolent Unicorn", unicorn),
        ];
        board.state.waiting_for = WaitingFor::ReplacementChoice {
            player: VIEWER,
            candidate_count: candidates.len(),
            candidates,
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        assert_eq!(
            described(&board, GameAction::ChooseReplacement { index: 0 }),
            format!("Choose Replacement (Index: Furnace of Rath (\"{furnace}\"))")
        );
        assert_eq!(
            described(&board, GameAction::ChooseReplacement { index: 1 }),
            format!("Choose Replacement (Index: Benevolent Unicorn (\"{unicorn}\"))")
        );

        // The rule-based option the engine adds beside optional found-card
        // replacements carries no source name; it is named by its text alone.
        let WaitingFor::ReplacementChoice { candidates, .. } = &mut board.state.waiting_for else {
            unreachable!("the replacement choice set above");
        };
        candidates[1] = ReplacementCandidateSummary {
            source_id: ObjectId(0),
            source_name: String::new(),
            description: "Use the original found-card destination".to_string(),
            damage: None,
        };
        assert_eq!(
            described(&board, GameAction::ChooseReplacement { index: 1 }),
            "Choose Replacement (Index: \"Use the original found-card destination\")"
        );
    }

    /// CR 119.7 + CR 119.8: Reverse the Sands ("Redistribute any number of
    /// players' life totals.") offers each legal assignment by index. Each
    /// option names the life total it gives each player, by seat.
    #[test]
    fn a_life_redistribution_option_names_the_totals_it_sets() {
        use engine::types::game_state::LifeRedistributionOption;

        let mut board = board();
        board.state.waiting_for = WaitingFor::RedistributeLifeTotals {
            player: VIEWER,
            options: vec![
                LifeRedistributionOption {
                    assignment: vec![(VIEWER, 7), (OPPONENT, 31)],
                },
                LifeRedistributionOption {
                    assignment: vec![(VIEWER, 31), (OPPONENT, 7)],
                },
            ],
        };
        assert_eq!(
            described(
                &board,
                GameAction::SubmitLifeRedistribution { option_index: 0 }
            ),
            "Submit Life Redistribution (Option Index: You at 7 life, Player 1 at 31 life)"
        );
        assert_eq!(
            described(
                &board,
                GameAction::SubmitLifeRedistribution { option_index: 1 }
            ),
            "Submit Life Redistribution (Option Index: You at 31 life, Player 1 at 7 life)"
        );
    }

    /// CR 700.3: Make an Example ("Each opponent separates the creatures they
    /// control into two piles. For each opponent, you choose one of their
    /// piles. Each opponent sacrifices the creatures in their chosen pile.
    /// (Piles can be empty.)"). The opponent put Serra Angel and Hill Giant in
    /// one pile and left the other empty; each option names its pile's
    /// creatures as the board does.
    #[test]
    fn a_pile_option_names_the_objects_in_its_pile() {
        use engine::types::ability::{AbilityDefinition, AbilityKind, Effect, PileSource};
        use engine::types::game_state::{PileResult, PileSide};

        let mut board = board();
        board.state.waiting_for = WaitingFor::SeparatePilesChoice {
            player: VIEWER,
            pending: Default::default(),
            current: PileResult {
                subject: OPPONENT,
                pile_a: [board.angel, board.giant].into_iter().collect(),
                pile_b: Default::default(),
            },
            chosen_pile_effect: Box::new(AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp)),
            unchosen_pile_effect: None,
            source_id: board.bolt,
            pile_source: PileSource::Battlefield,
        };
        assert_eq!(
            described(&board, GameAction::ChoosePile { pile: PileSide::A }),
            "Choose Pile (Pile: A: Serra Angel (controlled by Player 1), \
             Hill Giant (controlled by Player 1))"
        );
        assert_eq!(
            described(&board, GameAction::ChoosePile { pile: PileSide::B }),
            "Choose Pile (Pile: B: empty)"
        );
    }

    /// CR 400.11a + CR 406.3: Karn, the Great Creator's "−2: You may reveal an
    /// artifact card you own from outside the game or choose a face-up artifact
    /// card you own in exile." A sideboard card is offered by its slot, which
    /// names no object, and a card in exile by its object. CR 400.11b: Booster
    /// Tutor ("Open a sealed Magic booster pack, reveal the cards, and put one
    /// of them into your hand.") offers a card by its slot in the opened pack.
    /// CR 702.139a: Living Wish ("You may reveal a creature or land card you
    /// own from outside the game and put it into your hand.") can offer the
    /// revealed companion. Each option names the card it brings in and where it
    /// is.
    #[test]
    fn an_outside_game_option_names_the_card_it_brings_in() {
        use engine::types::actions::OutsideGameSelection;
        use engine::types::card::CardFace;
        use engine::types::game_state::{
            OutsideGameChoiceEntry, OutsideGameChoiceSource, PackOrigin,
        };
        use engine::types::zones::Zone;

        fn chosen(board: &Board, selection: OutsideGameSelection) -> String {
            described(
                board,
                GameAction::ChooseOutsideGameCards {
                    selections: vec![selection],
                },
            )
        }
        fn offered(board: &mut Board, entry: OutsideGameChoiceEntry) {
            board.state.waiting_for = WaitingFor::OutsideGameChoice {
                player: VIEWER,
                source_id: board.bolt,
                choices: vec![entry],
                count: 1,
                reveal: true,
                up_to: true,
                destination: Zone::Hand,
            };
        }

        let mut board = board();
        let exiled = engine::game::create_object(
            &mut board.state,
            CardId(73),
            VIEWER,
            "Sol Ring".to_string(),
            Zone::Exile,
        );
        board.state.waiting_for = WaitingFor::OutsideGameChoice {
            player: VIEWER,
            source_id: board.bolt,
            choices: vec![
                OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::Sideboard {
                        sideboard_index: 0,
                        card: CardFace::default(),
                    },
                    count: 1,
                    name: "Pithing Needle".to_string(),
                },
                OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::FaceUpExile { object_id: exiled },
                    count: 1,
                    name: "Sol Ring".to_string(),
                },
            ],
            count: 1,
            reveal: true,
            up_to: true,
            destination: Zone::Hand,
        };
        assert_eq!(
            chosen(
                &board,
                OutsideGameSelection::Sideboard { sideboard_index: 0 }
            ),
            "Choose Outside Game Cards (Selections: Pithing Needle (sideboard))"
        );
        assert_eq!(
            chosen(
                &board,
                OutsideGameSelection::FaceUpExile { object_id: exiled }
            ),
            "Choose Outside Game Cards (Selections: Sol Ring (exile, owned by You))"
        );

        offered(
            &mut board,
            OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::BoosterPack {
                    pack_slot: 4,
                    origin: PackOrigin::Set("DSK".to_string()),
                    card: Box::new(CardFace::default()),
                },
                count: 1,
                name: "Fear of Missing Out".to_string(),
            },
        );
        assert_eq!(
            chosen(&board, OutsideGameSelection::BoosterPack { pack_slot: 4 }),
            "Choose Outside Game Cards (Selections: Fear of Missing Out (booster pack))"
        );

        offered(
            &mut board,
            OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Companion {
                    card: Box::new(CardFace::default()),
                },
                count: 1,
                name: "Lurrus of the Dream-Den".to_string(),
            },
        );
        assert_eq!(
            chosen(&board, OutsideGameSelection::Companion),
            "Choose Outside Game Cards (Selections: Lurrus of the Dream-Den (companion))"
        );
    }

    /// Issue #10996: `ChooseTarget` with no target rendered as the bare verb
    /// `Choose Target`. In a copy's retarget walk it keeps the current target
    /// (CR 707.10c): Twincast ("Copy target instant or sorcery spell. You may
    /// choose new targets for the copy.") copies a Lightning Bolt aimed at the
    /// viewer's Grizzly Bears. Anywhere else it chooses no target: Brightmare's
    /// "When this creature enters, tap up to one target creature. You gain
    /// life equal to that creature's power." declines its optional target
    /// (CR 115.6).
    #[test]
    fn choosing_no_target_says_what_it_does() {
        use engine::types::ability::{EffectKind, TargetRef};
        use engine::types::game_state::{
            CopyChoiceMode, TargetSelectionProgress, TargetSelectionSlot,
        };

        let mut board = board();
        let no_target = GameAction::ChooseTarget { target: None };
        board.state.waiting_for = WaitingFor::CopyRetarget {
            player: VIEWER,
            controller: None,
            copy_id: ObjectId(board.state.next_object_id),
            target_slots: vec![CopyTargetSlot {
                current: Some(TargetRef::Object(board.bears)),
                legal_alternatives: vec![
                    TargetRef::Object(board.angel),
                    TargetRef::Player(OPPONENT),
                ],
                address: None,
                can_keep: true,
                can_decline: false,
            }],
            effect_kind: EffectKind::CopySpell,
            effect_source_id: None,
            current_slot: 0,
            paradigm_remaining_offers: None,
            mode: Some(CopyChoiceMode::Retarget),
            picks: Some(Vec::new()),
            can_keep_rest: true,
            announcer_election: None,
            announcement_repair: None,
        };
        assert_eq!(
            described(&board, no_target.clone()),
            "Choose Target (Target: keep the current target, Grizzly Bears (controlled by You))"
        );

        let brightmare = engine::game::create_object(
            &mut board.state,
            CardId(74),
            VIEWER,
            "Brightmare".to_string(),
            engine::types::zones::Zone::Battlefield,
        );
        let creatures = vec![
            TargetRef::Object(board.angel),
            TargetRef::Object(board.giant),
        ];
        board.state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: VIEWER,
            trigger_controller: None,
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: vec![TargetSelectionSlot {
                legal_targets: creatures.clone(),
                optional: true,
                chooser: None,
                effect_kind: EffectKind::Tap,
                effect_detail: Default::default(),
            }],
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: creatures,
                repair: None,
            },
            source_id: Some(brightmare),
            description: None,
        };
        assert_eq!(described(&board, no_target), "Choose Target (Target: none)");
    }
}
