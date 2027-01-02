use serde::{Deserialize, Serialize};

use super::ability::{Duration, EntryAttackDestination, StaticDefinition};
use super::card::PrintedCardRef;
use super::card_type::{CoreType, Supertype};
use super::counter::CounterType;
use super::identifiers::{ObjectId, ObjectIncarnationRef, LEGACY_INCARNATION};
use super::keywords::Keyword;
use super::mana::ManaColor;
use super::player::PlayerId;
use crate::types::attack_target::AttackTarget;
use crate::types::object_data::AttachTarget;

/// CR 303.4i: whether a token's subtype list makes it an Aura.
///
/// The subtype is one exact word, so this is an equality test rather than a
/// prefix match. Single authority for every seam that must tell an Aura token
/// from every other token before the object exists.
pub fn is_aura_subtype(subtypes: &[String]) -> bool {
    subtypes.iter().any(|subtype| subtype == "Aura")
}

/// CR 111.1 + CR 111.4 + CR 111.10: The body characteristics of a token —
/// the fields that constitute its identity as a permanent, independent of
/// the runtime context in which it's created.
///
/// Shared by `TokenSpec` (runtime/resolved token creation), `TokenPreset`
/// (debug catalog entries), and `DebugAction::CreateToken` (debug-create
/// payload). Single source of truth for the token body shape — no parallel
/// field lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCharacteristics {
    /// CR 111.4: The token's display name (same as its subtype(s) + "Token"
    /// unless the creating effect specifies otherwise).
    pub display_name: String,
    /// CR 208.2: Fixed power, or `None` for non-creature tokens.
    pub power: Option<i32>,
    /// CR 208.2: Fixed toughness, or `None` for non-creature tokens.
    pub toughness: Option<i32>,
    /// CR 306.5b: Printed loyalty, or `None` for non-planeswalker tokens.
    ///
    /// The token's *printed* loyalty, as `CardFace::loyalty` is for a card-backed
    /// planeswalker. Battlefield loyalty itself remains counter-derived (CR 306.5c).
    /// Seeding a token's entry loyalty counters from this value (CR 306.5b) is not
    /// yet done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loyalty: Option<u32>,
    pub core_types: Vec<CoreType>,
    pub subtypes: Vec<String>,
    pub supertypes: Vec<Supertype>,
    pub colors: Vec<ManaColor>,
    pub keywords: Vec<Keyword>,
}

/// The bare name of a token its effect leaves unnamed: its subtype(s), or "Token" when it has none.
/// The Oracle and token-script parsers write it, so a token that carries it has no name of its own.
/// [`TokenNameRules`] gives such a token its name as it is created.
pub fn unnamed_token_name(subtypes: &[String]) -> String {
    if subtypes.is_empty() {
        "Token".to_string()
    } else {
        subtypes.join(" ")
    }
}

/// How a token that its effect leaves unnamed is named.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TokenNameRules {
    /// CR 111.4: its subtype(s) plus the word "Token".
    #[default]
    SubtypesAndToken,
    /// Its subtype(s) alone, as games were played before replay format version 25.
    SubtypesOnly,
}

impl TokenNameRules {
    /// The name of a token created with `subtypes` by an instruction that carries the name `given`.
    /// A `given` that is empty or [`unnamed_token_name`] means the instruction doesn't name it; any
    /// other name is kept. Copies never pass through here: they have the copied name (CR 707.2).
    pub fn name(self, given: &str, subtypes: &[String]) -> String {
        let unnamed = unnamed_token_name(subtypes);
        if !given.is_empty() && given != unnamed {
            return given.to_string();
        }
        match self {
            // CR 111.4: without subtypes, only the word "Token" is left.
            Self::SubtypesAndToken if subtypes.is_empty() => unnamed,
            Self::SubtypesAndToken => format!("{unnamed} Token"),
            Self::SubtypesOnly => unnamed,
        }
    }

    /// Today's name of a token that an older version named `name`, or `None` when its effect or the
    /// card it copies named it. Older versions wrote the subtypes alone. Amass wrote "Goblin Army",
    /// and a later amass can add another subtype to that Army (CR 701.47a).
    pub fn of_an_older_save(name: &str, subtypes: &[String]) -> Option<String> {
        let has = |subtype: &str| subtypes.iter().any(|own| own == subtype);
        let amassed = name.strip_suffix(" Army").is_some_and(has) && has("Army");
        (!subtypes.is_empty() && (amassed || name == unnamed_token_name(subtypes)))
            .then(|| Self::default().name("", &[name.to_string()]))
    }
}

/// CR 509.4: whether a token's entry-blocking attacker is already specified
/// (`Pinned`, the default: a pin if any, otherwise no block) or is chosen by
/// its controller as it enters (`ControllerChooses`). The two states never
/// coexist with a pin: `ControllerChooses` clears every pin field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenBlockingChoice {
    /// The creating instruction (or no instruction) settled the attacker.
    #[default]
    Pinned,
    /// CR 509.4: the token's controller chooses which legal attacker it blocks
    /// as it enters the battlefield.
    ControllerChooses,
}

impl TokenBlockingChoice {
    /// Serde skip predicate: `Pinned` is the omitted default.
    pub fn is_pinned(&self) -> bool {
        matches!(self, Self::Pinned)
    }
}

/// CR 508.1d: the players named by the creating instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenAttackDefender {
    Named(PlayerId),
    ControllerChooses { players: Vec<PlayerId> },
}

/// CR 508.1d + CR 707.2: a creating instruction's requirement
/// is independent of the resulting token's copiable characteristics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredTokenAttack {
    pub defender: TokenAttackDefender,
    pub duration: Duration,
    pub source_id: ObjectId,
    pub controller: PlayerId,
}

impl RequiredTokenAttack {
    /// CR 614.6: a fixed addition inherits the admitted batches' defenders.
    pub fn for_added_token<'a>(requirements: impl IntoIterator<Item = &'a Self>) -> Option<Self> {
        let mut requirements = requirements.into_iter();
        let first = requirements.next()?;
        let mut players = Vec::new();
        for requirement in std::iter::once(first).chain(requirements) {
            match &requirement.defender {
                TokenAttackDefender::Named(player) => players.push(*player),
                TokenAttackDefender::ControllerChooses { players: named } => {
                    players.extend_from_slice(named)
                }
            }
        }
        players.sort_unstable();
        players.dedup();
        let defender = match players.as_slice() {
            [] => return None,
            [player] => TokenAttackDefender::Named(*player),
            [_, _, ..] => TokenAttackDefender::ControllerChooses { players },
        };
        Some(Self {
            defender,
            ..first.clone()
        })
    }
}

/// CR 111.1 + CR 111.4 + CR 111.10: Fully-resolved token creation specification.
///
/// `Effect::Token` carries authoring-time fields (`PtValue`, `QuantityExpr`,
/// `TargetFilter owner`) that must be resolved against game state before the
/// token hits the replacement pipeline. `TokenSpec` captures the resolved,
/// self-describing form used by `ProposedEvent::CreateToken` and the
/// post-accept apply path, so replacement matchers and modifiers see the full
/// characteristics of the token that's about to be created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_attack: Option<RequiredTokenAttack>,
    pub characteristics: TokenCharacteristics,
    /// Original Forge-style script name (or custom name) used by the token
    /// parser on the apply path to re-derive attributes. Preserved so the
    /// existing `parse_token_script` dispatch still fires after widening.
    pub script_name: String,
    /// CR 113.3d: Static abilities granted to the token (e.g., "This token
    /// can't block.").
    pub static_abilities: Vec<StaticDefinition>,
    /// CR 122.6a: Counters placed on the token as it enters the battlefield
    /// (resolved from `QuantityExpr` at propose time).
    pub enter_with_counters: Vec<(CounterType, u32)>,
    /// CR 614.1: Token enters tapped.
    pub tapped: bool,
    /// CR 508.4: Token enters the battlefield attacking (not declared as
    /// attacker).
    pub enters_attacking: bool,
    /// CR 508.4: the batch's resolved destination.
    #[serde(default, skip_serializing_if = "TokenAttackRequest::is_unspecified")]
    pub attack_request: TokenAttackRequest,
    /// CR 603.7: When set, the token is sacrificed at the end of the given
    /// duration (e.g., Mobilize tokens sacrificed at end of combat).
    pub sacrifice_at: Option<Duration>,
    /// CR 107.3a: Ability source — the object that created the token. Needed
    /// on the apply path for defending-player resolution (`enters_attacking`)
    /// and for the delayed-trigger source.
    pub source_id: ObjectId,
    /// CR 107.3a: Ability controller — the player who controls the effect
    /// creating the token (distinct from `owner`, the player to whom the
    /// token belongs).
    pub controller: PlayerId,
    /// CR 303.4 + CR 303.4i: The token instruction's "attached to …" clause and
    /// its binding outcome, resolved once at propose time so the
    /// replacement-safe apply path attaches each created token without
    /// re-reading `ability.targets`.
    #[serde(default, skip_serializing_if = "TokenHostRequest::is_not_requested")]
    pub attach_to: TokenHostRequest,
    /// CR 509.1h + CR 506.3e: The token instruction's "blocking …" clause,
    /// resolved once at propose time to the attacker each created token
    /// enters blocking (`None` = no blocking rider).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_attacker: Option<ObjectId>,
    /// Incarnation pinned by new proposals. Main saves only the attacker ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_attacker_incarnation: Option<u64>,
    /// CR 113.7a: The card whose tokens this instruction makes, if its source was or is a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_face: Option<PrintedCardRef>,
    /// CR 509.4 + CR 614.1a: whether this token's blocking attacker is pinned
    /// (`Pinned`, default omitted) or is its controller's choice at entry
    /// (`ControllerChooses`, never carries a pin).
    #[serde(default, skip_serializing_if = "TokenBlockingChoice::is_pinned")]
    pub blocking_choice: TokenBlockingChoice,
}

impl TokenSpec {
    /// CR 111.4: see [`TokenNameRules::of_an_older_save`].
    pub fn settle_name_of_an_older_save(&mut self) {
        let token = &mut self.characteristics;
        if let Some(name) = TokenNameRules::of_an_older_save(&token.display_name, &token.subtypes) {
            token.display_name = name;
        }
    }

    pub fn blocking_attacker_ref(&self) -> Option<ObjectIncarnationRef> {
        self.blocking_attacker.map(|id| {
            ObjectIncarnationRef::of(
                id,
                self.blocking_attacker_incarnation
                    .unwrap_or(LEGACY_INCARNATION),
            )
        })
    }

    /// CR 509.4: write a named pin. Writing a pin is a resolved choice, so it
    /// resets `blocking_choice` to `Pinned`; `None` only clears the pin fields.
    pub fn set_blocking_attacker_ref(&mut self, attacker: Option<ObjectIncarnationRef>) {
        self.blocking_attacker = attacker.map(|pin| pin.object_id);
        self.blocking_attacker_incarnation = attacker
            .map(|pin| pin.incarnation)
            .filter(|&incarnation| incarnation != LEGACY_INCARNATION);
        if attacker.is_some() {
            self.blocking_choice = TokenBlockingChoice::Pinned;
        }
    }

    /// CR 509.4: set whether the blocking attacker is pinned or chosen on
    /// entry. `ControllerChooses` clears every pin field so a choice can never
    /// coexist with a pin.
    pub fn set_blocking_choice(&mut self, choice: TokenBlockingChoice) {
        self.blocking_choice = choice;
        if matches!(choice, TokenBlockingChoice::ControllerChooses) {
            self.blocking_attacker = None;
            self.blocking_attacker_incarnation = None;
        }
    }

    /// CR 509.4: the one setter contract for a complete blocking intent — the
    /// choice plus its optional pin, enforced disjoint.
    pub fn set_blocking_intent(
        &mut self,
        choice: TokenBlockingChoice,
        pin: Option<ObjectIncarnationRef>,
    ) {
        match choice {
            TokenBlockingChoice::ControllerChooses => {
                self.set_blocking_choice(TokenBlockingChoice::ControllerChooses);
            }
            TokenBlockingChoice::Pinned => {
                self.blocking_choice = TokenBlockingChoice::Pinned;
                self.set_blocking_attacker_ref(pin);
            }
        }
    }
}

/// CR 508.4 + CR 608.2h: a token instruction's named destination, resolved
/// once, when the instruction resolves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenAttackRequest {
    /// No named destination.
    #[default]
    Unspecified,
    /// CR 508.4: an added entrant with no defender assigned by the instruction.
    ChooseDefender,
    /// The named players, in the order the batch's tokens are created.
    Named {
        first: PlayerId,
        rest: Vec<PlayerId>,
    },
    /// CR 508.4: each named defender applies to its corresponding entrant.
    PerEntrant {
        first: PlayerId,
        rest: Vec<PlayerId>,
    },
}

impl TokenAttackRequest {
    /// Keeping this default omitted preserves the wire shape of every token
    /// event that names no destination.
    pub fn is_unspecified(&self) -> bool {
        matches!(self, Self::Unspecified)
    }

    /// `None` when `players` is empty.
    pub fn named(players: impl IntoIterator<Item = PlayerId>) -> Option<Self> {
        let mut players = players.into_iter();
        let first = players.next()?;
        Some(Self::Named {
            first,
            rest: players.collect(),
        })
    }

    pub fn per_entrant(players: impl IntoIterator<Item = PlayerId>) -> Option<Self> {
        let mut players = players.into_iter();
        let first = players.next()?;
        Some(Self::PerEntrant {
            first,
            rest: players.collect(),
        })
    }

    /// CR 508.4: a per-entrant assignment has no destination for an extra token.
    pub fn for_added_token(&self) -> Self {
        match self {
            Self::PerEntrant { .. } => Self::ChooseDefender,
            Self::Named { rest, .. } if !rest.is_empty() => Self::ChooseDefender,
            Self::Unspecified | Self::ChooseDefender | Self::Named { .. } => self.clone(),
        }
    }

    /// CR 508.4: the destination of the batch's `ordinal`-th created token.
    pub fn for_entrant(&self, ordinal: usize) -> EntryAttackDestination {
        match self {
            Self::Unspecified | Self::ChooseDefender => EntryAttackDestination::AnyDefender,
            Self::Named { first, rest } | Self::PerEntrant { first, rest } => {
                let player = match ordinal % (1 + rest.len()) {
                    0 => *first,
                    n => rest[n - 1],
                };
                EntryAttackDestination::Exact {
                    target: AttackTarget::Player(player),
                }
            }
        }
    }

    /// The request for the batch's remaining tokens once `consumed` of its tokens
    /// have been created, for a resume that counts its own tokens from zero:
    /// `after_entrants(n).for_entrant(k) == self.for_entrant(n + k)`.
    pub fn after_entrants(&self, consumed: usize) -> Self {
        let mut remaining = self.clone();
        match &mut remaining {
            Self::Unspecified | Self::ChooseDefender => {}
            Self::Named { first, rest } | Self::PerEntrant { first, rest } => {
                let mut players: Vec<_> = std::iter::once(*first)
                    .chain(rest.iter().copied())
                    .collect();
                let shift = consumed % players.len();
                players.rotate_left(shift);
                *first = players[0];
                rest.copy_from_slice(&players[1..]);
            }
        }
        remaining
    }
}

/// CR 303.4i: what the token instruction asked for as a host, and whether
/// anything bound it.
///
/// The distinction is load-bearing, which is why it is a type rather than an
/// `Option<AttachTarget>`: CR 303.4i denies the entry of an Aura token whose
/// named host is *undefined*, while an ordinary token that never named a host
/// is created normally. Both were `None` before, so the seam that had to tell
/// them apart could not. [`TokenHostRequest::Unbound`] is the state that
/// `None` could not express.
///
/// An Aura token whose named host nothing bound is dropped from the batch
/// before the proposal reaches the CR 614 replacement pipeline: CR 303.4i says
/// it isn't created, so the event never happens and no replacement may act on it
/// (CR 614.7). The state is still carried through the pipeline for every entrant
/// that does reach it — a replacement effect may change the entering token's
/// characteristics, so whether CR 303.4i applies stays a question about the
/// ACTUAL entrant, answered per token after replacements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TokenHostRequest {
    /// The instruction named no host. An ordinary token.
    #[default]
    NotRequested,
    /// The instruction named a host and it resolved to this object or player.
    /// Whether that host can legally be enchanted is a separate question,
    /// owned by `effects::attach`.
    Bound(AttachTarget),
    /// CR 303.4i: the instruction named a host and nothing bound it — the host
    /// is undefined.
    Unbound,
}

impl TokenHostRequest {
    /// Whether the instruction named no host. Keeping this default omitted
    /// preserves the existing wire shape for ordinary token creation events.
    pub fn is_not_requested(&self) -> bool {
        matches!(self, Self::NotRequested)
    }

    /// The resolved host, if one bound. `None` for both of the other states —
    /// use the variant itself when the difference matters.
    pub fn bound(self) -> Option<AttachTarget> {
        match self {
            Self::Bound(target) => Some(target),
            Self::NotRequested | Self::Unbound => None,
        }
    }

    /// Did the instruction name a host at all?
    pub fn is_requested(self) -> bool {
        !matches!(self, Self::NotRequested)
    }

    /// Build the request from a named-host flag and its binding outcome. The
    /// single place the three states are derived, so no caller re-encodes the
    /// mapping.
    pub fn from_binding(named: bool, bound: Option<AttachTarget>) -> Self {
        match (named, bound) {
            (_, Some(target)) => Self::Bound(target),
            (true, None) => Self::Unbound,
            (false, None) => Self::NotRequested,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_additions_inherit_distinct_named_defenders() {
        let named = |seat| RequiredTokenAttack {
            defender: TokenAttackDefender::Named(PlayerId(seat)),
            duration: Duration::UntilEndOfTurn,
            source_id: ObjectId(42),
            controller: PlayerId(0),
        };
        let (one, two, three) = (named(1), named(2), named(3));
        assert_eq!(RequiredTokenAttack::for_added_token([]), None);
        for inputs in [vec![&one], vec![&one, &one]] {
            assert_eq!(
                RequiredTokenAttack::for_added_token(inputs),
                Some(one.clone())
            );
        }
        let choice = RequiredTokenAttack::for_added_token([&three, &one, &three]).unwrap();
        assert_eq!(
            choice.defender,
            TokenAttackDefender::ControllerChooses {
                players: vec![PlayerId(1), PlayerId(3)]
            }
        );
        let next = RequiredTokenAttack::for_added_token([&two, &choice, &one]).unwrap();
        assert_eq!(
            next.defender,
            TokenAttackDefender::ControllerChooses {
                players: vec![PlayerId(1), PlayerId(2), PlayerId(3)]
            }
        );
    }

    /// CR 111.4: a saved token named by its subtypes alone gets today's name, and no other does.
    #[test]
    fn only_an_unnamed_token_of_an_older_save_is_renamed() {
        let rows: [(&str, &[&str], Option<&str>); 8] = [
            ("Octopus", &["Octopus"], Some("Octopus Token")),
            (
                "Goblin Army",
                &["Army", "Goblin"],
                Some("Goblin Army Token"),
            ),
            (
                "Goblin Army",
                &["Army", "Goblin", "Orc"],
                Some("Goblin Army Token"),
            ),
            ("Time Lord", &["Time Lord"], Some("Time Lord Token")),
            ("Octopus Token", &["Octopus"], None),
            ("Walker", &["Zombie"], None),
            ("Warrior", &["Elf", "Warrior"], None),
            ("Token", &[], None),
        ];
        for (name, subtypes, expected) in rows {
            let subtypes: Vec<String> = subtypes.iter().map(|s| s.to_string()).collect();
            assert_eq!(
                TokenNameRules::of_an_older_save(name, &subtypes).as_deref(),
                expected,
                "{name}"
            );
        }
    }

    /// CR 111.4: an unnamed token is its subtype(s) plus "Token"; a name the effect gives is kept.
    #[test]
    fn a_token_without_a_name_is_named_after_its_subtypes() {
        let rows: [(&str, &[&str], &str, &str); 9] = [
            ("", &["Octopus"], "Octopus Token", "Octopus"),
            ("Octopus", &["Octopus"], "Octopus Token", "Octopus"),
            (
                "Elf Warrior",
                &["Elf", "Warrior"],
                "Elf Warrior Token",
                "Elf Warrior",
            ),
            (
                "Octopus Token",
                &["Octopus"],
                "Octopus Token",
                "Octopus Token",
            ),
            ("Walker", &["Zombie"], "Walker", "Walker"),
            ("Warrior", &["Elf", "Warrior"], "Warrior", "Warrior"),
            ("", &[], "Token", "Token"),
            ("Token", &[], "Token", "Token"),
            ("Zombie", &[], "Zombie", "Zombie"),
        ];
        for (given, subtypes, current, older) in rows {
            let subtypes: Vec<String> = subtypes.iter().map(|s| s.to_string()).collect();
            assert_eq!(TokenNameRules::default().name(given, &subtypes), current);
            assert_eq!(TokenNameRules::SubtypesOnly.name(given, &subtypes), older);
        }
    }

    #[test]
    fn a_token_spec_writes_the_copied_card_only_when_it_has_one() {
        let mut spec = TokenSpec {
            required_attack: None,
            characteristics: TokenCharacteristics {
                display_name: "Gingerbrute".to_string(),
                power: Some(1),
                toughness: Some(1),
                loyalty: None,
                core_types: vec![CoreType::Artifact, CoreType::Creature],
                subtypes: vec!["Food".to_string(), "Golem".to_string()],
                supertypes: vec![],
                colors: vec![],
                keywords: vec![Keyword::Haste],
            },
            script_name: "Gingerbrute".to_string(),
            static_abilities: vec![],
            enter_with_counters: vec![],
            tapped: false,
            enters_attacking: false,
            attack_request: TokenAttackRequest::Unspecified,
            sacrifice_at: None,
            source_id: ObjectId(1),
            controller: PlayerId(0),
            attach_to: TokenHostRequest::NotRequested,
            blocking_attacker: None,
            blocking_attacker_incarnation: None,
            blocking_choice: Default::default(),
            copied_face: None,
        };
        // An older save has no key, and reads as no card.
        let json = serde_json::to_value(&spec).unwrap();
        assert!(json.get("copied_face").is_none());
        assert_eq!(serde_json::from_value::<TokenSpec>(json).unwrap(), spec);

        spec.copied_face = Some(PrintedCardRef {
            oracle_id: "id".to_string(),
            face_name: "Ginger, Queen of Sweets".to_string(),
        });
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json["copied_face"]["face_name"], "Ginger, Queen of Sweets");
        assert_eq!(serde_json::from_value::<TokenSpec>(json).unwrap(), spec);
    }
}
