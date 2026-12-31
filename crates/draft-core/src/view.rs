use std::collections::{BTreeMap, HashSet};

use engine::database::CardDatabase;
use engine::types::player::PlayerId;
use serde::{Deserialize, Serialize};

use crate::pick_pass::required_pick_count;
use crate::session::{concession_set_codes, session_concessions};
use crate::shared_stack;
use crate::types::*;
// Deep-path import by design: `engine::game::mod` re-exports `deck_validation`'s
// public surface, but this phase must not edit that file.
use engine::game::deck_validation::GrantableCommanderFiller;
use engine::types::match_config::MatchConfig;

/// CR 903.13e: the most commander fillers a view's
/// `grantable_commander_fillers` holds. The grants come from the engine's
/// concession table, deduplicated by card name -- two cards today (The
/// Prismatic Piper, Faceless One) -- and a P2P guest refuses a view that lists
/// more (`draftProtocol.ts`), so a peer cannot hand the deck workspace an
/// unbounded list. The headroom is for a future CR-named set.
pub const MAX_VIEW_GRANTABLE_COMMANDER_FILLERS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FifoProgressView {
    pub completed_steps: u64,
    pub round_completed_steps: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FifoPublicView {
    pub session_id: DraftSessionId,
    pub revision: u64,
    pub paused: Option<DraftPausedState>,
    pub review_clock: Option<DraftClock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FifoHeadView {
    pub pack_id: DraftPackId,
    pub opening_seat: u8,
    pub round: u8,
    pub original_size: u8,
}

/// The draft-effect cards a seat may use on its head pack, and the exact
/// requirements for each number of them it may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FifoEffectOptions {
    /// The seat's eligible `AdditionalPick` pool cards, in pool order.
    pub card_instance_ids: Vec<String>,
    /// Entry `i` is the exact picks and burns when `i + 1` of those cards are
    /// used. It ends at the most cards one step on this head can use.
    pub requirements: Vec<DraftSelectionRequirements>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FifoPlayerView {
    pub state: FifoPublicView,
    pub progress: FifoProgressView,
    pub queue_count: usize,
    pub head: Option<FifoHeadView>,
    pub prompt_id: Option<DraftPromptId>,
    pub requirements: DraftSelectionRequirements,
    /// `None` when the seat is not drafting, holds no eligible card, or has a
    /// head that cannot supply one additional card.
    pub effects: Option<FifoEffectOptions>,
    pub clock: Option<DraftClock>,
}

fn fifo_public_view(session: &DraftSession) -> Option<FifoPublicView> {
    let fifo = session.fifo.as_ref()?;
    Some(FifoPublicView {
        session_id: fifo.session_id.clone(),
        revision: fifo.revision,
        paused: fifo.paused,
        review_clock: fifo.review.as_ref().map(|review| review.clock.clone()),
    })
}

fn fifo_progress_view(session: &DraftSession, seat: usize) -> Option<FifoProgressView> {
    let seat = session.fifo.as_ref()?.seats.get(seat)?;
    Some(FifoProgressView {
        completed_steps: seat.completed_steps,
        round_completed_steps: seat.round_completed_steps,
    })
}

/// The draft-effect cards `seat` may use on its head pack. Every requirement
/// is `pick_pass::selection_requirements`'s for that many cards, so no reader
/// derives a count.
fn fifo_effect_options(session: &DraftSession, seat: u8) -> Option<FifoEffectOptions> {
    let card_instance_ids: Vec<String> = session
        .pools
        .get(usize::from(seat))?
        .iter()
        .filter(|card| {
            crate::pick_pass::selection_requirements(
                session,
                seat,
                std::slice::from_ref(&card.instance_id),
            )
            .is_ok()
        })
        .map(|card| card.instance_id.clone())
        .collect();
    // Each prefix of the eligible cards in turn, until the head cannot
    // supply the step.
    let requirements: Vec<DraftSelectionRequirements> = card_instance_ids
        .iter()
        .enumerate()
        .map_while(|(last, _)| {
            crate::pick_pass::selection_requirements(session, seat, &card_instance_ids[..=last])
                .ok()
        })
        .collect();
    (!requirements.is_empty()).then_some(FifoEffectOptions {
        card_instance_ids,
        requirements,
    })
}

fn fifo_player_view(session: &DraftSession, seat_index: u8) -> Option<FifoPlayerView> {
    let seat = session.fifo.as_ref()?.seats.get(usize::from(seat_index))?;
    let active = session.status == DraftStatus::Drafting;
    let prompt = seat.prompt.as_ref();
    let requirements = if active {
        crate::pick_pass::selection_requirements(session, seat_index, &[]).unwrap_or_default()
    } else {
        DraftSelectionRequirements::default()
    };
    let effects = if active {
        fifo_effect_options(session, seat_index)
    } else {
        None
    };
    Some(FifoPlayerView {
        state: fifo_public_view(session)?,
        progress: fifo_progress_view(session, usize::from(seat_index))?,
        queue_count: seat.queue.len(),
        head: session.head_metadata(seat_index).map(|head| FifoHeadView {
            pack_id: head.pack_id,
            opening_seat: head.opening_seat,
            round: head.round,
            original_size: head.original_size,
        }),
        prompt_id: active
            .then(|| prompt.map(|prompt| prompt.id.clone()))
            .flatten(),
        requirements,
        effects,
        clock: prompt.and_then(|prompt| prompt.clock.clone()),
    })
}

fn active_pack_count(session: &DraftSession, seat: u8) -> u8 {
    match session.config.flow {
        DraftFlow::FifoAsync => session
            .fifo
            .as_ref()
            .and_then(|fifo| fifo.seats.get(usize::from(seat)))
            .map_or(0, |seat| {
                u8::try_from(seat.queue.len()).expect("validated FIFO queue bound")
            }),
        DraftFlow::LegacyBarrier => u8::from(
            session.status == DraftStatus::Drafting
                && session
                    .head_pack(seat)
                    .is_some_and(|pack| !pack.0.is_empty())
                && !session.seats_picked_this_round.get(seat),
        ),
    }
}

fn private_chaos_sizes(session: &DraftSession) -> bool {
    session.config.flow == DraftFlow::FifoAsync
        && matches!(
            session.config.source,
            DraftSource::Set {
                layout: SetLayout::Chaos { .. }
            }
        )
}

fn visible_pack_size(session: &DraftSession, seat: Option<u8>) -> u8 {
    match session.config.flow {
        DraftFlow::LegacyBarrier => session.cards_in_pack(session.current_pack_number),
        DraftFlow::FifoAsync => match seat {
            Some(seat) => session
                .head_metadata(seat)
                .map_or(0, |head| head.original_size),
            None => {
                if private_chaos_sizes(session) {
                    0
                } else {
                    session.cards_in_pack(session.current_pack_number)
                }
            }
        },
    }
}

/// A single entry in the standings table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandingEntry {
    pub seat_index: u8,
    pub display_name: String,
    pub match_wins: u8,
    pub match_losses: u8,
    pub game_wins: u8,
    pub game_losses: u8,
}

/// A pairing visible to all players for the current round.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingView {
    pub round: u8,
    pub table: u8,
    pub seat_a: u8,
    pub name_a: String,
    pub seat_b: u8,
    pub name_b: String,
    pub match_id: String,
    pub status: PairingStatus,
    pub winner_seat: Option<u8>,
    /// Game wins for seat A in the current match (Bo3 tracking).
    pub score_a: Option<u8>,
    /// Game wins for seat B in the current match (Bo3 tracking).
    pub score_b: Option<u8>,
}

/// Public seat info visible to all players.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeatPublicView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fifo_progress: Option<FifoProgressView>,
    pub seat_index: u8,
    pub display_name: String,
    pub is_bot: bool,
    pub connected: bool,
    pub has_submitted_deck: bool,
    pub pick_status: PickStatus,
    /// Engine-owned presence signal for a pack a seat is actively drafting.
    ///
    /// Legacy flow exposes only `0` or `1` for its pending barrier head.
    /// FIFO exposes the queue length, including the head, but no tail cards,
    /// identities or pack sizes. The configured seat bound keeps this in u8.
    pub active_pack_count: u8,
    /// How many cards this seat has drafted so far. A COUNT, never an identity:
    /// which cards are in a pool stays private to its owner.
    ///
    /// Public in every draft this engine runs, which is why it is not gated.
    /// In a pick-and-pass draft every seat has picked the same number of cards,
    /// so the figure is already common knowledge from the pick number alone; at
    /// a shared stack the players watch each other take piles, and the size of
    /// an opponent's drafted pile is simply visible across the table — it is
    /// the number a Winston player actually tracks, since the whole format is a
    /// race for the same 90 cards.
    ///
    /// Distinct from [`Self::active_pack_count`] rather than replacing it: that
    /// one answers "is this seat holding a pack right now", which is a
    /// pick-and-pass question and is 0 under a shared stack by construction.
    pub drafted_card_count: usize,
    /// CR 905.2c: Draft cards that remain face up are visible to every player.
    pub face_up_draft_cards: Vec<DraftCardInstance>,
}

/// A stable, engine-defined category for a limited pool display group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftPoolGroupKind {
    White,
    Blue,
    Black,
    Red,
    Green,
    Multicolor,
    Colorless,
    Creature,
    Instant,
    Sorcery,
    Enchantment,
    Artifact,
    Planeswalker,
    Land,
    Other,
    Mythic,
    Rare,
    Uncommon,
    Common,
    /// Rarities outside the standard four (Scryfall "special" / "bonus").
    RarityOther,
    ManaValue0,
    ManaValue1,
    ManaValue2,
    ManaValue3,
    ManaValue4,
    ManaValue5,
    ManaValue6Plus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftRarityGroupKind {
    Mythic,
    Rare,
    Uncommon,
    Common,
    RarityOther,
}

/// One distinct card and the number of copies in a pool group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoolEntry {
    pub card: DraftCardInstance,
    pub count: usize,
    /// Every collapsed copy's instance id, in entry order. The collapse keys on
    /// the NAME, but same-name instances can differ in classification on
    /// another axis (a reprint at a different rarity), so a consumer that
    /// filters or addresses copies must key on these ids — the representative
    /// `card.instance_id` speaks for only one of them (#7546 review).
    /// `default` keeps pre-v11 serialized entries deserializable; the client
    /// normalizer upgrades an empty list to the representative id.
    #[serde(default)]
    pub instance_ids: Vec<String>,
}

/// One ordered display group in a limited pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoolGroup {
    pub kind: DraftPoolGroupKind,
    /// Number of physical cards before duplicate entries are collapsed.
    pub total: usize,
    pub cards: Vec<DraftPoolEntry>,
}

/// WUBRG card totals for the pool header. Multicolor cards count toward every
/// color they contain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoolColorCounts {
    pub white: usize,
    pub blue: usize,
    pub black: usize,
    pub red: usize,
    pub green: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DraftWorkspaceCapabilities {
    pub rarity_group_order: Option<Vec<DraftRarityGroupKind>>,
}

impl<'de> Deserialize<'de> for DraftWorkspaceCapabilities {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct WireCapabilities {
            #[serde(deserialize_with = "deserialize_required_nullable")]
            rarity_group_order: Option<Vec<DraftRarityGroupKind>>,
        }

        let wire = WireCapabilities::deserialize(deserializer)?;
        Ok(Self {
            rarity_group_order: wire.rarity_group_order,
        })
    }
}

fn deserialize_required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceRowClassification {
    pub creature_instance_ids: Vec<String>,
    pub noncreature_instance_ids: Vec<String>,
}

/// Pre-grouped, ordered presentation data for a player's limited pool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoolGroups {
    pub color_groups: Vec<DraftPoolGroup>,
    pub type_groups: Vec<DraftPoolGroup>,
    pub cmc_groups: Vec<DraftPoolGroup>,
    /// Rarity is the fourth engine-owned pool axis (#7507), so a display never
    /// has to re-derive it from the instance's raw `rarity` string.
    /// `default` keeps pre-v11 serialized views (no rarity axis) deserializable.
    #[serde(default)]
    pub rarity_groups: Vec<DraftPoolGroup>,
    /// Engine-owned option list for a type-filter control: every type bucket
    /// any pool member belongs to (CR 205.2b: multi-valued), in engine order.
    /// The exclusive `type_groups` axis stays a presentation/sorting shape.
    /// `default` keeps pre-v11 serialized views deserializable.
    #[serde(default)]
    pub type_filter_options: Vec<DraftPoolGroupKind>,
    /// Engine-owned option list for a color-filter control: every color bucket
    /// any pool member belongs to (CR 105.2: one or more colors), in engine
    /// order. The exclusive `color_groups` axis stays a presentation shape.
    /// `default` keeps pre-v11 serialized views deserializable.
    #[serde(default)]
    pub color_filter_options: Vec<DraftPoolGroupKind>,
    pub color_counts: DraftPoolColorCounts,
    #[serde(default)]
    pub workspace_capabilities: DraftWorkspaceCapabilities,
    #[serde(default)]
    pub workspace_row_classification: DraftWorkspaceRowClassification,
}

/// A source description that may cross a player or spectator boundary.
///
/// This is deliberately distinct from [`DraftSource`]. A persisted Chaos
/// source contains every seat's future booster assignments; that authoritative
/// layout belongs to the host snapshot, never to an ordinary draft view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DraftSourceView {
    Set { layout: SetLayoutView },
    Cube { id: String, name: String },
}

/// The view-safe portion of a set source.
///
/// `Chaos` records the candidate intent everywhere, the viewer's currently
/// opened booster while drafting, and their completed sequence only after all
/// picks are over. It intentionally has no representation for another seat's
/// assignment or any unopened booster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetLayoutView {
    UniformByRound {
        codes: Vec<String>,
    },
    Chaos {
        candidate_codes: Vec<String>,
        current_pack_code: Option<String>,
        completed_own_pack_codes: Option<Vec<String>>,
        actual_set_codes: Option<Vec<String>>,
    },
}

impl DraftPoolGroups {
    /// Builds the engine-owned ordering, grouping, and duplicate counts for a
    /// limited pool display.
    pub fn from_pool(pool: &[DraftCardInstance], source: &DraftSource) -> Self {
        Self::from_pool_with_distribution(pool, source, None)
    }

    fn from_pool_with_distribution(
        pool: &[DraftCardInstance],
        source: &DraftSource,
        distribution: Option<PackDistribution>,
    ) -> Self {
        let (rarity_groups, rarity_group_order) = match source {
            DraftSource::Set { .. } => (
                PoolGroupingKey::Rarity.groups(pool, distribution),
                Some(RARITY_CAPABILITY_ORDER.to_vec()),
            ),
            DraftSource::Cube { .. } => (Vec::new(), None),
        };
        let mut creature_instance_ids = Vec::new();
        let mut noncreature_instance_ids = Vec::new();
        for card in pool {
            if type_memberships(card).contains(&DraftPoolGroupKind::Creature) {
                creature_instance_ids.push(card.instance_id.clone());
            } else {
                noncreature_instance_ids.push(card.instance_id.clone());
            }
        }

        Self {
            color_groups: PoolGroupingKey::Color.groups(pool, distribution),
            type_groups: PoolGroupingKey::Type.groups(pool, distribution),
            cmc_groups: PoolGroupingKey::ManaValue.groups(pool, distribution),
            rarity_groups,
            type_filter_options: type_filter_options(pool),
            color_filter_options: color_filter_options(pool),
            color_counts: color_counts(pool),
            workspace_capabilities: DraftWorkspaceCapabilities { rarity_group_order },
            workspace_row_classification: DraftWorkspaceRowClassification {
                creature_instance_ids,
                noncreature_instance_ids,
            },
        }
    }
}

/// Typed filter contract for a limited-pool display (#7546 review): the
/// display sends WHAT it asks for; the engine decides WHICH instances match.
/// An empty axis does not constrain; within an axis selections OR, across
/// axes they AND; `query` searches names, type lines and rules text, ignoring
/// case (`PoolFilterMatcher::matches_query`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolFilter {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub types: Vec<DraftPoolGroupKind>,
    #[serde(default)]
    pub colors: Vec<DraftPoolGroupKind>,
    #[serde(default)]
    pub rarities: Vec<DraftPoolGroupKind>,
    #[serde(default)]
    pub mana_value: Option<ManaValueRange>,
}

/// Inclusive mana-value bounds, with no upper bound when `max` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManaValueRange {
    pub min: u8,
    pub max: Option<u8>,
}

impl PoolFilter {
    pub fn is_active(&self) -> bool {
        !self.query.trim().is_empty()
            || !self.types.is_empty()
            || !self.colors.is_empty()
            || !self.rarities.is_empty()
            || self.mana_value.is_some()
    }
}

fn axis_matches(selected: &[DraftPoolGroupKind], kind: DraftPoolGroupKind) -> bool {
    selected.is_empty() || selected.contains(&kind)
}

/// The single filtering authority for a limited-pool display (#7546 review):
/// narrow `listing` (any subset of the pool — the build screen passes the pool
/// minus the cards already moved to the deck) and return the kept instance ids
/// in listing order. The display renders exactly this result; it never
/// interprets the game data itself.
///
/// Each instance is classified HERE, by the same per-card classifiers the
/// group builder uses — not looked up in wire-delivered groups. That keeps one
/// classification authority for every message vintage: a legacy (pre-v11)
/// view whose serialized groups cannot address all collapsed copies still
/// filters every copy correctly, because the groups are not consulted at all
/// (review round 3). Classification is total (every axis has a residual
/// bucket), so an unclassifiable listing entry cannot exist.
///
/// `cards` supplies the rules text a query searches. A pool copy does not carry
/// it, so without a database the query searches names and type lines alone.
pub fn filter_pool_listing(
    listing: &[DraftCardInstance],
    filter: &PoolFilter,
    cards: Option<&CardDatabase>,
) -> Vec<String> {
    let matcher = PoolFilterMatcher::new(filter, cards);
    listing
        .iter()
        .filter(|card| matcher.matches(card))
        .map(|card| card.instance_id.clone())
        .collect()
}

/// `filter` prepared once for a listing: the per-card test every filtering
/// path shares.
struct PoolFilterMatcher<'a> {
    filter: &'a PoolFilter,
    query: String,
    cards: Option<&'a CardDatabase>,
}

/// Whether `query` occurs in `text` at the start of a word. A query that opens
/// with punctuation, such as a mana symbol, is its own word start.
fn contains_at_word_start(text: &str, query: &str) -> bool {
    let mut in_word = false;
    text.char_indices().any(|(index, letter)| {
        let continues_word = in_word && letter.is_alphanumeric();
        in_word = letter.is_alphanumeric();
        !continues_word && text[index..].starts_with(query)
    })
}

impl<'a> PoolFilterMatcher<'a> {
    fn new(filter: &'a PoolFilter, cards: Option<&'a CardDatabase>) -> Self {
        Self {
            filter,
            query: filter.query.trim().to_lowercase(),
            cards,
        }
    }

    /// The query matches anywhere in a name, and at the start of a word in the
    /// type line and rules text: there "elf" must find "Elf you control" but not
    /// every "itself", and "fly" still finds "flying".
    fn matches_query(&self, card: &DraftCardInstance) -> bool {
        self.query.is_empty()
            || card.name.to_lowercase().contains(&self.query)
            || contains_at_word_start(&card.type_line.to_lowercase(), &self.query)
            || self.card_faces_match(card)
    }

    /// CR 207.1 + CR 712.8: whether the query matches the name, type line, or
    /// rules text of any face of the card `card` names.
    fn card_faces_match(&self, card: &DraftCardInstance) -> bool {
        let Some((cards, face)) = self
            .cards
            .and_then(|cards| Some((cards, cards.get_face_by_name(&card.name)?)))
        else {
            return false;
        };
        std::iter::once(face)
            .chain(cards.other_faces_of_card(face))
            .any(|face| {
                face.name.to_lowercase().contains(&self.query)
                    || contains_at_word_start(
                        &crate::cube::type_line(&face.card_type).to_lowercase(),
                        &self.query,
                    )
                    || face.oracle_text.as_deref().is_some_and(|text| {
                        contains_at_word_start(&text.to_lowercase(), &self.query)
                    })
            })
    }

    /// CR 205.2b + CR 105.2: a card matches a type or color selection through
    /// any of its memberships, not only its exclusive presentation bucket.
    fn matches(&self, card: &DraftCardInstance) -> bool {
        let filter = self.filter;
        self.matches_query(card)
            && (filter.types.is_empty()
                || type_memberships(card)
                    .iter()
                    .any(|kind| filter.types.contains(kind)))
            && (filter.colors.is_empty()
                || color_memberships(card)
                    .iter()
                    .any(|kind| filter.colors.contains(kind)))
            && axis_matches(&filter.rarities, rarity_group(card))
            && filter.mana_value.as_ref().is_none_or(|range| {
                card.cmc >= range.min && range.max.is_none_or(|max| card.cmc <= max)
            })
    }
}

/// Order requested by a limited-pool display within each primary group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolOrderKey {
    ManaValue,
    Color,
    Type,
    Rarity,
    Name,
}

/// The primary grouping a limited-pool display requests: one of the four
/// engine pool axes, each card in exactly one of its groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolGroupingKey {
    ManaValue,
    Color,
    Type,
    Rarity,
}

impl PoolGroupingKey {
    fn groups(
        self,
        pool: &[DraftCardInstance],
        distribution: Option<PackDistribution>,
    ) -> Vec<DraftPoolGroup> {
        let (order, classify) = self.axis();
        match self {
            Self::Type => {
                let same_entry: fn(&DraftCardInstance, &DraftCardInstance) -> bool =
                    match distribution {
                        Some(PackDistribution::AllAtOnce) => same_card_printing,
                        Some(
                            PackDistribution::PickAndPass
                            | PackDistribution::SharedStackPiles { .. },
                        )
                        | None => same_card_name,
                    };
                groups_for(pool, order, classify, true, same_entry)
            }
            Self::Color => groups_for(pool, order, classify, true, same_card_name),
            Self::ManaValue => groups_for(pool, order, classify, false, same_card_name),
            Self::Rarity => source_order_groups_for(pool, order, classify),
        }
    }

    fn axis(
        self,
    ) -> (
        &'static [DraftPoolGroupKind],
        fn(&DraftCardInstance) -> DraftPoolGroupKind,
    ) {
        match self {
            Self::ManaValue => (&CMC_GROUP_ORDER, mana_value_group),
            Self::Color => (&COLOR_GROUP_ORDER, color_group),
            Self::Type => (&TYPE_GROUP_ORDER, type_group),
            Self::Rarity => (&RARITY_GROUP_ORDER, rarity_group),
        }
    }
}

/// What a limited-pool display asks of a listing of physical copies: its
/// primary grouping, an optional secondary order within each group, and a
/// filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolListingRequest {
    /// Use the player view's distribution. Standalone pools group by name.
    #[serde(default)]
    pub distribution: Option<PackDistribution>,
    pub grouping: PoolGroupingKey,
    #[serde(default)]
    pub order: Option<PoolOrderKey>,
    #[serde(default)]
    pub filter: PoolFilter,
}

/// One primary group of a projected listing, its copies in final order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolListingGroup {
    pub kind: DraftPoolGroupKind,
    pub instance_ids: Vec<String>,
}

/// The engine's final projection of a listing for one display request: the
/// copies the filter keeps, by primary group in engine group order, each group
/// in its final order; and the matching and total counts of the listing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolListingProjection {
    /// Non-empty groups only.
    pub groups: Vec<PoolListingGroup>,
    /// Copies of the listing the filter keeps.
    pub matching: usize,
    /// Copies in the listing.
    pub total: usize,
}

/// The single ordering and filtering authority for a limited-pool display:
/// every listing copy the filter keeps, grouped by the requested axis (the
/// exclusive presentation groups, in engine group order), and ordered within
/// its group by the secondary key — or, without one, in the group's own
/// engine order (mana value then name under color and type, name under mana
/// value, listing order under rarity, as [`DraftPoolGroups`] orders them).
/// Name and instance id break ties under a secondary key. The display renders
/// exactly this order and these counts; virtual additions are not physical
/// copies and stay outside it. `cards` is as for [`filter_pool_listing`].
pub fn project_pool_listing(
    listing: &[DraftCardInstance],
    request: &PoolListingRequest,
    cards: Option<&CardDatabase>,
) -> PoolListingProjection {
    let (group_order, classify) = request.grouping.axis();
    let matcher = PoolFilterMatcher::new(&request.filter, cards);
    let group_rank = |order: &[DraftPoolGroupKind], group| {
        order
            .iter()
            .position(|&kind| kind == group)
            .expect("the group order includes every classifier result")
    };
    let matching = listing.iter().filter(|card| matcher.matches(card));
    let Some(key) = request.order else {
        // Reuse the published order, including Sealed's first-seen printing
        // order within each name under Type.
        let kept: Vec<_> = matching.cloned().collect();
        let groups = request
            .grouping
            .groups(&kept, request.distribution)
            .into_iter()
            .map(|group| PoolListingGroup {
                kind: group.kind,
                instance_ids: group
                    .cards
                    .into_iter()
                    .flat_map(|entry| entry.instance_ids)
                    .collect(),
            })
            .collect();
        return PoolListingProjection {
            groups,
            matching: kept.len(),
            total: listing.len(),
        };
    };
    let mut kept: Vec<_> = matching.collect();
    kept.sort_by_cached_key(|&card| {
        let group = group_rank(group_order, classify(card));
        let rank = match key {
            PoolOrderKey::ManaValue => usize::from(card.cmc),
            PoolOrderKey::Color => group_rank(&COLOR_GROUP_ORDER, color_group(card)),
            PoolOrderKey::Type => group_rank(&TYPE_GROUP_ORDER, type_group(card)),
            PoolOrderKey::Rarity => group_rank(&RARITY_GROUP_ORDER, rarity_group(card)),
            PoolOrderKey::Name => 0,
        };
        (group, rank, card.name.as_str(), card.instance_id.as_str())
    });

    let mut groups: Vec<PoolListingGroup> = Vec::new();
    for card in &kept {
        let kind = classify(card);
        match groups.last_mut() {
            Some(group) if group.kind == kind => group.instance_ids.push(card.instance_id.clone()),
            _ => groups.push(PoolListingGroup {
                kind,
                instance_ids: vec![card.instance_id.clone()],
            }),
        }
    }
    PoolListingProjection {
        groups,
        matching: kept.len(),
        total: listing.len(),
    }
}

/// The live state of a [`PackDistribution::SharedStackPiles`] turn, projected
/// for ONE viewer.
///
/// No CR: Winston Draft has no Comprehensive Rules section. See
/// [`PackDistribution::SharedStackPiles`] for the grep-verified statement and
/// the WotC procedural authority.
///
/// **The reveal rule this type exists to enforce.** What a face-down pile
/// CONTAINS is secret; how TALL it is, is not — a player at a physical table
/// can count every pile and the main stack across the table, and withholding
/// those counts would make the endgame adjudication (a final-pile decline needs
/// two main-stack cards) unverifiable by the very player it constrains. So
/// every count here is published to every viewer, and the ONE viewer-scoped
/// field is [`SharedStackPileView::revealed`].
///
/// **WHICH pile is being decided on is public, and that is deliberate.** At a
/// physical table an opponent watches you pick pile 1 up, put it back, and move
/// to pile 2; the cursor is in the open and only the pile's CONTENTS are
/// hidden. [`SharedStackView::active_pile`] is therefore published to every
/// viewer, exactly as [`SharedStackView::active_seat`] is. It also could not be
/// withheld even if the rules wanted it to be: `legality` is asked of
/// `refusal_for` for the ACTIVE seat, whose first guard answers
/// [`SharedStackRefusal::PileNotActive`] for every non-cursor pile. The cursor
/// is therefore the unique pile whose two entries are not both
/// `PileNotActive`, and a gated `active_pile` would be recoverable from the
/// published vector in one line. A secret that the same projection hands back
/// is not a secret; the honest projection is the one that matches the physical
/// game.
///
/// **The order of the main stack is published to NOBODY.** It is the
/// `rng_seed`'s secret and publishing it would make every pile predictable —
/// which is why this type carries a remaining COUNT and has no representation
/// for a main-stack card at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedStackView {
    /// Cards left in the face-down main stack. A count, never the cards: see
    /// the type doc.
    pub main_stack_remaining: usize,
    /// Every undrafted card — the main stack plus every pile. The pod-wide
    /// "cards left in the draft" figure, countable by anyone at the table.
    pub total_cards: usize,
    /// The seat whose decision the reducer will accept. Whose turn it is, is
    /// public at a physical table.
    pub active_seat: u8,
    /// The pile the active seat is deciding on. PUBLIC — published to every
    /// viewer, including both spectator visibilities, for the two reasons the
    /// type doc gives: the cursor is open information at a physical table, and
    /// the published `legality` vector reveals it anyway.
    ///
    /// Not an `Option`, so it cannot be re-gated by accident: a live pile turn
    /// always has a cursor, and a session with no live turn publishes no
    /// `SharedStackView` at all (see `shared_stack_view_for`). A display
    /// layer must NOT read this as "is it my turn" — compare `active_seat`
    /// against the viewer's own seat for that.
    pub active_pile: u8,
    /// The piles, index 0 leftmost, always the distribution's `pile_count`
    /// entries.
    pub piles: Vec<SharedStackPileView>,
    /// Decisions applied since `StartDraft` — EVERY applied decision, not every
    /// completed turn. Published verbatim from
    /// [`SharedStackState::decisions`], which is a monotone change detector and
    /// nothing else.
    ///
    /// This is the field an acknowledging client watches
    /// (`after.shared_stack.decisions > before.shared_stack.decisions`) to
    /// confirm a decision that NAMES NO CARDS: a non-final decline — the most
    /// common Winston action — adds nothing to any pool, so a pool-growth
    /// predicate can never acknowledge it. A count of decisions made is public
    /// at a physical table for the same reason `active_seat` is.
    pub decisions: u32,
    /// The applied decisions this session still retains, oldest first, verbatim
    /// from [`SharedStackState::history`].
    ///
    /// Published to EVERY viewer — every seat and both spectator visibilities —
    /// for exactly the reason [`Self::decisions`] is: it is a record of PUBLIC
    /// events. At a physical table everyone watches which pile a player picked
    /// up, how tall it was, and whether they kept it.
    ///
    /// It carries NO CARD, and that is the invariant to defend when extending
    /// it: see [`SharedStackDecisionRecord`], whose doc says why the contents
    /// must never be added. This vector is unconditional here — it is NOT
    /// behind the `is_active_viewer` gate — so anything card-bearing added to
    /// the record would be published to every spectator at once.
    pub history: Vec<SharedStackDecisionRecord>,
    /// The card THIS VIEWER's most recent forced draw gave them, retained until
    /// they decide again. `None` for every other viewer, always.
    ///
    /// THE ONLY PRIVATE FIELD ON THIS TYPE, and the one place a
    /// `SharedStackView` names a card that is not on the table. A final-pile
    /// decline takes the top of the main stack "no matter what it is", sight
    /// unseen, and drops it straight into the declining seat's pool — so this
    /// is that seat telling itself what it just got. It is emphatically NOT
    /// public: a pool is not public, and an opponent or a spectator learning
    /// which card came off the stack would know a card the format kept secret
    /// from them.
    ///
    /// Gated on the VIEWER'S OWN SEAT, not on `is_active_viewer`: the notice
    /// outlives the turn that produced it — that is the point, the player must
    /// still be able to read it once their turn has ended — and by then the
    /// active seat is somebody else. Reading the active-seat gate here would
    /// show the notice to the opponent and hide it from its owner, in that
    /// order.
    pub forced_draw: Option<DraftCardInstance>,
}

/// One pile, projected for one viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedStackPileView {
    /// Position from the left, 0-based. Published so a client addresses a pile
    /// by the engine's own index rather than by its position in this vector.
    pub index: u8,
    /// How many cards the pile holds. A face-down pile's HEIGHT is visible
    /// across the table, so this is published to every viewer.
    pub total: usize,
    /// The prefix of this pile the VIEWER has already looked at this turn, and
    /// EMPTY for every viewer that is not the active seat.
    ///
    /// Sliced by `SharedStackState::inspected[index]` and never re-derived from
    /// `total`: a decline APPENDS the drawn card, so the card a decline just
    /// added sits beyond the inspected prefix structurally. Deriving the prefix
    /// from the pile's length instead would show the declining seat the card
    /// its own decline drew — the exact leak the `inspected` counter exists to
    /// prevent.
    pub revealed: Vec<DraftCardInstance>,
    /// The engine's legality verdict for every decision on this pile, from the
    /// single authority (`shared_stack::refusal_for`). `refusal: None` means
    /// the decision is legal; the display layer renders this and NEVER computes
    /// legality from `total` or `main_stack_remaining`.
    ///
    /// **Published globally** — identical for every viewer, and asked of the
    /// authority for the ACTIVE seat, not for the viewer. That is a decision,
    /// not an oversight: `PileEmpty` and `NoGuaranteedCard` are both already
    /// derivable from the public counts this same view publishes, so publishing
    /// the verdict to a non-active seat leaks nothing new, while `PileNotActive`
    /// discloses exactly one thing — WHICH pile is the cursor, since every
    /// non-cursor pile answers it and the cursor pile does not. That is public
    /// information, published in its own right as
    /// [`SharedStackView::active_pile`], so this vector and that field agree
    /// rather than one silently undoing the other.
    pub legality: Vec<SharedStackDecisionView>,
}

/// One decision and the engine's verdict on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedStackDecisionView {
    pub decision: SharedStackPileDecision,
    /// `None` means legal. The reducer converts this same value into
    /// [`DraftError::SharedStackDecisionRefused`], so the published verdict and
    /// the enforced one cannot disagree.
    pub refusal: Option<SharedStackRefusal>,
}

/// Engine-authoritative visibility state for [`DraftLogView`].
///
/// Published directly by `draft_log_for_player` so display surfaces never infer
/// hidden seats from `seats.len()` (which misclassifies a completed session
/// whose pre-feature snapshot recorded only one seat's final pick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftLogVisibility {
    /// Only the viewer's own seat is exposed until the draft session completes.
    OwnSeatUntilComplete,
    /// Only the viewer's own seat is exposed because post-draft multiplayer
    /// play occurs outside the draft session (e.g. Commander Draft), so
    /// opponents' picks must stay hidden rather than leaking before that game.
    OwnSeatOnly,
    /// Every seat with recorded picks is exposed.
    AllSeats,
}

/// One card inside a recorded pack snapshot in [`DraftLogPickView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftLogPackCardView {
    pub instance_id: String,
    pub picked: bool,
}

/// One display-ready pick step projected inside [`DraftLogPackGroupView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftLogPickView {
    pub pack_number: u8,
    pub pick_number: u8,
    /// Every card present in the pack before this pick, in pack order,
    /// annotated with whether this seat picked it on this step.
    pub pack_cards: Vec<DraftLogPackCardView>,
    /// Instance IDs picked on this step, in pick order.
    pub picked_instance_ids: Vec<String>,
}

/// One pack's picks for a seat, grouped by `pack_number` in encounter order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftLogPackGroupView {
    pub pack_number: u8,
    pub picks: Vec<DraftLogPickView>,
}

/// One seat's recorded pick history exposed in [`DraftLogView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatDraftLogView {
    pub seat_index: u8,
    pub packs: Vec<DraftLogPackGroupView>,
}

/// Engine-projected pick history for a player view.
///
/// Visibility rule (single authority in `draft_log_visibility` / `draft_log_for_player`):
/// - For procedures with `DraftLaunchCapability::CommanderMultiplayer`,
///   `DraftStatus::Complete` is reached before the multiplayer Commander game
///   begins, so `visibility` stays `OwnSeatOnly` and `seats` exposes ONLY the
///   viewer's own seat.
/// - For all other multi-seat procedures, `visibility` is
///   `OwnSeatUntilComplete` before `DraftStatus::Complete` (exposing ONLY the
///   viewer's own seat) and `AllSeats` at `DraftStatus::Complete` (exposing
///   every seat with recorded picks).
/// - `cards` contains metadata ONLY for instance IDs referenced by visible
///   entries in `seats` — never any unseen card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftLogView {
    pub visibility: DraftLogVisibility,
    pub seats: Vec<SeatDraftLogView>,
    pub cards: BTreeMap<String, DraftCardInstance>,
}

/// Filtered draft state for a specific player. Built from scratch (not a reference
/// into DraftSession) to prevent accidental hidden state leakage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftPlayerView {
    #[serde(default, skip_serializing_if = "DraftFlow::is_legacy")]
    pub flow: DraftFlow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fifo: Option<FifoPlayerView>,
    /// Current draft status
    pub status: DraftStatus,
    /// Draft kind (Quick/Premier/Traditional/Sealed)
    pub kind: DraftKind,
    /// View-safe source metadata. This is never the persisted `DraftSource`:
    /// Chaos assignment matrices remain host-only.
    pub source: DraftSourceView,
    /// Engine-authorized post-draft game launch. This is a procedure-derived
    /// capability, not a client inference from the draft-kind label: a
    /// completed pod only offers a game when the procedure says it can.
    pub launch_capability: DraftLaunchCapability,
    /// How this procedure delivers boosters to seats, published for the same
    /// reason [`Self::launch_capability`] is: it is a PROCEDURE fact a display
    /// layer needs and must not infer from the kind label.
    ///
    /// NOT status-gated, and that is the point. `shared_stack` is published only
    /// while the session is `Drafting`, so a surface that asked "is this a
    /// shared stack" by testing it would answer YES during the draft and NO
    /// everywhere after — in deckbuilding, in a pod-status dialog, at the
    /// standings — and would quietly go back to describing a Winston pod as a
    /// pack-passing one the moment the last card was taken. Same reasoning as
    /// [`Self::play_first_chooser`], which is deliberately not status-gated
    /// because the fact it carries outlives the draft too.
    pub distribution: PackDistribution,
    /// CR 903.3 / CR 903.13f: number of commanders the deck must designate
    /// under this draft procedure. This is a count, not a boolean, because
    /// Commander deck construction can require multiple designated cards.
    pub commanders_required: u8,
    /// Which pack round (0, 1, 2)
    pub current_pack_number: u8,
    /// Which pick within the current pack
    pub pick_number: u8,
    /// Current pass direction
    pub pass_direction: PassDirection,
    /// The viewer's current pack (None if between packs or not their turn)
    pub current_pack: Option<Vec<DraftCardInstance>>,
    /// CR 903.13b: how many cards the viewer's next pick step takes from
    /// `current_pack` — `min(cards_per_pick, remaining pack size)`, the exact
    /// count `pick_pass::apply_pick_inner` enforces. 0 when there is no
    /// pending pack.
    ///
    /// Published so the display layer never re-derives it: the count is 1 for
    /// the four CR 905.1a kinds, 2 for `CommanderDraft`, and drops to 1 on an
    /// odd pack's final step — a distinction no per-kind lookup can make.
    /// `Winston` is not a consumer at all: this is a pick-and-pass STEP
    /// counter, and a shared-stack turn is a whole-pile decision with no pick
    /// step.
    pub required_pick_count: usize,
    /// Engine-owned selection interaction for this draft procedure. This stays
    /// ordered for Commander Draft's one-card final step, unlike
    /// `required_pick_count`.
    pub pick_selection_mode: PickSelectionMode,
    /// The viewer's drafted pool
    pub pool: Vec<DraftCardInstance>,
    /// CR 702.139a: the companion the viewer's ACCEPTED deck submission
    /// designated, read from the authoritative session. Published on the
    /// viewer's own view only (a designation is private to its owner), so a
    /// client that reloads or rejoins restores what the host accepted rather
    /// than inferring it from local state it may have lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_companion: Option<String>,
    /// The owner's accepted main deck and its optional canonical printing rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_main_deck: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_main_printings: Option<Vec<engine::types::card_printing::DeckPrinting>>,
    /// Drafted cards whose effects can be activated during a later pick.
    pub draft_effects: Vec<DraftCardInstance>,
    /// Engine-defined groups for displaying the viewer's pool without client-side
    /// card classification, ordering, or deduplication.
    pub pool_groups: DraftPoolGroups,
    /// Each of the viewer's sealed packs, in opening order. Present only for
    /// sealed events so clients can present the engine-generated pulls without
    /// reconstructing packs from a flattened pool.
    pub sealed_packs: Option<Vec<Vec<DraftCardInstance>>>,
    /// Public info for all seats
    pub seats: Vec<SeatPublicView>,
    /// Cards in the booster currently being drafted (for UI progress display).
    /// Multi-set drafts mix booster sizes, so this tracks `current_pack_number`
    /// rather than describing the session as a whole — see `pack_sizes`.
    pub cards_per_pack: u8,
    /// Cards in each booster of the session, in pack order. Engine-derived so
    /// clients render per-pack progress without reconstructing pack shape.
    pub pack_sizes: Vec<u8>,
    /// The set filling each booster, in pack order. Multi-set drafts open a
    /// different set each round; single-set drafts repeat one code. Cube
    /// sources report the cube id for every pack.
    pub pack_set_codes: Vec<String>,
    /// CR 903.13b: pick STEPS in each booster, in pack order — the per-pack
    /// counterpart of `pick_steps_per_pack`. A progress display measures each
    /// booster against this, never against `pack_sizes`: the two differ
    /// whenever a kind takes more than one card per step.
    pub pack_pick_steps: Vec<u8>,
    /// CR 903.13b: how many pick STEPS the booster currently being drafted
    /// contains for this kind — `cards_per_pack.div_ceil(cards_per_pick)`.
    /// `pick_number` counts steps, not cards, so this is the denominator a
    /// progress display can actually reach: a 14-card Commander pack is 7
    /// steps, not 14. Derived from `cards_per_pack`, so it tracks
    /// `current_pack_number` for the same reason that field does — a multi-set
    /// draft whose packs differ in size also differs in step count per pack.
    ///
    /// Published so the display layer never re-derives it. A client that
    /// divided `cards_per_pack` itself would be a second authority for
    /// CR 903.13b's step rule, and it would be right for the four CR 905.1a
    /// kinds and wrong by 2x for `CommanderDraft`.
    pub pick_steps_per_pack: u8,
    /// Total pack count (for UI progress display)
    pub pack_count: u8,
    /// Minimum main deck size for this draft.
    pub min_deck_size: usize,
    /// Cards available in unlimited quantity during deck construction.
    pub addable_cards: Vec<String>,
    /// CR 903.13e: every commander filler this draft's booster sets grant, and
    /// each one's cap. EMPTY when no contained set grants one.
    ///
    /// Plural because CR 903.13e states its grants per contained set: a draft
    /// that opened Commander Masters and Battle for Baldur's Gate boosters
    /// satisfies both conditions and concedes both cards.
    ///
    /// Deliberately NOT folded into `addable_cards`, whose contract is
    /// *unlimited quantity* -- the exact property CR 903.13e denies. Engine-
    /// derived: the client must never re-derive it from the set codes.
    /// Rendered by `PoolPanel` (the grant lines) and by `LimitedDeckBuilder`
    /// (the addable list); the caps and the CR 903.13e commander-condition stay
    /// engine-enforced in `validate_limited_deck`. At most
    /// [`MAX_VIEW_GRANTABLE_COMMANDER_FILLERS`] entries.
    pub grantable_commander_fillers: Vec<GrantableCommanderFiller>,
    /// CR 903.13f(3): every set this draft was latched to, as OPAQUE courier
    /// tokens for the engine functions that map contained sets to a
    /// deck-construction concession (`commanderPartnerCandidates`). EMPTY for
    /// a cube and for every kind outside CR 903.13's scope.
    ///
    /// Plural for the same reason as `grantable_commander_fillers`: both rules
    /// ask what the draft CONTAINED, and a mixed-set draft contained all of
    /// them. Publishing one representative would silently drop the grants the
    /// others make.
    ///
    /// The display layer passes them back to the engine and NEVER interprets
    /// them: which sets grant what is engine knowledge, tabled once in
    /// `deck_validation::DRAFT_SET_CONCESSIONS`. In particular they must never
    /// be reconstructed from a pool card's `set_code` -- the filler cards are
    /// printed in the granting sets' own boosters, so a card's printing is
    /// evidence of the grant in neither direction.
    pub draft_set_codes: Vec<String>,
    /// Milliseconds remaining on the pick timer. Always None from the reducer;
    /// the P2P host injects the authoritative value on the wire.
    pub timer_remaining_ms: Option<u32>,
    /// Tournament standings, sorted by match_wins descending. Empty before pairings.
    pub standings: Vec<StandingEntry>,
    /// Current tournament round (0 = not started).
    pub current_round: u8,
    /// The round pairings may next be generated for. Engine-derived from the
    /// single authority (`DraftSession::next_pairing_round`) so clients never
    /// recompute it. Always >= 1. Published unconditionally, so once `status`
    /// is `Complete` it names a round that can never be generated
    /// (`apply_generate_pairings` accepts only `Deckbuilding`/`Pairing`/
    /// `RoundComplete`) — read `current_round` on a finished pod.
    pub next_pairing_round: u8,
    /// Tournament format from config.
    pub tournament_format: TournamentFormat,
    /// Pod policy from config.
    pub pod_policy: PodPolicy,
    /// Effective pick-clock classification when known to the authority
    /// publishing the view. Absent (`None`) when omitted by an older peer or
    /// when a legacy-barrier core session does not own an external host timer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_clock: Option<PickClockClassification>,
    /// What the session does once every seat has submitted a deck: an
    /// in-session tournament, or completion with play arranged outside it
    /// (CR 903.13a: Commander Draft). Published for the same reason as
    /// [`Self::launch_capability`]: it is a PROCEDURE fact a display layer
    /// needs (whether a submitted deck faces rounds at all) and must not
    /// infer from the kind label.
    pub post_draft_play: PostDraftPlay,
    /// Whether the viewer may submit (or revise) a deck now. Engine-derived from
    /// `DraftSession::deck_submission_open` so clients never re-derive it from
    /// `status` + `pod_policy`. Defaulted for views from hosts predating it.
    #[serde(default)]
    pub deck_submission_open: bool,
    /// Pairings for the current round.
    pub pairings: Vec<PairingView>,
    /// Resolved match configuration owned by the draft engine.
    pub match_config: MatchConfig,
    /// The live shared-stack turn, for kinds whose distribution is
    /// [`PackDistribution::SharedStackPiles`]. `None` for every other kind, and
    /// `None` once the draft has left `DraftStatus::Drafting`.
    ///
    /// **`Some` means exactly "a pile turn is live".** The session RETAINS its
    /// `shared_stack` past the `Drafting -> Deckbuilding` transition (it is the
    /// card-conservation evidence a completed draft's audits read, and
    /// `validate_persisted_snapshot` keys its rules on it), so the status gate
    /// lives here, in the projection. A completed pod therefore publishes no
    /// legality vector at all rather than a live-looking one over an empty
    /// board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_stack: Option<SharedStackView>,
    /// The seat that chooses who plays first in the games after the draft.
    ///
    /// WotC "Casual Formats": "Player A gets to draft first, while Player B
    /// gets to choose whether he or she wants to play first during the games."
    /// Derived from the LATCHED `SharedStackState::starting_seat`, so it is
    /// engine knowledge and the client never infers it from whose turn it
    /// currently is — `active_seat` moves every turn and cannot answer who
    /// started.
    ///
    /// `None` for any pod larger than two seats: the published rules define
    /// "Player B" only for the two-player game, and inventing a rule for a 3-4
    /// seat pod would be fabrication. Also `None` for every kind with no shared
    /// stack.
    ///
    /// Deliberately NOT status-gated, unlike `shared_stack`: the choice is
    /// exercised in the games AFTER the draft, so gating it to `Drafting` would
    /// withdraw it exactly when it becomes usable. It is read from the same
    /// retained latch either way.
    ///
    /// **ADVISORY, NOT ENFORCED.** Game one's CR 103.1 chooser is the d20
    /// contest winner, who answers `WaitingFor::ChooseStartingPlayer`
    /// (`engine::game::engine::start_game`, reached through
    /// `server_core::session::GameSession::start_game`). Binding this seat as
    /// that chooser is not done, so the field stays advisory and the players
    /// apply it as they do at a physical table, and the UI says so in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_first_chooser: Option<u8>,
    /// Pick-by-pick draft log visible to this player.
    ///
    /// Before `DraftStatus::Complete`, contains only the viewer's own recorded
    /// picks so no hidden information leaks during play. Once
    /// `DraftStatus::Complete`, contains every seat with recorded picks, except
    /// in Commander Draft, where it still contains only the viewer's.
    /// `None` when no visible picks exist (Lobby, Sealed, Winston, before Pick 1,
    /// or pre-log snapshots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_log: Option<DraftLogView>,
}

/// Re-export view-facing types from `types` for convenience.
pub use crate::types::{DraftLaunchCapability, SpectatorVisibility};

/// Whether the draft has finished assigning boosters. Only then may a player
/// learn their completed Chaos sequence and the actual pod-wide set union.
/// Lobby, drafting, Review, paused, and abandoned sessions can still contain unopened
/// boosters, so those states deliberately retain only the candidate intent.
fn chaos_assignments_are_complete(status: DraftStatus) -> bool {
    match status {
        DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete
        | DraftStatus::Complete => true,
        DraftStatus::Lobby
        | DraftStatus::Drafting
        | DraftStatus::Review
        | DraftStatus::Paused
        | DraftStatus::Abandoned => false,
    }
}

fn set_source_view_for_player(
    layout: &SetLayout,
    status: DraftStatus,
    seat_index: u8,
    current_pack_number: u8,
    current_pack_origin: Option<u8>,
) -> SetLayoutView {
    match layout {
        SetLayout::UniformByRound { codes } => SetLayoutView::UniformByRound {
            codes: codes.clone(),
        },
        SetLayout::Chaos {
            candidate_codes,
            assignments,
        } => {
            let assignments_complete = chaos_assignments_are_complete(status);
            SetLayoutView::Chaos {
                candidate_codes: candidate_codes.clone(),
                current_pack_code: (status == DraftStatus::Drafting)
                    .then(|| {
                        current_pack_origin.and_then(|origin| {
                            assignments
                                .get(usize::from(origin))
                                .and_then(|rounds| rounds.get(usize::from(current_pack_number)))
                                .cloned()
                        })
                    })
                    .flatten(),
                completed_own_pack_codes: assignments_complete
                    .then(|| assignments.get(usize::from(seat_index)).cloned())
                    .flatten(),
                actual_set_codes: assignments_complete.then(|| {
                    layout
                        .actual_set_codes()
                        .into_iter()
                        .map(str::to_string)
                        .collect()
                }),
            }
        }
    }
}

fn source_view_for_player(session: &DraftSession, seat_index: u8) -> DraftSourceView {
    match &session.config.source {
        DraftSource::Set { layout } => DraftSourceView::Set {
            layout: set_source_view_for_player(
                layout,
                if session.config.flow == DraftFlow::FifoAsync
                    && session
                        .fifo
                        .as_ref()
                        .and_then(|fifo| fifo.paused)
                        .is_some_and(|paused| paused.phase == DraftActivePhase::Drafting)
                {
                    DraftStatus::Drafting
                } else {
                    session.status
                },
                seat_index,
                session.current_pack_number,
                current_pack_origin(session, seat_index),
            ),
        },
        DraftSource::Cube { id, name } => DraftSourceView::Cube {
            id: id.clone(),
            name: name.clone(),
        },
    }
}

/// The opening seat of a player's live booster. A Chaos assignment belongs to
/// this origin, not the seat holding the booster after a pass.
fn current_pack_origin(session: &DraftSession, seat_index: u8) -> Option<u8> {
    if session.config.flow == DraftFlow::FifoAsync {
        return session
            .head_metadata(seat_index)
            .map(|head| head.opening_seat);
    }
    session
        .current_pack
        .get(usize::from(seat_index))
        .and_then(Option::as_ref)
        .filter(|pack| !pack.0.is_empty())?;
    session
        .current_pack_origins
        .get(usize::from(seat_index))
        .copied()
        .flatten()
}

fn source_view_for_spectator(session: &DraftSession) -> DraftSourceView {
    match &session.config.source {
        DraftSource::Set { layout } => DraftSourceView::Set {
            layout: match layout {
                SetLayout::UniformByRound { codes } => SetLayoutView::UniformByRound {
                    codes: codes.clone(),
                },
                SetLayout::Chaos {
                    candidate_codes, ..
                } => SetLayoutView::Chaos {
                    candidate_codes: candidate_codes.clone(),
                    current_pack_code: None,
                    completed_own_pack_codes: None,
                    actual_set_codes: None,
                },
            },
        },
        DraftSource::Cube { id, name } => DraftSourceView::Cube {
            id: id.clone(),
            name: name.clone(),
        },
    }
}

/// View-safe source metadata for a pre-start lobby (`DraftStatus::Lobby`),
/// applying the same Chaos assignment redaction as [`filter_for_player`].
pub fn lobby_source_view(source: &DraftSource) -> DraftSourceView {
    match source {
        DraftSource::Set { layout } => DraftSourceView::Set {
            layout: set_source_view_for_player(layout, DraftStatus::Lobby, 0, 0, None),
        },
        DraftSource::Cube { id, name } => DraftSourceView::Cube {
            id: id.clone(),
            name: name.clone(),
        },
    }
}

/// Legacy progress metadata that remains safe for every viewer.
///
/// Uniform drafts expose their round sequence by expanding via
/// [`DraftSource::set_code_for_pack`], cubes repeat their cube id, and Chaos
/// intentionally returns no sequence so callers use `DraftSourceView`'s scoped
/// values instead of treating seat zero's schedule as public.
pub fn visible_pack_set_codes_for_source(source: &DraftSource, pack_count: u8) -> Vec<String> {
    match source {
        DraftSource::Set {
            layout: SetLayout::UniformByRound { .. },
        }
        | DraftSource::Cube { .. } => (0..pack_count)
            .map(|pack| source.set_code_for_pack(pack))
            .collect(),
        DraftSource::Set {
            layout: SetLayout::Chaos { .. },
        } => Vec::new(),
    }
}

fn visible_pack_set_codes(session: &DraftSession) -> Vec<String> {
    visible_pack_set_codes_for_source(&session.config.source, session.config.pack_count)
}

fn visible_chaos_concessions(session: &DraftSession) -> bool {
    !matches!(
        &session.config.source,
        DraftSource::Set {
            layout: SetLayout::Chaos { .. }
        }
    ) || chaos_assignments_are_complete(session.status)
}

/// Filtered view for spectators watching a draft.
///
/// Public mode hides all private information (pools, packs).
/// Omniscient mode exposes all pools and current packs for all seats, except
/// Chaos sources: a spectator connection is not an authenticated host export,
/// so Chaos keeps every assignment-bearing card view private.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectatorDraftView {
    #[serde(default, skip_serializing_if = "DraftFlow::is_legacy")]
    pub flow: DraftFlow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fifo: Option<FifoPublicView>,
    pub status: DraftStatus,
    pub kind: DraftKind,
    /// View-safe source metadata. A Chaos spectator receives candidate intent,
    /// never any seat's assignment or future booster identity.
    pub source: DraftSourceView,
    pub current_pack_number: u8,
    pub pick_number: u8,
    pub pass_direction: PassDirection,
    pub seats: Vec<SeatPublicView>,
    /// Cards in the booster currently being drafted. See
    /// [`DraftPlayerView::cards_per_pack`].
    pub cards_per_pack: u8,
    /// Cards in each booster of the session, in pack order.
    pub pack_sizes: Vec<u8>,
    /// The set filling each booster, in pack order.
    pub pack_set_codes: Vec<String>,
    /// CR 903.13b: mirrors `DraftPlayerView::pack_pick_steps`; see that field.
    pub pack_pick_steps: Vec<u8>,
    /// CR 903.13b: mirrors `DraftPlayerView::pick_steps_per_pack`; see that
    /// field. Present on both views because `DraftProgress` renders either
    /// shape through one shared prop contract.
    pub pick_steps_per_pack: u8,
    pub pack_count: u8,
    pub min_deck_size: usize,
    pub addable_cards: Vec<String>,
    /// CR 903.13e: every commander filler this draft's booster sets grant, and
    /// each one's cap. Chaos spectators receive an empty list: those grants
    /// are published only to a deckbuilding owner once all assignments finish.
    pub grantable_commander_fillers: Vec<GrantableCommanderFiller>,
    pub standings: Vec<StandingEntry>,
    pub current_round: u8,
    pub tournament_format: TournamentFormat,
    pub pod_policy: PodPolicy,
    pub pairings: Vec<PairingView>,
    /// Resolved match configuration owned by the draft engine.
    pub match_config: MatchConfig,
    /// Populated only in `Omniscient` mode. Each inner Vec is a seat's pool.
    pub pools: Option<Vec<Vec<DraftCardInstance>>>,
    /// Populated only in `Omniscient` mode. Each entry is a seat's current pack.
    pub current_packs: Option<Vec<Option<Vec<DraftCardInstance>>>>,
    /// The live shared-stack turn with NO PILE CONTENTS, in BOTH visibilities.
    /// The counts and the cursor ([`SharedStackView::active_pile`]) are
    /// published here as they are to every viewer — both are open information
    /// at a physical table. What is withheld is `revealed`, and only that. See
    /// [`DraftPlayerView::shared_stack`] for the status gate, which is the
    /// same here.
    ///
    /// **`Omniscient` publishes exactly what `Public` does, and that is
    /// deliberate.** `Omniscient` exposes `pools` and `current_packs` because
    /// those are information SOME PLAYER AT THE TABLE ALREADY HOLDS. A pile's
    /// face-down contents are information NO PLAYER holds — the active seat
    /// holds only its own inspected prefix — so an omniscient spectator seeing
    /// pile contents would know strictly more than every player at the table,
    /// and a spectator socket is a live side channel into the one secret the
    /// format's entire tension rests on. The tree already draws this line for
    /// Chaos sources, which redact for the same reason: an ordinary spectator
    /// socket is not an authenticated host export.
    ///
    /// Enforced structurally rather than by an arm that could drift: the
    /// spectator call site passes `None` for the viewer's seat, and
    /// `shared_stack_view`'s reveal test compares against `active_seat`, which
    /// `None` can never equal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_stack: Option<SharedStackView>,
}

/// The ONE shared-stack projection, used by every builder and every viewer.
///
/// `viewer_seat` is `Some(seat)` for a player view and `None` for a spectator
/// view, and that is what makes the spectator's contents-free projection
/// STRUCTURAL: the reveal test below is `viewer_seat == Some(active_seat)`, and
/// `None` can never satisfy it, so there is no second builder to drift and no
/// `Omniscient` arm that could one day be taught to reveal (see
/// [`SpectatorDraftView::shared_stack`] for why it must not be).
///
/// That gate now guards `revealed` and nothing else. `active_pile` is public
/// (see [`SharedStackView::active_pile`]), so `is_active_viewer` has exactly
/// one consumer below — which is what keeps the secret and the projection in
/// agreement rather than merely adjacent.
///
/// Legality is READ from `shared_stack::refusal_for`, the single authority the
/// reducer enforces, and asked for the ACTIVE seat so the vector is identical
/// for every viewer. Nothing here re-derives a verdict from a pile size.
fn shared_stack_view(state: &SharedStackState, viewer_seat: Option<u8>) -> SharedStackView {
    let is_active_viewer = viewer_seat == Some(state.active_seat);

    let piles: Vec<SharedStackPileView> = state
        .piles
        .iter()
        .enumerate()
        .map(|(i, pile)| {
            let index = i as u8;
            SharedStackPileView {
                index,
                total: pile.len(),
                revealed: if is_active_viewer {
                    // Sliced by `inspected[i]`, NEVER by `pile.len()`. A
                    // decline APPENDS the card it draws, so that card sits
                    // beyond this prefix structurally; re-deriving the prefix
                    // from the length would hand the declining seat the very
                    // card its own decline just drew.
                    //
                    // Clamped rather than indexed raw: `validate_persisted_snapshot`
                    // already refuses an imported `inspected[i] > piles[i].len()`,
                    // and the clamp can only ever REDUCE what is published, so a
                    // corrupt in-memory state truncates instead of panicking a
                    // view builder.
                    let seen = state.inspected.get(i).copied().unwrap_or(0).min(pile.len());
                    pile[..seen].to_vec()
                } else {
                    Vec::new()
                },
                legality: SharedStackPileDecision::ALL
                    .into_iter()
                    .map(|decision| SharedStackDecisionView {
                        decision,
                        refusal: shared_stack::refusal_for(
                            state,
                            state.active_seat,
                            index,
                            decision,
                        ),
                    })
                    .collect(),
            }
        })
        .collect();

    SharedStackView {
        main_stack_remaining: state.main_stack.len(),
        total_cards: state.main_stack.len() + piles.iter().map(|pile| pile.total).sum::<usize>(),
        active_seat: state.active_seat,
        // Unconditional: the cursor is public. See the field doc.
        active_pile: state.cursor,
        piles,
        decisions: state.decisions,
        // Verbatim, and deliberately OUTSIDE the `is_active_viewer` gate: these
        // are public events. The engine keeps the history bounded
        // (`SHARED_STACK_HISTORY_CAPACITY`), so this clone is bounded too.
        history: state.history.clone(),
        // The VIEWER'S OWN seat, never `active_seat`. A spectator (`None`)
        // indexes nothing and is told nothing, which is the fail-closed
        // direction: `and_then` on the viewer's seat means every path that does
        // not name a seat yields `None` without a special case.
        forced_draw: viewer_seat
            .and_then(|seat| state.forced_draws.get(usize::from(seat)).cloned())
            .flatten(),
    }
}

/// The shared-stack projection for one viewer, gated on a live pile turn.
///
/// The session retains its `shared_stack` past the terminal transition, so the
/// status gate is HERE and `view.shared_stack.is_some()` means exactly "a pile
/// turn is live" — the discriminator a rendering layer keys on.
fn shared_stack_view_for(
    session: &DraftSession,
    is_drafting: bool,
    viewer_seat: Option<u8>,
) -> Option<SharedStackView> {
    let state = session.shared_stack.as_ref()?;
    is_drafting.then(|| shared_stack_view(state, viewer_seat))
}

/// The seat the format gives the play/draw choice to. See
/// [`DraftPlayerView::play_first_chooser`] for the rule, the two-seat scope and
/// the advisory boundary.
///
/// Read from the LATCHED `starting_seat`, never from `active_seat`, and
/// deliberately not status-gated: the choice is exercised after the draft.
fn play_first_chooser(session: &DraftSession) -> Option<u8> {
    let state = session.shared_stack.as_ref()?;
    // `seats.len()`, never `config.pod_size`, whose serde default is an
    // unconditional 8 regardless of kind.
    (session.seats.len() == 2).then(|| (state.starting_seat + 1) % 2)
}

/// The single authority for a seat's [`PickStatus`], dispatched on the
/// procedure's distribution.
///
/// Both view builders call this instead of each carrying the same expression,
/// because the pick-and-pass expression is WRONG for a shared stack rather than
/// merely imprecise: no seat ever holds a `current_pack` under
/// [`PackDistribution::SharedStackPiles`], so `current_pack[i].is_some()` is
/// `false` for every seat and the whole pod would report `Picked` while a turn
/// is live.
fn pick_status_for(session: &DraftSession, seat_index: usize, is_drafting: bool) -> PickStatus {
    if !is_drafting {
        return PickStatus::NotDrafting;
    }
    match session.kind.procedure().distribution {
        // Verbatim the expression both builders carried before this dispatch
        // existed: a seat holding a pack owes a pick, and a seat that has
        // passed it does not.
        PackDistribution::PickAndPass | PackDistribution::AllAtOnce => {
            if session.head_pack(seat_index as u8).is_some() {
                PickStatus::Pending
            } else {
                PickStatus::Picked
            }
        }
        PackDistribution::SharedStackPiles { .. } => match session.shared_stack.as_ref() {
            Some(state) if state.active_seat == seat_index as u8 => PickStatus::Pending,
            Some(_) => PickStatus::Waiting,
            // A shared-stack session with NO stack is `NotDrafting`, stated
            // rather than left to luck: it is reachable from a hand-built or
            // corrupt session, and it is the answer that makes a
            // `DraftKind::ALL` fold over the view builders survive by design.
            None => PickStatus::NotDrafting,
        },
    }
}

/// Generate a spectator view of the draft session.
///
/// Visibility is read from session.config.spectator_visibility (set by host at creation).
/// Public mode hides all private information (pools, packs).
/// Omniscient mode exposes all pools and current packs for all seats.
pub fn filter_for_spectator(
    session: &DraftSession,
    visibility: SpectatorVisibility,
) -> SpectatorDraftView {
    let is_drafting = session.status == DraftStatus::Drafting;
    let distribution = session.kind.procedure().distribution;

    let seats = session
        .seats
        .iter()
        .enumerate()
        .map(|(i, seat)| {
            let player_id_for_seat = match seat {
                DraftSeat::Human { player_id, .. } => Some(*player_id),
                DraftSeat::Bot { .. } => None,
            };

            let pick_status = pick_status_for(session, i, is_drafting);

            SeatPublicView {
                fifo_progress: fifo_progress_view(session, i),
                seat_index: i as u8,
                display_name: match seat {
                    DraftSeat::Human { display_name, .. } => display_name.clone(),
                    DraftSeat::Bot { name, .. } => name.clone(),
                },
                is_bot: matches!(seat, DraftSeat::Bot { .. }),
                connected: match seat {
                    // Source of truth: the runtime `connected_seats` bitmap,
                    // populated via `DraftAction::SetSeatConnected` by the host
                    // adapter on (dis)connect. Bots are always considered
                    // connected by construction. `get_or(.., true)` so an
                    // in-flight save deserialised before `ensure_len` runs
                    // shows seats as connected, not as a wall of disconnect dots.
                    DraftSeat::Human { .. } => session.connected_seats.get_or(i as u8, true),
                    DraftSeat::Bot { .. } => true,
                },
                has_submitted_deck: player_id_for_seat
                    .map(|pid| session.submitted_decks.contains_key(&pid))
                    .unwrap_or(false),
                pick_status,
                // A pick-and-pass PACK counter, and 0 for a shared stack by
                // construction: no seat holds a `current_pack` under
                // `PackDistribution::SharedStackPiles`. Per-seat Winston status
                // is carried by `pick_status` and `shared_stack.active_seat`,
                // never by this.
                active_pack_count: active_pack_count(session, i as u8),
                drafted_card_count: session.pools[i].len(),
                face_up_draft_cards: face_up_draft_cards(distribution, &session.pools[i]),
            }
        })
        .collect();

    let standings = compute_standings(session);
    let pairings = compute_pairing_views(session);

    let chaos_source = matches!(
        &session.config.source,
        DraftSource::Set {
            layout: SetLayout::Chaos { .. }
        }
    );
    let (pools, current_packs) = match (visibility, chaos_source) {
        (_, true) | (SpectatorVisibility::Public, false) => (None, None),
        (SpectatorVisibility::Omniscient, false) => {
            let pools = Some(session.pools.clone());
            // One entry per seat in `seats`, never `config.pod_size` (see
            // `play_first_chooser`).
            let packs = Some(
                (0..session.seats.len())
                    .map(|seat| {
                        u8::try_from(seat)
                            .ok()
                            .and_then(|seat| session.head_pack(seat))
                            .map(|pack| pack.0.clone())
                    })
                    .collect(),
            );
            (pools, packs)
        }
    };

    SpectatorDraftView {
        flow: session.config.flow,
        fifo: fifo_public_view(session),
        status: session.status,
        kind: session.kind,
        source: source_view_for_spectator(session),
        current_pack_number: session.current_pack_number,
        pick_number: session.pick_number,
        pass_direction: session.pass_direction,
        seats,
        cards_per_pack: visible_pack_size(session, None),
        pack_sizes: if private_chaos_sizes(session) {
            Vec::new()
        } else {
            session.pack_size_sequence()
        },
        pack_set_codes: visible_pack_set_codes(session),
        pack_pick_steps: if private_chaos_sizes(session) {
            Vec::new()
        } else {
            session.pack_pick_step_sequence()
        },
        pick_steps_per_pack: session
            .kind
            .procedure()
            .pick_steps_per_pack(visible_pack_size(session, None)),
        pack_count: session.config.pack_count,
        min_deck_size: session.config.min_deck_size,
        addable_cards: session.config.addable_cards.display_names(),
        // CR 903.13e: read from the latch, never re-derived here.
        grantable_commander_fillers: matches!(
            &session.config.source,
            DraftSource::Set {
                layout: SetLayout::Chaos { .. }
            }
        )
        .then(Vec::new)
        .unwrap_or_else(|| session_concessions(session).fillers),
        standings,
        current_round: session.current_round,
        tournament_format: session.config.tournament_format,
        pod_policy: session.config.pod_policy,
        pairings,
        match_config: session.kind.match_config(),
        pools,
        current_packs,
        // `None` for the viewer's seat: a spectator has no seat, so the reveal
        // test inside can never pass. Counts only, in BOTH visibilities.
        shared_stack: shared_stack_view_for(session, is_drafting, None),
    }
}

/// Split a sealed pool back into the boosters it was opened from.
///
/// Sealed pools are stored flat, in opening order. A multi-set sealed event
/// mixes booster sizes, so the split follows the per-pack sizes the session
/// recorded rather than a single chunk width. Any remainder (a pool that does
/// not match the recorded sizes) is returned as a final pack so no card is
/// silently dropped from the display.
fn split_by_pack_size(
    pool: &[DraftCardInstance],
    session: &DraftSession,
) -> Vec<Vec<DraftCardInstance>> {
    let mut packs = Vec::with_capacity(usize::from(session.config.pack_count));
    let mut rest = pool;
    for size in session.pack_size_sequence() {
        if rest.is_empty() {
            break;
        }
        let (pack, remainder) = rest.split_at(usize::from(size).min(rest.len()));
        packs.push(pack.to_vec());
        rest = remainder;
    }
    if !rest.is_empty() {
        packs.push(rest.to_vec());
    }
    packs
}

/// Produce a filtered view of the draft session for a specific seat.
///
/// The viewer sees:
/// - Their own current pack and pool
/// - Public draft status, kind, pack/pick numbers, direction
/// - Public seat info (names, connected status, submission status)
///
/// The viewer does NOT see:
/// - Other players' packs or pools
/// - RNG seed
/// - Bot rankings or archetypes
/// - Unopened packs (packs_by_seat)
/// - Other players' deck submissions
pub fn filter_for_player(session: &DraftSession, seat_index: u8) -> DraftPlayerView {
    let idx = seat_index as usize;

    let current_pack = session
        .head_pack(seat_index)
        .map(|p| match &session.config.source {
            DraftSource::Set { .. } => set_pack_in_rarity_order(&p.0),
            DraftSource::Cube { .. } => p.0.clone(),
        });

    let pool = session.pools.get(idx).cloned().unwrap_or_default();
    let distribution = session.kind.procedure().distribution;
    let draft_effects = face_up_draft_cards(distribution, &pool);
    // Only an all-at-once kind has unopened packs to project onto the view; a
    // pick-and-pass kind's pool is not chunked into packs. The split follows the
    // per-pack sizes the session recorded rather than a single uniform chunk
    // width, because a multi-set event's boosters differ in size.
    let sealed_packs = match distribution {
        PackDistribution::AllAtOnce => Some(split_by_pack_size(&pool, session)),
        PackDistribution::PickAndPass | PackDistribution::SharedStackPiles { .. } => None,
    };
    let pool_groups = DraftPoolGroups::from_pool_with_distribution(
        &pool,
        &session.config.source,
        Some(distribution),
    );

    let is_drafting = session.status == DraftStatus::Drafting;

    let seats = session
        .seats
        .iter()
        .enumerate()
        .map(|(i, seat)| {
            let player_id_for_seat = match seat {
                DraftSeat::Human { player_id, .. } => Some(*player_id),
                DraftSeat::Bot { .. } => None,
            };

            let pick_status = pick_status_for(session, i, is_drafting);

            SeatPublicView {
                fifo_progress: fifo_progress_view(session, i),
                seat_index: i as u8,
                display_name: match seat {
                    DraftSeat::Human { display_name, .. } => display_name.clone(),
                    DraftSeat::Bot { name, .. } => name.clone(),
                },
                is_bot: matches!(seat, DraftSeat::Bot { .. }),
                connected: match seat {
                    // Source of truth: the runtime `connected_seats` bitmap,
                    // populated via `DraftAction::SetSeatConnected` by the host
                    // adapter on (dis)connect. Bots are always considered
                    // connected by construction. `get_or(.., true)` so an
                    // in-flight save deserialised before `ensure_len` runs
                    // shows seats as connected, not as a wall of disconnect dots.
                    DraftSeat::Human { .. } => session.connected_seats.get_or(i as u8, true),
                    DraftSeat::Bot { .. } => true,
                },
                has_submitted_deck: player_id_for_seat
                    .map(|pid| session.submitted_decks.contains_key(&pid))
                    .unwrap_or(false),
                pick_status,
                // A pick-and-pass PACK counter, and 0 for a shared stack by
                // construction: no seat holds a `current_pack` under
                // `PackDistribution::SharedStackPiles`. Per-seat Winston status
                // is carried by `pick_status` and `shared_stack.active_seat`,
                // never by this.
                active_pack_count: active_pack_count(session, i as u8),
                drafted_card_count: session.pools[i].len(),
                face_up_draft_cards: face_up_draft_cards(distribution, &session.pools[i]),
            }
        })
        .collect();

    // Compute standings from match records
    let standings = compute_standings(session);

    // Compute pairings for the current round
    let pairings = compute_pairing_views(session);

    let submission = match session.seats.get(idx) {
        Some(DraftSeat::Human { player_id, .. }) => session.submitted_decks.get(player_id),
        Some(DraftSeat::Bot { .. }) | None => None,
    };

    DraftPlayerView {
        flow: session.config.flow,
        fifo: fifo_player_view(session, seat_index),
        status: session.status,
        kind: session.kind,
        source: source_view_for_player(session, seat_index),
        launch_capability: session.kind.procedure().launch_capability(),
        distribution,
        commanders_required: session.kind.procedure().commanders_required,
        current_pack_number: session.current_pack_number,
        pick_number: session.pick_number,
        pass_direction: session.pass_direction,
        current_pack,
        required_pick_count: if session.config.flow == DraftFlow::FifoAsync && !is_drafting {
            0
        } else {
            required_pick_count(session, seat_index)
        },
        pick_selection_mode: session.kind.procedure().pick_selection_mode,
        pool,
        submitted_companion: submission.and_then(|deck| deck.companion.clone()),
        submitted_main_deck: submission.map(|deck| deck.main_deck.clone()),
        submitted_main_printings: submission.and_then(|deck| deck.main_printings.clone()),
        draft_effects,
        pool_groups,
        sealed_packs,
        seats,
        cards_per_pack: visible_pack_size(session, Some(seat_index)),
        pack_sizes: if private_chaos_sizes(session) {
            Vec::new()
        } else {
            session.pack_size_sequence()
        },
        pack_set_codes: visible_pack_set_codes(session),
        pack_pick_steps: if private_chaos_sizes(session) {
            Vec::new()
        } else {
            session.pack_pick_step_sequence()
        },
        pick_steps_per_pack: session
            .kind
            .procedure()
            .pick_steps_per_pack(visible_pack_size(session, Some(seat_index))),
        pack_count: session.config.pack_count,
        min_deck_size: session.config.min_deck_size,
        addable_cards: session.config.addable_cards.display_names(),
        // CR 903.13e: read from the latch, never re-derived here.
        grantable_commander_fillers: if visible_chaos_concessions(session) {
            session_concessions(session).fillers
        } else {
            Vec::new()
        },
        // CR 903.13f(3): the same latch, published for the engine's partner
        // query. Owned strings because the view is owned.
        draft_set_codes: if visible_chaos_concessions(session) {
            concession_set_codes(session)
                .into_iter()
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        },
        timer_remaining_ms: None,
        standings,
        current_round: session.current_round,
        next_pairing_round: session.next_pairing_round(),
        tournament_format: session.config.tournament_format,
        pod_policy: session.config.pod_policy,
        pick_clock: match distribution {
            PackDistribution::AllAtOnce => Some(PickClockClassification::Inapplicable),
            PackDistribution::PickAndPass | PackDistribution::SharedStackPiles { .. } => {
                match session.config.flow {
                    DraftFlow::FifoAsync => {
                        Some(PickClockClassification::from_distribution_and_policy(
                            distribution,
                            session.config.clock_policy.pick,
                        ))
                    }
                    DraftFlow::LegacyBarrier => None,
                }
            }
        },
        post_draft_play: session.kind.procedure().post_draft_play,
        deck_submission_open: session.deck_submission_open(),
        pairings,
        match_config: session.kind.match_config(),
        shared_stack: shared_stack_view_for(session, is_drafting, Some(seat_index)),
        play_first_chooser: play_first_chooser(session),
        draft_log: draft_log_for_player(session, seat_index),
    }
}

/// Engine-authoritative visibility for `DraftPlayerView::draft_log`.
///
/// Exhaustive over [`DraftLaunchCapability`] and [`DraftStatus`] so any new
/// capability or status requires an explicit information-hiding decision.
/// Procedures with `CommanderMultiplayer` reach `DraftStatus::Complete` before
/// the multiplayer Commander game begins, so opponents' picks stay hidden
/// (`OwnSeatOnly`) instead of leaking before play.
fn draft_log_visibility(session: &DraftSession) -> DraftLogVisibility {
    if session.seats.len() <= 1 {
        return DraftLogVisibility::AllSeats;
    }
    match session.kind.procedure().launch_capability() {
        DraftLaunchCapability::CommanderMultiplayer => DraftLogVisibility::OwnSeatOnly,
        DraftLaunchCapability::None => match session.status {
            DraftStatus::Complete => DraftLogVisibility::AllSeats,
            DraftStatus::Lobby
            | DraftStatus::Drafting
            | DraftStatus::Review
            | DraftStatus::Paused
            | DraftStatus::Deckbuilding
            | DraftStatus::Pairing
            | DraftStatus::MatchInProgress
            | DraftStatus::RoundComplete
            | DraftStatus::Abandoned => DraftLogVisibility::OwnSeatUntilComplete,
        },
    }
}

fn project_seat_draft_log(seat_index: u8, entries: &[DraftPickLogEntry]) -> SeatDraftLogView {
    let mut packs: Vec<DraftLogPackGroupView> = Vec::new();
    for entry in entries {
        let pack_cards = entry
            .pack_instance_ids
            .iter()
            .map(|instance_id| DraftLogPackCardView {
                instance_id: instance_id.clone(),
                picked: entry.picked_instance_ids.iter().any(|id| id == instance_id),
            })
            .collect();
        let pick_view = DraftLogPickView {
            pack_number: entry.pack_number,
            pick_number: entry.pick_number,
            pack_cards,
            picked_instance_ids: entry.picked_instance_ids.clone(),
        };
        if let Some(group) = packs
            .iter_mut()
            .find(|group| group.pack_number == entry.pack_number)
        {
            group.picks.push(pick_view);
        } else {
            packs.push(DraftLogPackGroupView {
                pack_number: entry.pack_number,
                picks: vec![pick_view],
            });
        }
    }
    SeatDraftLogView { seat_index, packs }
}

fn draft_log_for_player(session: &DraftSession, seat_index: u8) -> Option<DraftLogView> {
    if session.pick_log.is_empty() {
        return None;
    }

    let visibility = draft_log_visibility(session);
    let seats: Vec<SeatDraftLogView> = match visibility {
        DraftLogVisibility::AllSeats => session
            .pick_log
            .iter()
            .enumerate()
            .take(session.seats.len())
            .filter(|(_, picks)| !picks.is_empty())
            .filter_map(|(idx, picks)| {
                u8::try_from(idx)
                    .ok()
                    .map(|idx| project_seat_draft_log(idx, picks))
            })
            .collect(),
        DraftLogVisibility::OwnSeatUntilComplete | DraftLogVisibility::OwnSeatOnly => session
            .pick_log
            .get(usize::from(seat_index))
            .filter(|picks| !picks.is_empty())
            .map(|picks| vec![project_seat_draft_log(seat_index, picks)])
            .unwrap_or_default(),
    };

    if seats.is_empty() {
        return None;
    }

    let referenced_ids: HashSet<&str> = seats
        .iter()
        .flat_map(|seat| seat.packs.iter())
        .flat_map(|group| group.picks.iter())
        .flat_map(|pick| {
            pick.pack_cards
                .iter()
                .map(|card| card.instance_id.as_str())
                .chain(pick.picked_instance_ids.iter().map(String::as_str))
        })
        .collect();

    let mut cards: BTreeMap<String, DraftCardInstance> = BTreeMap::new();
    let all_session_cards = session
        .pools
        .iter()
        .flatten()
        .chain(
            session
                .current_pack
                .iter()
                .flatten()
                .flat_map(|pack| pack.0.iter()),
        )
        .chain(
            session
                .packs_by_seat
                .iter()
                .flatten()
                .flat_map(|pack| pack.0.iter()),
        )
        .chain(
            session
                .fifo
                .as_ref()
                .into_iter()
                .flat_map(|fifo| fifo.seats.iter())
                .flat_map(|seat| seat.queue.iter())
                .flat_map(|queued| queued.pack.0.iter()),
        )
        .chain(session.removed_pick_log_cards.iter())
        .chain(
            session
                .fifo
                .as_ref()
                .into_iter()
                .flat_map(|fifo| fifo.cards.values().map(|prov| &prov.card)),
        );

    for card in all_session_cards {
        if referenced_ids.contains(card.instance_id.as_str())
            && !cards.contains_key(&card.instance_id)
        {
            cards.insert(card.instance_id.clone(), card.clone());
            if cards.len() == referenced_ids.len() {
                break;
            }
        }
    }

    Some(DraftLogView {
        visibility,
        seats,
        cards,
    })
}

fn face_up_draft_cards(
    distribution: PackDistribution,
    pool: &[DraftCardInstance],
) -> Vec<DraftCardInstance> {
    match distribution {
        PackDistribution::AllAtOnce | PackDistribution::SharedStackPiles { .. } => Vec::new(),
        PackDistribution::PickAndPass => pool
            .iter()
            .filter(|card| card.draft_effect.is_some())
            .cloned()
            .collect(),
    }
}

const COLOR_GROUP_ORDER: [DraftPoolGroupKind; 7] = [
    DraftPoolGroupKind::White,
    DraftPoolGroupKind::Blue,
    DraftPoolGroupKind::Black,
    DraftPoolGroupKind::Red,
    DraftPoolGroupKind::Green,
    DraftPoolGroupKind::Multicolor,
    DraftPoolGroupKind::Colorless,
];

const TYPE_GROUP_ORDER: [DraftPoolGroupKind; 8] = [
    DraftPoolGroupKind::Creature,
    DraftPoolGroupKind::Instant,
    DraftPoolGroupKind::Sorcery,
    DraftPoolGroupKind::Enchantment,
    DraftPoolGroupKind::Artifact,
    DraftPoolGroupKind::Planeswalker,
    DraftPoolGroupKind::Land,
    DraftPoolGroupKind::Other,
];

const RARITY_GROUP_ORDER: [DraftPoolGroupKind; 5] = [
    DraftPoolGroupKind::Mythic,
    DraftPoolGroupKind::Rare,
    DraftPoolGroupKind::Uncommon,
    DraftPoolGroupKind::Common,
    DraftPoolGroupKind::RarityOther,
];

const RARITY_CAPABILITY_ORDER: [DraftRarityGroupKind; 5] = [
    DraftRarityGroupKind::Mythic,
    DraftRarityGroupKind::Rare,
    DraftRarityGroupKind::Uncommon,
    DraftRarityGroupKind::Common,
    DraftRarityGroupKind::RarityOther,
];

const CMC_GROUP_ORDER: [DraftPoolGroupKind; 7] = [
    DraftPoolGroupKind::ManaValue0,
    DraftPoolGroupKind::ManaValue1,
    DraftPoolGroupKind::ManaValue2,
    DraftPoolGroupKind::ManaValue3,
    DraftPoolGroupKind::ManaValue4,
    DraftPoolGroupKind::ManaValue5,
    DraftPoolGroupKind::ManaValue6Plus,
];

fn groups_for(
    pool: &[DraftCardInstance],
    order: &[DraftPoolGroupKind],
    classify: fn(&DraftCardInstance) -> DraftPoolGroupKind,
    sort_by_cmc: bool,
    same_entry: fn(&DraftCardInstance, &DraftCardInstance) -> bool,
) -> Vec<DraftPoolGroup> {
    order
        .iter()
        .filter_map(|kind| {
            let cards: Vec<_> = pool
                .iter()
                .filter(|card| classify(card) == *kind)
                .cloned()
                .collect();
            let total = cards.len();
            (!cards.is_empty()).then(|| DraftPoolGroup {
                kind: *kind,
                total,
                cards: sorted_entries(cards, sort_by_cmc, same_entry),
            })
        })
        .collect()
}

fn source_order_groups_for(
    pool: &[DraftCardInstance],
    order: &[DraftPoolGroupKind],
    classify: fn(&DraftCardInstance) -> DraftPoolGroupKind,
) -> Vec<DraftPoolGroup> {
    order
        .iter()
        .filter_map(|kind| {
            let cards: Vec<_> = pool
                .iter()
                .filter(|card| classify(card) == *kind)
                .cloned()
                .collect();
            let total = cards.len();
            (!cards.is_empty()).then(|| DraftPoolGroup {
                kind: *kind,
                total,
                cards: source_order_entries(cards),
            })
        })
        .collect()
}

fn source_order_entries(cards: Vec<DraftCardInstance>) -> Vec<DraftPoolEntry> {
    let mut entries: Vec<DraftPoolEntry> = Vec::new();
    for card in cards {
        if let Some(entry) = entries
            .last_mut()
            .filter(|entry| entry.card.name == card.name)
        {
            entry.count += 1;
            entry.instance_ids.push(card.instance_id.clone());
        } else {
            let instance_ids = vec![card.instance_id.clone()];
            entries.push(DraftPoolEntry {
                card,
                count: 1,
                instance_ids,
            });
        }
    }
    entries
}

fn set_pack_in_rarity_order(pack: &[DraftCardInstance]) -> Vec<DraftCardInstance> {
    RARITY_GROUP_ORDER
        .iter()
        .flat_map(|kind| {
            pack.iter()
                .filter(move |card| rarity_group(card) == *kind)
                .cloned()
        })
        .collect()
}

fn same_card_name(left: &DraftCardInstance, right: &DraftCardInstance) -> bool {
    left.name == right.name
}

fn same_card_printing(left: &DraftCardInstance, right: &DraftCardInstance) -> bool {
    left.printing == right.printing
        && left.set_code == right.set_code
        && left.collector_number == right.collector_number
}

fn sorted_entries(
    mut cards: Vec<DraftCardInstance>,
    sort_by_cmc: bool,
    same_entry: fn(&DraftCardInstance, &DraftCardInstance) -> bool,
) -> Vec<DraftPoolEntry> {
    cards.sort_by(|left, right| {
        if sort_by_cmc {
            left.cmc
                .cmp(&right.cmc)
                .then_with(|| left.name.cmp(&right.name))
        } else {
            left.name.cmp(&right.name)
        }
    });

    let mut entries: Vec<DraftPoolEntry> = Vec::new();
    for card in cards {
        if let Some(entry) = entries
            .iter_mut()
            .rev()
            .take_while(|entry| same_card_name(&entry.card, &card))
            .find(|entry| same_entry(&entry.card, &card))
        {
            entry.count += 1;
            entry.instance_ids.push(card.instance_id.clone());
        } else {
            let instance_ids = vec![card.instance_id.clone()];
            entries.push(DraftPoolEntry {
                card,
                count: 1,
                instance_ids,
            });
        }
    }
    entries
}

fn color_group(card: &DraftCardInstance) -> DraftPoolGroupKind {
    match card.colors.as_slice() {
        [] => DraftPoolGroupKind::Colorless,
        [_color, _second, ..] => DraftPoolGroupKind::Multicolor,
        [color] => match color.as_str() {
            "W" => DraftPoolGroupKind::White,
            "U" => DraftPoolGroupKind::Blue,
            "B" => DraftPoolGroupKind::Black,
            "R" => DraftPoolGroupKind::Red,
            "G" => DraftPoolGroupKind::Green,
            _ => DraftPoolGroupKind::Colorless,
        },
    }
}

/// EVERY color bucket `card` belongs to, in `COLOR_GROUP_ORDER` — CR 105.2:
/// "an object can be one or more of the five colors", so a white-blue card is
/// a member of White AND Blue AND (CR 105.2b) Multicolor; a colorless card is
/// a member of Colorless (CR 105.2c). This is the FILTERING membership; the
/// exclusive `color_group` stays the sorted display's one-bucket-per-card
/// shape (a multicolor card sorts under Multicolor alone).
fn color_memberships(card: &DraftCardInstance) -> Vec<DraftPoolGroupKind> {
    if card.colors.is_empty() {
        return vec![DraftPoolGroupKind::Colorless];
    }
    let mut memberships: Vec<DraftPoolGroupKind> = [
        (DraftPoolGroupKind::White, "W"),
        (DraftPoolGroupKind::Blue, "U"),
        (DraftPoolGroupKind::Black, "B"),
        (DraftPoolGroupKind::Red, "R"),
        (DraftPoolGroupKind::Green, "G"),
    ]
    .into_iter()
    .filter(|(_, symbol)| card.colors.iter().any(|color| color == symbol))
    .map(|(kind, _)| kind)
    .collect();
    if card.colors.len() >= 2 {
        memberships.push(DraftPoolGroupKind::Multicolor);
    }
    if memberships.is_empty() {
        // Colors outside WUBRG cannot occur in real data; classify totally
        // rather than silently dropping the card from the axis.
        memberships.push(DraftPoolGroupKind::Colorless);
    }
    memberships
}

/// Every color bucket ANY pool member belongs to, in `COLOR_GROUP_ORDER` —
/// the engine-owned option list a color-filter control offers. A pool of
/// white-blue cards offers White, Blue AND Multicolor chips even though its
/// sorted display has only a Multicolor group.
fn color_filter_options(pool: &[DraftCardInstance]) -> Vec<DraftPoolGroupKind> {
    let mut present: Vec<DraftPoolGroupKind> = Vec::new();
    for card in pool {
        for kind in color_memberships(card) {
            if !present.contains(&kind) {
                present.push(kind);
            }
        }
    }
    COLOR_GROUP_ORDER
        .iter()
        .copied()
        .filter(|kind| present.contains(kind))
        .collect()
}

/// Every rarity bucket any pool member belongs to, in `RARITY_GROUP_ORDER` —
/// the engine-owned option list a rarity-filter control offers. Rarity is
/// single-valued per printing, so this equals the non-empty `rarity_groups`
/// kinds; carried here so a legacy view's controls can be rebuilt from the
/// pool alone.
fn rarity_filter_options(pool: &[DraftCardInstance]) -> Vec<DraftPoolGroupKind> {
    RARITY_GROUP_ORDER
        .iter()
        .copied()
        .filter(|kind| pool.iter().any(|card| rarity_group(card) == *kind))
        .collect()
}

/// The complete engine-owned option lists for a limited-pool filter control,
/// computable from the pool instances alone. The stateless path a display
/// uses when its delivered view predates the option fields (review round 5:
/// legacy controls must come from the engine, not from the lossy exclusive
/// presentation buckets, and never be reconstructed in the display layer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolFilterOptions {
    pub types: Vec<DraftPoolGroupKind>,
    pub colors: Vec<DraftPoolGroupKind>,
    pub rarities: Vec<DraftPoolGroupKind>,
}

pub fn pool_filter_options(pool: &[DraftCardInstance]) -> PoolFilterOptions {
    PoolFilterOptions {
        types: type_filter_options(pool),
        colors: color_filter_options(pool),
        rarities: rarity_filter_options(pool),
    }
}

/// The EXCLUSIVE presentation bucket for the sorted pool display — a card
/// appears in exactly one group, so the priority chain picks its most salient
/// type. Filtering must NOT use this: see [`type_memberships`].
fn type_group(card: &DraftCardInstance) -> DraftPoolGroupKind {
    *type_memberships(card)
        .first()
        .expect("type membership is total — the Other bucket catches the rest")
}

/// EVERY type bucket `card` belongs to, in `TYPE_GROUP_ORDER` — CR 205.2b:
/// an object with more than one card type "satisfies the criteria for any
/// effect that applies to any of their card types", so an Artifact Creature
/// is a member of BOTH the Artifact and the Creature bucket. This is the FILTERING membership
/// (review round 4: the exclusive bucket silently excluded multi-type cards
/// from every non-primary type selection); the exclusive presentation bucket
/// is its first element, keeping the two views of the same card consistent
/// by construction.
fn type_memberships(card: &DraftCardInstance) -> Vec<DraftPoolGroupKind> {
    let type_line = card.type_line.to_ascii_lowercase();
    let memberships: Vec<DraftPoolGroupKind> = [
        (DraftPoolGroupKind::Creature, "creature"),
        (DraftPoolGroupKind::Instant, "instant"),
        (DraftPoolGroupKind::Sorcery, "sorcery"),
        (DraftPoolGroupKind::Enchantment, "enchantment"),
        (DraftPoolGroupKind::Artifact, "artifact"),
        (DraftPoolGroupKind::Planeswalker, "planeswalker"),
        (DraftPoolGroupKind::Land, "land"),
    ]
    .into_iter()
    .filter(|(_, needle)| type_line.contains(needle))
    .map(|(kind, _)| kind)
    .collect();
    if memberships.is_empty() {
        vec![DraftPoolGroupKind::Other]
    } else {
        memberships
    }
}

/// Every type bucket ANY pool member belongs to, in `TYPE_GROUP_ORDER` — the
/// engine-owned option list a type-filter control offers. Distinct from the
/// exclusive `type_groups` axis: a pool of Artifact Creatures offers BOTH
/// chips even though its sorted display has only a Creature group.
fn type_filter_options(pool: &[DraftCardInstance]) -> Vec<DraftPoolGroupKind> {
    let mut present: Vec<DraftPoolGroupKind> = Vec::new();
    for card in pool {
        for kind in type_memberships(card) {
            if !present.contains(&kind) {
                present.push(kind);
            }
        }
    }
    TYPE_GROUP_ORDER
        .iter()
        .copied()
        .filter(|kind| present.contains(kind))
        .collect()
}

/// Buckets the instance's raw rarity string into the standard four, with
/// everything else ("special", "bonus", unknown) collected under `RarityOther`
/// rather than silently dropped from the axis.
fn rarity_group(card: &DraftCardInstance) -> DraftPoolGroupKind {
    match card.rarity.to_ascii_lowercase().as_str() {
        "mythic" => DraftPoolGroupKind::Mythic,
        "rare" => DraftPoolGroupKind::Rare,
        "uncommon" => DraftPoolGroupKind::Uncommon,
        "common" => DraftPoolGroupKind::Common,
        _ => DraftPoolGroupKind::RarityOther,
    }
}

fn mana_value_group(card: &DraftCardInstance) -> DraftPoolGroupKind {
    match card.cmc {
        0 => DraftPoolGroupKind::ManaValue0,
        1 => DraftPoolGroupKind::ManaValue1,
        2 => DraftPoolGroupKind::ManaValue2,
        3 => DraftPoolGroupKind::ManaValue3,
        4 => DraftPoolGroupKind::ManaValue4,
        5 => DraftPoolGroupKind::ManaValue5,
        _ => DraftPoolGroupKind::ManaValue6Plus,
    }
}

fn color_counts(pool: &[DraftCardInstance]) -> DraftPoolColorCounts {
    let mut counts = DraftPoolColorCounts::default();
    for card in pool {
        for color in &card.colors {
            match color.as_str() {
                "W" => counts.white += 1,
                "U" => counts.blue += 1,
                "B" => counts.black += 1,
                "R" => counts.red += 1,
                "G" => counts.green += 1,
                _ => {}
            }
        }
    }
    counts
}

fn compute_standings(session: &DraftSession) -> Vec<StandingEntry> {
    if session.pairings.is_empty() {
        return Vec::new();
    }

    let mut entries: Vec<StandingEntry> = session
        .seats
        .iter()
        .enumerate()
        .map(|(i, seat)| {
            let pid = match seat {
                DraftSeat::Human { player_id, .. } => *player_id,
                DraftSeat::Bot { .. } => PlayerId(i as u8),
            };
            let record = session.match_records.get(&pid);
            StandingEntry {
                seat_index: i as u8,
                display_name: match seat {
                    DraftSeat::Human { display_name, .. } => display_name.clone(),
                    DraftSeat::Bot { name } => name.clone(),
                },
                match_wins: record.map_or(0, |r| r.match_wins),
                match_losses: record.map_or(0, |r| r.match_losses),
                game_wins: record.map_or(0, |r| r.wins),
                game_losses: record.map_or(0, |r| r.losses),
            }
        })
        .collect();

    entries.sort_by_key(|e| std::cmp::Reverse(e.match_wins));
    entries
}

fn compute_pairing_views(session: &DraftSession) -> Vec<PairingView> {
    let current_round = session.current_round;
    if current_round == 0 {
        return Vec::new();
    }

    // Build a PlayerId -> (seat_index, name) lookup
    let player_seat_map: std::collections::HashMap<PlayerId, (u8, String)> = session
        .seats
        .iter()
        .enumerate()
        .map(|(i, seat)| {
            let (pid, name) = match seat {
                DraftSeat::Human {
                    player_id,
                    display_name,
                    ..
                } => (*player_id, display_name.clone()),
                DraftSeat::Bot { name } => (PlayerId(i as u8), name.clone()),
            };
            (pid, (i as u8, name))
        })
        .collect();

    session
        .pairings
        .iter()
        .filter(|p| p.round == current_round)
        .map(|p| {
            let (seat_a, name_a) = player_seat_map
                .get(&p.players[0])
                .cloned()
                .unwrap_or((0, "Unknown".to_string()));
            let (seat_b, name_b) = player_seat_map
                .get(&p.players[1])
                .cloned()
                .unwrap_or((0, "Unknown".to_string()));

            let winner_seat = p.result_winner(&session.match_records).and_then(|winner| {
                if winner == p.players[0] {
                    Some(seat_a)
                } else if winner == p.players[1] {
                    Some(seat_b)
                } else {
                    None
                }
            });

            PairingView {
                round: p.round,
                table: p.table,
                seat_a,
                name_a,
                seat_b,
                name_b,
                match_id: p.match_id.clone(),
                status: p.status,
                winner_seat,
                score_a: None,
                score_b: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_source::FixturePackSource;
    use crate::session;

    use engine::types::player::PlayerId;

    // CR 903.13e: every set the rule names, contained in one draft, concedes
    // its fillers; the view's cap holds them all, so no guest refuses a view a
    // host can build.
    #[test]
    fn every_conceded_filler_fits_the_view_cap() {
        let conceded =
            engine::game::deck_validation::draft_set_concessions_for(["CMR", "CMM", "CLB"]);
        assert!(!conceded.fillers.is_empty());
        assert!(conceded.fillers.len() <= MAX_VIEW_GRANTABLE_COMMANDER_FILLERS);
    }

    fn test_session(pod_size: u8) -> (DraftSession, FixturePackSource) {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        let s = DraftSession::new(config, seats, "TEST-001".to_string());
        (s, source)
    }

    fn start_and_pick(session: &mut DraftSession, source: &FixturePackSource) {
        session::apply(session, DraftAction::StartDraft, Some(source)).unwrap();
        // Make a pick for seat 0 so they have something in their pool
        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();
    }

    fn draft_card(name: &str, colors: &[&str], cmc: u8, type_line: &str) -> DraftCardInstance {
        DraftCardInstance {
            instance_id: name.to_string(),
            name: name.to_string(),
            set_code: "TST".to_string(),
            collector_number: "1".to_string(),
            printing: None,
            rarity: "common".to_string(),
            colors: colors.iter().map(ToString::to_string).collect(),
            cmc,
            type_line: type_line.to_string(),
            land_kind: None,
            draft_effect: None,
        }
    }

    #[test]
    fn view_contains_viewers_current_pack() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        let actual_pack = session.current_pack[0].as_ref().unwrap().0.clone();

        let view = filter_for_player(&session, 0);
        let pack = view.current_pack.unwrap();
        assert_eq!(pack.len(), 14);
        assert_eq!(session.current_pack[0].as_ref().unwrap().0, actual_pack);
        assert!(actual_pack.iter().all(|card| pack
            .iter()
            .any(|projected| projected.instance_id == card.instance_id)));
    }

    #[test]
    fn view_contains_viewers_pool() {
        let (mut session, source) = test_session(8);
        start_and_pick(&mut session, &source);

        let view = filter_for_player(&session, 0);
        assert_eq!(view.pool.len(), 1);
        assert_eq!(view.pool[0].instance_id, session.pools[0][0].instance_id);
    }

    #[test]
    fn view_exposes_other_players_face_up_draft_cards_without_their_pool() {
        let (mut session, source) = test_session(2);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let face_up = DraftCardInstance {
            instance_id: "cogwork-1".to_string(),
            name: "Cogwork Librarian".to_string(),
            set_code: "CNS".to_string(),
            collector_number: "58".to_string(),
            printing: None,
            rarity: "common".to_string(),
            colors: Vec::new(),
            cmc: 4,
            type_line: "Artifact Creature — Construct".to_string(),
            land_kind: None,
            draft_effect: Some(engine::types::card::DraftEffect::AdditionalPick),
        };
        let hidden = draft_card("Hidden Pool Card", &[], 2, "Creature");
        session.pools[1] = vec![face_up.clone(), hidden.clone()];

        let view = filter_for_player(&session, 0);

        assert_eq!(view.seats[1].face_up_draft_cards, vec![face_up]);
        assert!(view.draft_effects.is_empty());
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains(&hidden.instance_id));
    }

    #[test]
    fn cogwork_librarian_is_public_after_a_pick_but_private_in_sealed() {
        use crate::pack_source::PackSource;
        use engine::types::card::DraftEffect;
        use engine::types::card_printing::CardPrinting;

        struct ConspiracyPack;

        impl PackSource for ConspiracyPack {
            fn generate_pack(&self, _: &mut dyn rand::RngCore, seat: u8, pack: u8) -> DraftPack {
                let mut card =
                    draft_card("Cogwork Librarian", &[], 4, "Artifact Creature — Construct");
                card.instance_id = format!("cns-58-{seat}-{pack}");
                card.set_code = "CNS".into();
                card.collector_number = "58".into();
                card.rarity = "common".into();
                card.draft_effect = Some(DraftEffect::AdditionalPick);
                card.printing = Some(CardPrinting {
                    finish: Some(serde_json::json!({"foil":"standard"})),
                    ..CardPrinting::owner("CNS", "58")
                });
                DraftPack(vec![card])
            }
        }

        for kind in [DraftKind::Sealed, DraftKind::Premier] {
            let (mut session, _) = test_session(2);
            session.kind = kind;
            session.set_code = "CNS".into();
            session.config.kind = kind;
            session.config.set_code = "CNS".into();
            session.config.source = DraftSource::single_set("CNS");
            session.config.pack_count = kind.procedure().packs_per_player;
            session.config.cards_per_pack = 1;
            session::apply(&mut session, DraftAction::StartDraft, Some(&ConspiracyPack)).unwrap();
            if kind == DraftKind::Premier {
                session::apply(
                    &mut session,
                    DraftAction::Pick {
                        seat: 1,
                        card_instance_ids: vec!["cns-58-1-0".into()],
                    },
                    None,
                )
                .unwrap();
            } else {
                assert_eq!(session.status, DraftStatus::Deckbuilding);
            }

            let owner = filter_for_player(&session, 1);
            let opened = owner
                .pool
                .iter()
                .find(|card| card.instance_id == "cns-58-1-0")
                .unwrap();
            let printing = opened.printing.as_ref().unwrap();
            assert_eq!(printing.set_code, "CNS");
            assert_eq!(printing.collector_number, "58");
            assert_eq!(
                printing.finish,
                Some(serde_json::json!({"foil":"standard"}))
            );

            let opponent = filter_for_player(&session, 0);
            let spectator = filter_for_spectator(&session, SpectatorVisibility::Public);
            for seats in [&owner.seats, &opponent.seats, &spectator.seats] {
                if kind == DraftKind::Sealed {
                    assert!(seats.iter().all(|seat| seat.face_up_draft_cards.is_empty()));
                } else {
                    assert_eq!(
                        seats[1].face_up_draft_cards.as_slice(),
                        std::slice::from_ref(opened)
                    );
                }
            }
        }
    }

    #[test]
    fn sealed_view_preserves_the_viewers_pack_boundaries() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        let sealed_packs = view
            .sealed_packs
            .expect("sealed view includes opening packs");

        assert_eq!(sealed_packs.len(), 6);
        assert!(sealed_packs.iter().all(|pack| pack.len() == 14));
        assert_eq!(sealed_packs.concat(), view.pool);
    }

    #[test]
    fn sealed_review_distinguishes_retro_and_ordinary_printings_in_both_orders() {
        use engine::types::card_printing::CardPrinting;

        let (mut session, _) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.set_code = "DMR".into();
        session.config.kind = session.kind;
        session.config.set_code = session.set_code.clone();
        session.config.source = DraftSource::single_set("DMR");
        session.config.pack_count = DraftKind::Sealed.procedure().packs_per_player;
        session.status = DraftStatus::Deckbuilding;
        let mut ordinary = draft_card("Tormod's Crypt", &[], 0, "Artifact");
        ordinary.instance_id = "dmr-388-ordinary".into();
        ordinary.set_code = "DMR".into();
        ordinary.collector_number = "388".into();
        ordinary.printing = Some(CardPrinting::owner("DMR", "388"));

        let mut foil = ordinary.clone();
        foil.instance_id = "dmr-388-retro".into();
        foil.printing.as_mut().unwrap().finish = Some(serde_json::json!({"foil":"retro"}));

        for physical in [
            [ordinary.clone(), foil.clone()],
            [foil.clone(), ordinary.clone()],
        ] {
            session.pools[0] = physical.to_vec();
            let view = filter_for_player(&session, 0);
            let groups = &view.pool_groups.type_groups;
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].total, 2);
            let shown: Vec<_> = groups[0]
                .cards
                .iter()
                .map(|entry| (&entry.card, entry.count))
                .collect();
            assert_eq!(shown, [(&physical[0], 1), (&physical[1], 1)]);
        }
    }

    #[test]
    fn pool_groups_are_engine_ordered_and_deduplicated() {
        let pool = vec![
            draft_card("Adept", &["W"], 2, "Artifact Creature — Wizard"),
            draft_card("Adept", &["W"], 2, "Artifact Creature — Wizard"),
            draft_card("Bolt", &["R"], 1, "Instant"),
            draft_card("Charm", &["U", "R"], 3, "Sorcery"),
            draft_card("Field", &[], 0, "Land"),
        ];

        let groups = DraftPoolGroups::from_pool(&pool, &DraftSource::single_set("TST"));

        assert_eq!(
            groups
                .color_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            vec![
                DraftPoolGroupKind::White,
                DraftPoolGroupKind::Red,
                DraftPoolGroupKind::Multicolor,
                DraftPoolGroupKind::Colorless,
            ]
        );
        assert_eq!(groups.color_groups[0].cards[0].count, 2);
        assert_eq!(groups.color_groups[0].total, 2);
        assert_eq!(
            groups
                .type_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            vec![
                DraftPoolGroupKind::Creature,
                DraftPoolGroupKind::Instant,
                DraftPoolGroupKind::Sorcery,
                DraftPoolGroupKind::Land,
            ]
        );
        assert_eq!(groups.type_groups[0].cards[0].card.name, "Adept");
        assert_eq!(groups.type_groups[0].cards[0].count, 2);
        assert_eq!(groups.color_counts.white, 2);
        assert_eq!(groups.color_counts.red, 2);
    }

    #[test]
    fn rarity_groups_bucket_the_standard_four_and_collect_the_rest() {
        let mut mythic = draft_card("Dragon", &["R"], 6, "Creature — Dragon");
        mythic.rarity = "mythic".to_string();
        let mut rare = draft_card("Relic", &[], 2, "Artifact");
        rare.rarity = "Rare".to_string(); // case-insensitive bucketing
        let mut special = draft_card("Oddity", &["U"], 3, "Sorcery");
        special.rarity = "special".to_string();
        let common_a = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        let common_b = draft_card("Adept", &["W"], 2, "Creature — Wizard");

        let groups = DraftPoolGroups::from_pool(
            &[mythic, rare, special, common_a, common_b],
            &DraftSource::single_set("TST"),
        );

        assert_eq!(
            groups
                .rarity_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            vec![
                DraftPoolGroupKind::Mythic,
                DraftPoolGroupKind::Rare,
                DraftPoolGroupKind::Common,
                DraftPoolGroupKind::RarityOther,
            ],
            "engine order, empty buckets omitted, non-standard rarities collected"
        );
        assert_eq!(groups.rarity_groups[2].cards[0].count, 2);
        assert_eq!(groups.rarity_groups[2].total, 2);
    }

    #[test]
    fn set_and_cube_workspace_capabilities_are_source_owned() {
        let mut adept_first = draft_card("Adept", &["W"], 2, "Artifact Creature — Wizard");
        adept_first.instance_id = "Adept-1".to_string();
        let bolt = draft_card("Bolt", &["R"], 1, "Instant");
        let mut adept_second = draft_card("Adept", &["W"], 2, "Artifact Creature — Wizard");
        adept_second.instance_id = "Adept-2".to_string();
        let mut relic = draft_card("Relic", &[], 2, "Artifact");
        relic.rarity = "rare".to_string();
        let mut dragon = draft_card("Dragon", &["R"], 6, "Creature — Dragon");
        dragon.rarity = "mythic".to_string();
        let mut charm = draft_card("Charm", &["U"], 3, "Instant");
        charm.rarity = "uncommon".to_string();
        let mut oddity = draft_card("Oddity", &["U"], 4, "Sorcery");
        oddity.rarity = "special".to_string();
        let field = draft_card("Field", &[], 0, "Land");
        let pack = vec![
            adept_first.clone(),
            relic.clone(),
            bolt.clone(),
            oddity.clone(),
            dragon.clone(),
            charm.clone(),
        ];
        let pool = vec![
            adept_first,
            bolt,
            adept_second,
            relic,
            dragon,
            charm,
            oddity,
            field,
        ];

        let (mut set_session, _) = test_session(1);
        set_session.current_pack[0] = Some(DraftPack(pack.clone()));
        set_session.pools[0] = pool.clone();
        let set_view = filter_for_player(&set_session, 0);

        assert_eq!(
            set_view
                .current_pack
                .as_ref()
                .unwrap()
                .iter()
                .map(|card| card.instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["Dragon", "Relic", "Charm", "Adept-1", "Bolt", "Oddity"]
        );
        assert_eq!(set_session.current_pack[0].as_ref().unwrap().0, pack);
        assert_eq!(
            set_view
                .pool_groups
                .workspace_capabilities
                .rarity_group_order,
            Some(RARITY_CAPABILITY_ORDER.to_vec())
        );
        assert_eq!(
            set_view
                .pool_groups
                .rarity_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            RARITY_GROUP_ORDER
        );
        let common = set_view
            .pool_groups
            .rarity_groups
            .iter()
            .find(|group| group.kind == DraftPoolGroupKind::Common)
            .unwrap();
        assert_eq!(
            common
                .cards
                .iter()
                .map(|entry| entry.card.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Adept", "Bolt", "Adept", "Field"]
        );
        assert_eq!(common.cards[0].instance_ids, vec!["Adept-1"]);
        assert_eq!(common.cards[2].instance_ids, vec!["Adept-2"]);
        assert_eq!(
            common
                .cards
                .iter()
                .flat_map(|entry| entry.instance_ids.iter().map(String::as_str))
                .collect::<Vec<_>>(),
            vec!["Adept-1", "Bolt", "Adept-2", "Field"]
        );
        assert_eq!(
            set_view
                .pool_groups
                .workspace_row_classification
                .creature_instance_ids,
            vec!["Adept-1", "Adept-2", "Dragon"]
        );
        assert_eq!(
            set_view
                .pool_groups
                .workspace_row_classification
                .noncreature_instance_ids,
            vec!["Bolt", "Relic", "Charm", "Oddity", "Field"]
        );

        let mut cube_session = set_session;
        cube_session.config.source = DraftSource::Cube {
            id: "cube-1".to_string(),
            name: "Test Cube".to_string(),
        };
        let cube_view = filter_for_player(&cube_session, 0);
        assert_eq!(cube_view.current_pack.unwrap(), pack);
        assert!(cube_view.pool_groups.rarity_groups.is_empty());
        assert_eq!(
            cube_view
                .pool_groups
                .workspace_capabilities
                .rarity_group_order,
            None
        );
        assert_eq!(
            cube_view.pool_groups.workspace_row_classification,
            set_view.pool_groups.workspace_row_classification
        );
    }

    /// Every copy of a listing ordered by each secondary key, inside one
    /// primary group (all the copies share a rarity, so grouping by rarity
    /// leaves a single group); name and instance id break ties.
    #[test]
    fn project_pool_listing_orders_a_group_by_each_secondary_key() {
        let mut adept = draft_card("Adept", &["W"], 7, "Artifact Creature — Wizard");
        adept.instance_id = "adept-2".to_string();
        let mut copy = adept.clone();
        copy.instance_id = "adept-1".to_string();
        let mut rare = adept.clone();
        rare.instance_id = "adept-rare".to_string();
        rare.rarity = "rare".to_string();
        let mut relic = draft_card("Relic", &[], 8, "Artifact");
        relic.rarity.clear();
        let mut alpha = draft_card("Alpha", &["W", "U"], 8, "Sorcery");
        alpha.rarity = "mythic".to_string();
        let mut pool = vec![
            adept,
            relic,
            alpha,
            rare,
            draft_card("Zenith", &["W"], 6, "Creature"),
            draft_card("Basin", &[], 0, "Land"),
            copy,
        ];
        // Same color, different rarities. Name and id alone put the rare
        // copy after both common copies.
        let by_rarity = project_pool_listing(
            &pool,
            &PoolListingRequest {
                distribution: None,
                grouping: PoolGroupingKey::Color,
                order: Some(PoolOrderKey::Rarity),
                filter: PoolFilter::default(),
            },
            None,
        );
        let white = by_rarity
            .groups
            .iter()
            .find(|group| group.kind == DraftPoolGroupKind::White)
            .unwrap();
        assert_eq!(
            white.instance_ids,
            ["adept-rare", "adept-1", "adept-2", "Zenith"]
        );

        for card in &mut pool {
            card.rarity = "cube".to_string();
        }
        let ordered = |order: PoolOrderKey| -> Vec<String> {
            let projection = project_pool_listing(
                &pool,
                &PoolListingRequest {
                    distribution: None,
                    grouping: PoolGroupingKey::Rarity,
                    order: Some(order),
                    filter: PoolFilter::default(),
                },
                None,
            );
            assert_eq!(projection.groups.len(), 1, "{order:?}");
            assert_eq!((projection.matching, projection.total), (7, 7));
            projection
                .groups
                .into_iter()
                .flat_map(|group| group.instance_ids)
                .collect()
        };

        for (key, expected) in [
            (
                PoolOrderKey::ManaValue,
                [
                    "Basin",
                    "Zenith",
                    "adept-1",
                    "adept-2",
                    "adept-rare",
                    "Alpha",
                    "Relic",
                ],
            ),
            (
                PoolOrderKey::Color,
                [
                    "adept-1",
                    "adept-2",
                    "adept-rare",
                    "Zenith",
                    "Alpha",
                    "Basin",
                    "Relic",
                ],
            ),
            (
                PoolOrderKey::Type,
                [
                    "adept-1",
                    "adept-2",
                    "adept-rare",
                    "Zenith",
                    "Alpha",
                    "Relic",
                    "Basin",
                ],
            ),
            (
                PoolOrderKey::Name,
                [
                    "adept-1",
                    "adept-2",
                    "adept-rare",
                    "Alpha",
                    "Basin",
                    "Relic",
                    "Zenith",
                ],
            ),
        ] {
            assert_eq!(ordered(key), expected, "{key:?}");
        }
    }

    /// The final order is the primary group first (engine group order), then
    /// the secondary key within each group: a combined order no display has
    /// to assemble.
    #[test]
    fn project_pool_listing_groups_first_then_orders_within_each_group() {
        let pool = [
            draft_card("Wall", &["W"], 4, "Creature"),
            draft_card("Bolt", &["R"], 1, "Instant"),
            draft_card("Angel", &["W"], 5, "Creature"),
            draft_card("Ponder", &["U"], 1, "Sorcery"),
            draft_card("Ogre", &["R"], 3, "Creature"),
            draft_card("Island", &[], 0, "Basic Land — Island"),
            draft_card("Seat of the Synod", &[], 0, "Artifact Land"),
        ];
        let projection = project_pool_listing(
            &pool,
            &PoolListingRequest {
                distribution: None,
                grouping: PoolGroupingKey::Type,
                order: Some(PoolOrderKey::Name),
                filter: PoolFilter::default(),
            },
            None,
        );
        let groups: Vec<(DraftPoolGroupKind, Vec<&str>)> = projection
            .groups
            .iter()
            .map(|group| {
                (
                    group.kind,
                    group.instance_ids.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                (DraftPoolGroupKind::Creature, vec!["Angel", "Ogre", "Wall"]),
                (DraftPoolGroupKind::Instant, vec!["Bolt"]),
                (DraftPoolGroupKind::Sorcery, vec!["Ponder"]),
                // The exclusive presentation bucket of an artifact land is Artifact.
                (DraftPoolGroupKind::Artifact, vec!["Seat of the Synod"]),
                (DraftPoolGroupKind::Land, vec!["Island"]),
            ]
        );
    }

    /// Without a secondary key each group keeps the order the pool groups
    /// publish, on every axis, so the boards and the lists agree.
    #[test]
    fn project_pool_listing_without_an_order_matches_the_published_group_order() {
        let mut pool = vec![
            draft_card("Wall", &["W"], 4, "Creature"),
            draft_card("Bolt", &["R"], 1, "Instant"),
            draft_card("Angel", &["W"], 5, "Creature"),
            draft_card("Ponder", &["U"], 1, "Sorcery"),
            draft_card("Ogre", &["R"], 3, "Creature"),
            draft_card("Bear", &["G"], 2, "Creature"),
            draft_card("Bear", &["G"], 2, "Creature"),
        ];
        pool[6].instance_id = "Bear-2".to_string();
        pool[1].rarity = "rare".to_string();
        pool[4].rarity = "mythic".to_string();
        let groups = DraftPoolGroups::from_pool(&pool, &DraftSource::single_set("TST"));
        assert_default_listing_order(&pool, &groups, None);
    }

    fn interleaved_printings_view(kind: DraftKind) -> DraftPlayerView {
        use engine::types::card_printing::CardPrinting;

        let (mut session, _) = test_session(2);
        session.kind = kind;
        session.config.kind = session.kind;
        session.status = DraftStatus::Deckbuilding;
        session.pools[0] = [("ELD", "59"), ("DOM", "60"), ("ELD", "59")]
            .into_iter()
            .enumerate()
            .map(|(index, (set, number))| {
                let mut card = draft_card("Opt", &["U"], 1, "Instant");
                card.instance_id = format!("{set}-{index}");
                card.set_code = set.into();
                card.collector_number = number.into();
                card.printing = Some(CardPrinting::owner(set, number));
                card
            })
            .collect();
        filter_for_player(&session, 0)
    }

    #[test]
    fn pick_and_pass_listing_matches_published_groups_for_interleaved_printings() {
        let view = interleaved_printings_view(DraftKind::Premier);
        assert_eq!(
            view.pool_groups.type_groups[0].cards[0].instance_ids,
            ["ELD-0", "DOM-1", "ELD-2"]
        );
        assert_default_listing_order(&view.pool, &view.pool_groups, Some(view.distribution));
    }

    #[test]
    fn sealed_listing_matches_published_groups_for_interleaved_printings() {
        let view = interleaved_printings_view(DraftKind::Sealed);
        assert_eq!(
            view.pool_groups.type_groups[0].cards[0].instance_ids,
            ["ELD-0", "ELD-2"]
        );
        assert_default_listing_order(&view.pool, &view.pool_groups, Some(view.distribution));
    }

    fn assert_default_listing_order(
        pool: &[DraftCardInstance],
        groups: &DraftPoolGroups,
        distribution: Option<PackDistribution>,
    ) {
        for (grouping, published) in [
            (PoolGroupingKey::Color, &groups.color_groups),
            (PoolGroupingKey::Type, &groups.type_groups),
            (PoolGroupingKey::ManaValue, &groups.cmc_groups),
            (PoolGroupingKey::Rarity, &groups.rarity_groups),
        ] {
            let projection = project_pool_listing(
                pool,
                &PoolListingRequest {
                    distribution,
                    grouping,
                    order: None,
                    filter: PoolFilter::default(),
                },
                None,
            );
            let expected: Vec<PoolListingGroup> = published
                .iter()
                .map(|group| PoolListingGroup {
                    kind: group.kind,
                    instance_ids: group
                        .cards
                        .iter()
                        .flat_map(|entry| entry.instance_ids.clone())
                        .collect(),
                })
                .collect();
            assert_eq!(projection.groups, expected, "{grouping:?}");
        }
    }

    /// The filter narrows the projection, which reports how many copies of
    /// the listing match and how many it holds.
    #[test]
    fn project_pool_listing_filters_and_counts_the_listing() {
        let pool = [
            draft_card("Oak Six", &["G"], 6, "Creature"),
            draft_card("Oak Seven", &["G"], 7, "Creature"),
            draft_card("Ash Eight", &["G", "W"], 8, "Artifact Creature"),
            draft_card("Oak Black", &["B"], 8, "Creature"),
        ];
        let projection = project_pool_listing(
            &pool,
            &serde_json::from_str(
                r#"{"grouping":"color","order":"name","filter":{"colors":["green"],"mana_value":{"min":7,"max":null}}}"#,
            )
            .unwrap(), None,
        );
        assert_eq!(
            projection,
            PoolListingProjection {
                groups: vec![
                    PoolListingGroup {
                        kind: DraftPoolGroupKind::Green,
                        instance_ids: vec!["Oak Seven".to_string()],
                    },
                    PoolListingGroup {
                        kind: DraftPoolGroupKind::Multicolor,
                        instance_ids: vec!["Ash Eight".to_string()],
                    },
                ],
                matching: 2,
                total: 4,
            }
        );
        // An unfiltered request on an empty listing is empty.
        let empty = project_pool_listing(
            &[],
            &serde_json::from_str(r#"{"grouping":"mana_value"}"#).unwrap(),
            None,
        );
        assert_eq!(empty, PoolListingProjection::default());
    }

    #[test]
    fn filter_pool_listing_combines_mana_value_bounds_with_other_axes() {
        let pool = [
            draft_card("Oak Six", &["G"], 6, "Creature"),
            draft_card("Oak Seven", &["G"], 7, "Creature"),
            draft_card("Oak Eight", &["G", "W"], 8, "Artifact Creature"),
            draft_card("Oak Black", &["B"], 8, "Creature"),
            draft_card("Oak Relic", &["G"], 8, "Artifact"),
            draft_card("Ash Eight", &["G"], 8, "Creature"),
            DraftCardInstance {
                rarity: "rare".to_string(),
                ..draft_card("Oak Rare", &["G"], 8, "Creature")
            },
        ];
        let mut filter: PoolFilter =
            serde_json::from_str(r#"{"mana_value":{"min":6,"max":7}}"#).unwrap();
        assert!(filter.is_active());
        assert_eq!(
            filter_pool_listing(&pool, &filter, None),
            ["Oak Six", "Oak Seven"]
        );

        filter.mana_value = Some(ManaValueRange { min: 7, max: None });
        filter.query = "OAK".to_string();
        filter.types = vec![DraftPoolGroupKind::Creature];
        filter.colors = vec![DraftPoolGroupKind::Green];
        filter.rarities = vec![DraftPoolGroupKind::Common];
        assert_eq!(
            filter_pool_listing(&pool, &filter, None),
            ["Oak Seven", "Oak Eight"]
        );

        let legacy_filter: PoolFilter = serde_json::from_str("{}").unwrap();
        assert!(!legacy_filter.is_active());
    }

    /// CR 207.1: a query searches the type line, and the rules text of every
    /// face, of the card a copy names.
    #[test]
    fn a_pool_query_searches_type_lines_and_rules_text() {
        let cards = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let pool = [
            draft_card("Llanowar Elves", &["G"], 1, "Creature — Elf Druid"),
            draft_card("Priest of Titania", &["G"], 2, "Creature — Elf Druid"),
            draft_card("Presence of Gond", &["G"], 3, "Enchantment — Aura"),
            draft_card("Justice Strike", &["R", "W"], 2, "Instant"),
            draft_card("Serra Angel", &["W"], 5, "Creature — Angel"),
            draft_card("Bonesplitter", &[], 1, "Artifact — Equipment"),
            draft_card("Wrath of God", &["W"], 4, "Sorcery"),
            draft_card("Fire", &["U", "R"], 4, "Instant"),
            draft_card("Unknown Custom Card", &[], 1, "Artifact"),
        ];
        let search = |query: &str, cards| {
            let filter = PoolFilter {
                query: query.to_string(),
                ..PoolFilter::default()
            };
            filter_pool_listing(&pool, &filter, cards)
        };

        // Justice Strike's "itself" is not an Elf.
        assert_eq!(
            search("Elf", Some(&cards)),
            ["Llanowar Elves", "Priest of Titania", "Presence of Gond"]
        );
        assert_eq!(search("equipment", Some(&cards)), ["Bonesplitter"]);
        assert_eq!(search("fly", Some(&cards)), ["Serra Angel"]);
        assert_eq!(search("destroy", Some(&cards)), ["Wrath of God"]);
        assert_eq!(
            search("{t}: add", Some(&cards)),
            ["Llanowar Elves", "Priest of Titania"]
        );
        // Only the Ice half of Fire // Ice draws.
        assert_eq!(search("draw a card", Some(&cards)), ["Fire"]);
        // A name still matches anywhere, and an unknown name still searches.
        assert_eq!(search("splitter", Some(&cards)), ["Bonesplitter"]);
        assert_eq!(search("custom", Some(&cards)), ["Unknown Custom Card"]);

        // Without a database, names and type lines are searched.
        assert_eq!(search("elf", None), ["Llanowar Elves", "Priest of Titania"]);
        assert!(search("fly", None).is_empty());

        let projection = project_pool_listing(
            &pool,
            &PoolListingRequest {
                distribution: None,
                grouping: PoolGroupingKey::Type,
                order: None,
                filter: PoolFilter {
                    query: "elf".to_string(),
                    types: vec![DraftPoolGroupKind::Creature],
                    ..PoolFilter::default()
                },
            },
            Some(&cards),
        );
        assert_eq!((projection.matching, projection.total), (2, pool.len()));

        // CR 712.8: Valki, God of Lies // Tibalt, Cosmic Impostor carries only
        // the front face's type line (`Legendary Creature — God`) in the pool,
        // and neither face's Oracle text contains "planeswalker". The committed
        // integration export stores Valki and Tibalt as separate records linked
        // by their shared Scryfall Oracle ID; searching "planeswalker" or
        // "tibalt" must still find the Valki pool copy through its back face.
        let mdfc_pool = [draft_card(
            "Valki, God of Lies",
            &["B"],
            2,
            "Legendary Creature — God",
        )];
        let search_mdfc = |query: &str, db: Option<&CardDatabase>| {
            filter_pool_listing(
                &mdfc_pool,
                &PoolFilter {
                    query: query.to_string(),
                    ..PoolFilter::default()
                },
                db,
            )
        };
        assert!(search_mdfc("planeswalker", None).is_empty());
        assert_eq!(
            search_mdfc("planeswalker", Some(&cards)),
            ["Valki, God of Lies"]
        );
        assert_eq!(search_mdfc("tibalt", Some(&cards)), ["Valki, God of Lies"]);
        assert!(search_mdfc("sorcery", Some(&cards)).is_empty());
    }

    /// CR 205.1 + CR 712.8a: a query reaches the supertypes on a card's other
    /// face. A Cube copy of Westvale Abbey carries only its front face's `Land`,
    /// and neither face's Oracle text says "legendary": only the type line of
    /// Ormendahl, Profane Prince (`Legendary Creature — Demon`) does.
    #[test]
    fn a_pool_query_searches_the_supertypes_of_the_other_face() {
        let cards = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let entries = crate::cube::parse_cube_list("1 Westvale Abbey").unwrap();
        let pool = crate::cube::cube_cards_from_entries(&entries, &cards).unwrap();
        let [abbey] = pool.as_slice() else {
            panic!("one listed card projects one pool copy");
        };
        assert_eq!(
            (abbey.name.as_str(), abbey.type_line.as_str()),
            ("Westvale Abbey", "Land")
        );
        let search = |query: &str, cards| {
            filter_pool_listing(
                &pool,
                &PoolFilter {
                    query: query.to_string(),
                    ..PoolFilter::default()
                },
                cards,
            )
        };
        assert_eq!(
            search("legendary", Some(&cards)),
            [abbey.instance_id.as_str()]
        );
        assert_eq!(search("demon", Some(&cards)), [abbey.instance_id.as_str()]);
        assert!(search("legendary", None).is_empty());
    }

    #[test]
    fn filter_pool_listing_is_the_single_filtering_authority() {
        let pool = vec![
            draft_card("Adept", &["W"], 2, "Creature — Wizard"),
            draft_card("Adept", &["W"], 2, "Creature — Wizard"),
            draft_card("Bolt", &["R"], 1, "Instant"),
            draft_card("Charm", &["U", "R"], 3, "Sorcery"),
        ];
        // Distinct instance ids for the duplicate copies.
        let mut pool = pool;
        pool[0].instance_id = "adept-1".to_string();
        pool[1].instance_id = "adept-2".to_string();
        pool[3].rarity = "rare".to_string();

        // Inactive filter: the whole listing, in order.
        assert_eq!(
            filter_pool_listing(&pool, &PoolFilter::default(), None),
            vec!["adept-1", "adept-2", "Bolt", "Charm"]
        );

        // One axis narrows and covers every duplicate copy.
        let creatures = PoolFilter {
            types: vec![DraftPoolGroupKind::Creature],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&pool, &creatures, None),
            vec!["adept-1", "adept-2"]
        );

        // OR within an axis, AND across axes.
        let across = PoolFilter {
            colors: vec![DraftPoolGroupKind::Red, DraftPoolGroupKind::Multicolor],
            rarities: vec![DraftPoolGroupKind::Rare],
            ..PoolFilter::default()
        };
        assert_eq!(filter_pool_listing(&pool, &across, None), vec!["Charm"]);

        // Case-insensitive name query on top of an axis.
        let query = PoolFilter {
            query: "aDePt".to_string(),
            types: vec![DraftPoolGroupKind::Creature],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&pool, &query, None),
            vec!["adept-1", "adept-2"]
        );

        // Classification is total: an instance added to the listing after the
        // wire groups were built still classifies (here: a common stray joins
        // the commons) — no membership lookup exists to go stale.
        let mut with_stray = pool.clone();
        with_stray.push(draft_card("Stray", &[], 1, "Instant"));
        let commons = PoolFilter {
            rarities: vec![DraftPoolGroupKind::Common],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&with_stray, &commons, None),
            vec!["adept-1", "adept-2", "Bolt", "Stray"]
        );
    }

    #[test]
    fn filter_pool_listing_keeps_each_same_name_copy_its_own_rarity() {
        // A reprint at a different rarity: the copies share a NAME but sit in
        // different rarity groups; each rarity selection keeps exactly ITS
        // copy (#7546 review — a name-keyed lookup hid the wrong card).
        let mut common = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        common.instance_id = "adept-common".to_string();
        let mut rare = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        rare.instance_id = "adept-rare".to_string();
        rare.rarity = "rare".to_string();
        let pool = vec![common, rare];

        let rare_only = PoolFilter {
            rarities: vec![DraftPoolGroupKind::Rare],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&pool, &rare_only, None),
            vec!["adept-rare"]
        );
        let common_only = PoolFilter {
            rarities: vec![DraftPoolGroupKind::Common],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&pool, &common_only, None),
            vec!["adept-common"]
        );
        // The shared axis still covers both copies.
        let creatures = PoolFilter {
            types: vec![DraftPoolGroupKind::Creature],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&pool, &creatures, None),
            vec!["adept-common", "adept-rare"]
        );
    }

    #[test]
    fn multi_type_cards_match_every_type_they_carry() {
        // CR 205.2a: card types are multi-valued. Review round 4: the
        // exclusive presentation bucket (Creature-first priority) must not be
        // the filtering membership — an Artifact Creature belongs to BOTH
        // selections, and the option list offers both chips.
        let artifact_creature = draft_card("Golem", &[], 3, "Artifact Creature — Golem");
        let enchantment_creature = draft_card("Nymph", &["G"], 2, "Enchantment Creature — Nymph");
        let artifact_land = draft_card("Tomb", &[], 0, "Artifact Land");
        let plain_instant = draft_card("Bolt", &["R"], 1, "Instant");
        let pool = vec![
            artifact_creature,
            enchantment_creature,
            artifact_land,
            plain_instant,
        ];

        let by = |kind: DraftPoolGroupKind| {
            filter_pool_listing(
                &pool,
                &PoolFilter {
                    types: vec![kind],
                    ..PoolFilter::default()
                },
                None,
            )
        };
        assert_eq!(
            by(DraftPoolGroupKind::Artifact),
            vec!["Golem", "Tomb"],
            "the Artifact selection reaches the Artifact Creature AND the Artifact Land"
        );
        assert_eq!(
            by(DraftPoolGroupKind::Creature),
            vec!["Golem", "Nymph"],
            "both multi-type creatures stay reachable through Creature"
        );
        assert_eq!(by(DraftPoolGroupKind::Enchantment), vec!["Nymph"]);
        assert_eq!(by(DraftPoolGroupKind::Land), vec!["Tomb"]);

        // The engine-owned option list offers every membership, in engine
        // order — while the exclusive presentation axis keeps one bucket per
        // card (the Artifact Land sorts under Artifact, not Land).
        let groups = DraftPoolGroups::from_pool(&pool, &DraftSource::single_set("TST"));
        assert_eq!(
            groups.type_filter_options,
            vec![
                DraftPoolGroupKind::Creature,
                DraftPoolGroupKind::Instant,
                DraftPoolGroupKind::Enchantment,
                DraftPoolGroupKind::Artifact,
                DraftPoolGroupKind::Land,
            ]
        );
        assert_eq!(
            groups
                .type_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            vec![
                DraftPoolGroupKind::Creature,
                DraftPoolGroupKind::Instant,
                DraftPoolGroupKind::Artifact,
            ],
            "the sorted display keeps its exclusive one-bucket-per-card shape"
        );
    }

    #[test]
    fn multi_color_cards_match_every_color_they_carry() {
        // CR 105.2 + CR 105.2b + CR 105.2c: a white-blue card IS white and IS
        // blue (and multicolored); a colorless card is colorless. The filter
        // membership must say so — the exclusive Multicolor display bucket is
        // a sorting shape, not the card's colors.
        let azorius = draft_card("Charm", &["W", "U"], 2, "Instant");
        let mono = draft_card("Pacifism", &["W"], 2, "Enchantment — Aura");
        let artifact = draft_card("Sphere", &[], 1, "Artifact");
        let pool = vec![azorius, mono, artifact];

        let by = |kind: DraftPoolGroupKind| {
            filter_pool_listing(
                &pool,
                &PoolFilter {
                    colors: vec![kind],
                    ..PoolFilter::default()
                },
                None,
            )
        };
        assert_eq!(
            by(DraftPoolGroupKind::White),
            vec!["Charm", "Pacifism"],
            "the White selection reaches the white-blue card too"
        );
        assert_eq!(by(DraftPoolGroupKind::Blue), vec!["Charm"]);
        assert_eq!(by(DraftPoolGroupKind::Multicolor), vec!["Charm"]);
        assert_eq!(by(DraftPoolGroupKind::Colorless), vec!["Sphere"]);

        // The option list offers every membership; the sorted display keeps
        // its exclusive shape (Charm sorts under Multicolor alone).
        let groups = DraftPoolGroups::from_pool(&pool, &DraftSource::single_set("TST"));
        assert_eq!(
            groups.color_filter_options,
            vec![
                DraftPoolGroupKind::White,
                DraftPoolGroupKind::Blue,
                DraftPoolGroupKind::Multicolor,
                DraftPoolGroupKind::Colorless,
            ]
        );
        assert_eq!(
            groups
                .color_groups
                .iter()
                .map(|group| group.kind)
                .collect::<Vec<_>>(),
            vec![
                DraftPoolGroupKind::White,
                DraftPoolGroupKind::Multicolor,
                DraftPoolGroupKind::Colorless,
            ]
        );
    }

    #[test]
    fn pool_filter_options_rebuild_every_membership_from_the_pool_alone() {
        // Review round 5: a legacy view's controls come from THIS stateless
        // path — the exclusive display buckets would hide the Artifact chip
        // of an Artifact Creature pool and the White/Blue chips of a
        // white-blue pool.
        let pool = vec![draft_card("Golem", &[], 3, "Artifact Creature — Golem"), {
            let mut charm = draft_card("Charm", &["W", "U"], 2, "Instant");
            charm.rarity = "rare".to_string();
            charm
        }];
        assert_eq!(
            pool_filter_options(&pool),
            PoolFilterOptions {
                types: vec![
                    DraftPoolGroupKind::Creature,
                    DraftPoolGroupKind::Instant,
                    DraftPoolGroupKind::Artifact,
                ],
                colors: vec![
                    DraftPoolGroupKind::White,
                    DraftPoolGroupKind::Blue,
                    DraftPoolGroupKind::Multicolor,
                    DraftPoolGroupKind::Colorless,
                ],
                rarities: vec![DraftPoolGroupKind::Rare, DraftPoolGroupKind::Common],
            }
        );
    }

    #[test]
    fn a_legacy_view_filters_every_collapsed_copy() {
        // Review round 3: a persisted/replayed v10 view collapses duplicates
        // into a `count: 2` entry whose wire shape carries no instance ids.
        // Filtering must not depend on that shape: both copies pass a
        // constrained axis, because each instance is classified here rather
        // than looked up in the legacy groups.
        let mut first = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        first.instance_id = "adept-1".to_string();
        let mut second = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        second.instance_id = "adept-2".to_string();
        let listing = vec![first, second];

        // The legacy groups deserialize (see the shape test below) but are
        // NOT an input to the filter — there is no path for them to drop a
        // copy.
        let creatures = PoolFilter {
            types: vec![DraftPoolGroupKind::Creature],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&listing, &creatures, None),
            vec!["adept-1", "adept-2"]
        );
        let commons = PoolFilter {
            rarities: vec![DraftPoolGroupKind::Common],
            ..PoolFilter::default()
        };
        assert_eq!(
            filter_pool_listing(&listing, &commons, None),
            vec!["adept-1", "adept-2"]
        );
    }

    #[test]
    fn pre_v11_pool_group_json_still_deserializes() {
        // A v10 wire shape: no `rarity_groups`, entries without `instance_ids`.
        let old = r#"{
            "color_groups": [],
            "type_groups": [{
                "kind": "creature",
                "total": 1,
                "cards": [{
                    "card": {
                        "instance_id": "a", "name": "Adept", "set_code": "TST",
                        "collector_number": "1", "rarity": "common",
                        "colors": ["W"], "cmc": 2, "type_line": "Creature"
                    },
                    "count": 1
                }]
            }],
            "cmc_groups": [],
            "color_counts": {"white": 1, "blue": 0, "black": 0, "red": 0, "green": 0}
        }"#;
        let groups: DraftPoolGroups = serde_json::from_str(old).expect("old shape deserializes");
        assert!(groups.rarity_groups.is_empty());
        assert!(groups.type_groups[0].cards[0].instance_ids.is_empty());
        assert_eq!(
            groups.workspace_capabilities,
            DraftWorkspaceCapabilities::default()
        );
        assert_eq!(
            groups.workspace_row_classification,
            DraftWorkspaceRowClassification::default()
        );
    }

    #[test]
    fn same_name_instances_keep_their_own_rarity_group() {
        // A reprint at a different rarity: same NAME, distinct instances. The
        // name-keyed collapse must not merge them across groups, and each
        // group's entry must carry ITS copies' instance ids (#7546 review).
        let mut common = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        common.instance_id = "adept-common".to_string();
        let mut rare = draft_card("Adept", &["W"], 2, "Creature — Wizard");
        rare.instance_id = "adept-rare".to_string();
        rare.rarity = "rare".to_string();

        let groups = DraftPoolGroups::from_pool(&[common, rare], &DraftSource::single_set("TST"));

        assert_eq!(
            groups
                .rarity_groups
                .iter()
                .map(|group| (group.kind, group.cards[0].instance_ids.clone()))
                .collect::<Vec<_>>(),
            vec![
                (DraftPoolGroupKind::Rare, vec!["adept-rare".to_string()]),
                (DraftPoolGroupKind::Common, vec!["adept-common".to_string()]),
            ],
            "each rarity group addresses exactly its own copy"
        );
        // The shared-classification axis still collapses both copies into one
        // entry — and that entry addresses BOTH instances.
        assert_eq!(
            groups.type_groups[0].cards[0].instance_ids,
            vec!["adept-common".to_string(), "adept-rare".to_string()]
        );
        assert_eq!(groups.type_groups[0].cards[0].count, 2);
        assert_eq!(
            groups.workspace_row_classification.creature_instance_ids,
            vec!["adept-common", "adept-rare"]
        );
        assert!(groups
            .workspace_row_classification
            .noncreature_instance_ids
            .is_empty());
    }

    #[test]
    fn the_player_view_publishes_the_shape_and_set_of_every_booster() {
        let (mut session, source) = test_session(2);
        session.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["AAA".to_string(), "BBB".to_string(), "AAA".to_string()],
            },
        };
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Pretend the table has moved on to the second booster.
        session.pack_sizes = vec![15, 14, 15];
        session.current_pack_number = 1;

        let view = filter_for_player(&session, 0);

        assert_eq!(view.pack_sizes, vec![15, 14, 15]);
        assert_eq!(
            view.pack_set_codes,
            vec!["AAA".to_string(), "BBB".to_string(), "AAA".to_string()]
        );
        // `cards_per_pack` tracks the booster in play, not a session-wide size.
        assert_eq!(view.cards_per_pack, 14);
    }

    #[test]
    fn chaos_source_views_publish_only_viewer_scoped_assignment_metadata() {
        let (mut session, source) = test_session(2);
        session.config.source = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["AAA".to_string(), "BBB".to_string()],
                assignments: vec![
                    vec!["AAA".to_string(), "BBB".to_string(), "AAA".to_string()],
                    vec!["BBB".to_string(), "AAA".to_string(), "BBB".to_string()],
                ],
            },
        };

        let lobby = filter_for_player(&session, 0);
        assert!(lobby.pack_set_codes.is_empty());
        assert!(matches!(
            lobby.source,
            DraftSourceView::Set {
                layout: SetLayoutView::Chaos {
                    current_pack_code: None,
                    completed_own_pack_codes: None,
                    actual_set_codes: None,
                    ..
                }
            }
        ));

        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        session.current_pack_number = 1;
        let player_zero = filter_for_player(&session, 0);
        let player_one = filter_for_player(&session, 1);
        let source_for = |view: DraftPlayerView| match view.source {
            DraftSourceView::Set {
                layout:
                    SetLayoutView::Chaos {
                        candidate_codes,
                        current_pack_code,
                        completed_own_pack_codes,
                        actual_set_codes,
                    },
            } => (
                candidate_codes,
                current_pack_code,
                completed_own_pack_codes,
                actual_set_codes,
            ),
            _ => panic!("expected a Chaos source view"),
        };
        let (candidate_codes, current_pack_code, completed_codes, actual_codes) =
            source_for(player_zero);
        assert_eq!(candidate_codes, vec!["AAA".to_string(), "BBB".to_string()]);
        assert_eq!(current_pack_code, Some("BBB".to_string()));
        assert_eq!(completed_codes, None);
        assert_eq!(actual_codes, None);
        assert_eq!(source_for(player_one).1, Some("AAA".to_string()));

        session.current_pack[0] = None;
        session.current_pack_origins[0] = None;
        let after_pick = filter_for_player(&session, 0);
        assert!(matches!(
            after_pick.source,
            DraftSourceView::Set {
                layout: SetLayoutView::Chaos {
                    current_pack_code: None,
                    ..
                }
            }
        ));
        session.current_pack[0] = session.current_pack[1].clone();
        session.current_pack_origins[0] = session.current_pack_origins[1];

        let spectator = filter_for_spectator(&session, SpectatorVisibility::Public);
        assert!(spectator.pack_set_codes.is_empty());
        assert!(matches!(
            spectator.source,
            DraftSourceView::Set {
                layout: SetLayoutView::Chaos {
                    current_pack_code: None,
                    completed_own_pack_codes: None,
                    actual_set_codes: None,
                    ..
                }
            }
        ));
        let omniscient = filter_for_spectator(&session, SpectatorVisibility::Omniscient);
        assert!(omniscient.pools.is_none());
        assert!(omniscient.current_packs.is_none());
        assert!(matches!(
            omniscient.source,
            DraftSourceView::Set {
                layout: SetLayoutView::Chaos {
                    current_pack_code: None,
                    completed_own_pack_codes: None,
                    actual_set_codes: None,
                    ..
                }
            }
        ));

        session.status = DraftStatus::Deckbuilding;
        let deckbuilder = filter_for_player(&session, 0);
        match &deckbuilder.source {
            DraftSourceView::Set {
                layout:
                    SetLayoutView::Chaos {
                        completed_own_pack_codes,
                        actual_set_codes,
                        ..
                    },
            } => {
                assert_eq!(
                    completed_own_pack_codes,
                    &Some(vec![
                        "AAA".to_string(),
                        "BBB".to_string(),
                        "AAA".to_string()
                    ])
                );
                assert_eq!(
                    actual_set_codes,
                    &Some(vec!["AAA".to_string(), "BBB".to_string()])
                );
            }
            _ => panic!("expected a Chaos source view"),
        }

        let serialized = serde_json::to_value(deckbuilder).expect("serialize player view");
        assert!(
            serialized
                .pointer("/source/data/layout/Chaos/assignments")
                .is_none(),
            "the source view must have no assignment matrix to leak"
        );
    }

    #[test]
    fn chaos_commander_concessions_wait_for_the_deckbuilding_view() {
        let (mut session, _) = test_session(2);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        session.config.source = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["CMM".to_string(), "CLB".to_string()],
                assignments: vec![
                    vec!["CMM".to_string(), "CLB".to_string(), "CMM".to_string()],
                    vec!["CLB".to_string(), "CMM".to_string(), "CLB".to_string()],
                ],
            },
        };
        session.status = DraftStatus::Drafting;

        let drafting = filter_for_player(&session, 0);
        assert!(drafting.draft_set_codes.is_empty());
        assert!(drafting.grantable_commander_fillers.is_empty());

        session.status = DraftStatus::Deckbuilding;
        let deckbuilding = filter_for_player(&session, 0);
        assert_eq!(
            deckbuilding.draft_set_codes,
            vec!["CMM".to_string(), "CLB".to_string()]
        );
        assert_eq!(
            deckbuilding.grantable_commander_fillers,
            engine::game::deck_validation::draft_set_concessions_for(["CMM", "CLB"]).fillers
        );

        let spectator = filter_for_spectator(&session, SpectatorVisibility::Public);
        assert!(
            spectator.grantable_commander_fillers.is_empty(),
            "a spectator is not a deckbuilding owner"
        );
    }

    #[test]
    fn chaos_current_pack_code_follows_the_packs_opening_seat_after_a_pass() {
        let (mut session, source) = test_session(2);
        session.config.source = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["AAA".to_string(), "BBB".to_string()],
                assignments: vec![
                    vec!["AAA".to_string(), "AAA".to_string(), "AAA".to_string()],
                    vec!["BBB".to_string(), "BBB".to_string(), "BBB".to_string()],
                ],
            },
        };
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let current_code = |view: DraftPlayerView| match view.source {
            DraftSourceView::Set {
                layout:
                    SetLayoutView::Chaos {
                        current_pack_code: Some(code),
                        ..
                    },
            } => code,
            _ => panic!("expected a current Chaos pack code"),
        };
        assert_eq!(current_code(filter_for_player(&session, 0)), "AAA");
        assert_eq!(current_code(filter_for_player(&session, 1)), "BBB");

        for seat in 0..2 {
            let card_instance_id = session.current_pack[seat]
                .as_ref()
                .expect("each seat begins with a pack")
                .0[0]
                .instance_id
                .clone();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat: seat as u8,
                    card_instance_ids: vec![card_instance_id],
                },
                None,
            )
            .expect("the second pick passes both boosters");
        }

        assert_eq!(session.current_pack_origins, vec![Some(1), Some(0)]);
        assert_eq!(
            current_code(filter_for_player(&session, 0)),
            "BBB",
            "seat 0 now holds the booster that seat 1 opened"
        );
        assert_eq!(
            current_code(filter_for_player(&session, 1)),
            "AAA",
            "seat 1 now holds the booster that seat 0 opened"
        );
    }

    #[test]
    fn a_mixed_size_sealed_pool_splits_back_into_the_boosters_it_came_from() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = SEALED_PACK_COUNT;
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Sealed pools are stored flat; only the recorded sizes say where one
        // booster ended and the next began.
        session.pack_sizes = vec![20, 20, 20, 8, 8, 8];

        let view = filter_for_player(&session, 0);

        let packs = view
            .sealed_packs
            .expect("sealed events publish their packs");
        assert_eq!(
            packs.iter().map(Vec::len).collect::<Vec<_>>(),
            [20, 20, 20, 8, 8, 8]
        );
    }

    #[test]
    fn rarity_group_kinds_match_the_wire_contract() {
        let values = [
            (DraftPoolGroupKind::Mythic, "mythic"),
            (DraftPoolGroupKind::Rare, "rare"),
            (DraftPoolGroupKind::Uncommon, "uncommon"),
            (DraftPoolGroupKind::Common, "common"),
            (DraftPoolGroupKind::RarityOther, "rarity_other"),
        ];

        for (kind, expected) in values {
            assert_eq!(serde_json::to_value(kind).unwrap(), expected);
        }
    }

    #[test]
    fn mana_value_group_kinds_match_the_wire_contract() {
        let values = [
            (DraftPoolGroupKind::ManaValue0, "mana_value0"),
            (DraftPoolGroupKind::ManaValue1, "mana_value1"),
            (DraftPoolGroupKind::ManaValue2, "mana_value2"),
            (DraftPoolGroupKind::ManaValue3, "mana_value3"),
            (DraftPoolGroupKind::ManaValue4, "mana_value4"),
            (DraftPoolGroupKind::ManaValue5, "mana_value5"),
            (DraftPoolGroupKind::ManaValue6Plus, "mana_value6_plus"),
        ];

        for (kind, expected) in values {
            assert_eq!(serde_json::to_value(kind).unwrap(), expected);
        }
    }

    #[test]
    fn view_contains_public_status_fields() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        assert_eq!(view.status, DraftStatus::Drafting);
        assert_eq!(view.kind, DraftKind::Premier);
        assert_eq!(view.current_pack_number, 0);
        assert_eq!(view.pick_number, 0);
        assert_eq!(view.pass_direction, PassDirection::Left);
        assert_eq!(view.cards_per_pack, 14);
        assert_eq!(view.pack_count, 3);
    }

    #[test]
    fn view_does_not_contain_other_players_packs() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        let json = serde_json::to_string(&view).unwrap();

        // Check that no other seat's card instance IDs appear in the view
        for seat in 1..8u8 {
            let other_pack = session.current_pack[seat as usize].as_ref().unwrap();
            for card in &other_pack.0 {
                assert!(
                    !json.contains(&card.instance_id),
                    "view for seat 0 leaks seat {seat}'s card {}",
                    card.instance_id
                );
            }
        }
    }

    #[test]
    fn view_does_not_contain_other_players_pools() {
        let (mut session, source) = test_session(8);
        start_and_pick(&mut session, &source);

        // Make a pick for seat 1 too
        let card_id = session.current_pack[1].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 1,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();

        let view = filter_for_player(&session, 0);
        let json = serde_json::to_string(&view).unwrap();

        // Seat 1's pool card should not appear
        for card in &session.pools[1] {
            assert!(
                !json.contains(&card.instance_id),
                "view for seat 0 leaks seat 1's pool card {}",
                card.instance_id
            );
        }
    }

    #[test]
    fn view_does_not_contain_rng_seed() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        let json = serde_json::to_string(&view).unwrap();

        // The seed is 42, check it doesn't appear as "rng_seed" anywhere
        assert!(
            !json.contains("rng_seed"),
            "view should not contain rng_seed field"
        );
    }

    #[test]
    fn view_shows_seat_public_info() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        assert_eq!(view.seats.len(), 8);

        for (i, seat_view) in view.seats.iter().enumerate() {
            assert_eq!(seat_view.seat_index, i as u8);
            assert_eq!(seat_view.display_name, format!("Player {i}"));
            assert!(!seat_view.is_bot);
            assert!(seat_view.connected);
            assert!(!seat_view.has_submitted_deck);
        }
    }

    /// CR 702.139a: the viewer's accepted companion designation is published on
    /// the viewer's OWN view (so a reload or rejoin restores it from the host's
    /// authoritative session) and on nobody else's.
    #[test]
    fn view_publishes_the_accepted_companion_to_its_owner_only() {
        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();
        session.pools[1] = session.pools[0].clone();
        assert_eq!(filter_for_player(&session, 0).submitted_companion, None);

        let mut main_deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 17));
        session::apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: Vec::new(),
                companion: Some("Card 41".to_string()),
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        assert_eq!(
            filter_for_player(&session, 0)
                .submitted_companion
                .as_deref(),
            Some("Card 41")
        );
        assert_eq!(filter_for_player(&session, 1).submitted_companion, None);
        let other = serde_json::to_string(&filter_for_player(&session, 1)).unwrap();
        assert!(!other.contains("submitted_companion"));
    }

    #[test]
    fn view_shows_submission_status_without_deck_contents() {
        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;

        // Give seat 0 a pool
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();
        session.pools[1] = session.pools[0].clone();

        // Seat 0 submits a deck
        let mut main_deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 17));

        session::apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: main_deck.clone(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: serde_json::from_value(serde_json::json!([{
                    "section":"main_deck", "name":"Secret annotation", "count":1,
                    "printing":{"set_code":"secret-set","collector_number":"001"}
                }]))
                .unwrap(),
            },
            None,
        )
        .unwrap();

        // View from seat 1 should show seat 0 has submitted
        let view = filter_for_player(&session, 1);
        assert!(view.seats[0].has_submitted_deck);
        assert!(!view.seats[1].has_submitted_deck);

        // But the view should not contain the deck card names as a "main_deck" field
        let json = serde_json::to_string(&view).unwrap();
        assert!(
            !json.contains("main_deck"),
            "view should not contain submitted deck contents"
        );
        assert_eq!(session.submitted_decks[&PlayerId(0)].printings.len(), 1);
        let spectator = filter_for_spectator(&session, SpectatorVisibility::Public);
        assert!(spectator.seats[0].has_submitted_deck);
        for json in [json, serde_json::to_string(&spectator).unwrap()] {
            assert!(
                !json.contains("Secret annotation"),
                "another seat's annotation name is private"
            );
            assert!(
                !json.contains("secret-set"),
                "another seat's owner printing is private"
            );
            assert!(
                !json.contains("\"printings\""),
                "submissions are not a public carrier"
            );
        }
    }

    #[test]
    fn view_does_not_contain_unopened_packs() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_player(&session, 0);
        let json = serde_json::to_string(&view).unwrap();

        // packs_by_seat should not appear in the view
        assert!(
            !json.contains("packs_by_seat"),
            "view should not contain unopened packs"
        );

        // Verify unopened packs exist in the session but not in the view
        assert!(!session.packs_by_seat[0].is_empty());
    }

    #[test]
    fn view_bot_seat_shows_as_bot() {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Quick,
            pod_size: 8,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let mut seats = vec![DraftSeat::Human {
            player_id: PlayerId(0),
            display_name: "Human".to_string(),
        }];
        for i in 1..8u8 {
            seats.push(DraftSeat::Bot {
                name: format!("Bot {i}"),
            });
        }
        let session = DraftSession::new(config, seats, "BOT-TEST".to_string());

        let view = filter_for_player(&session, 0);
        assert!(!view.seats[0].is_bot);
        assert!(view.seats[0].connected);
        for seat in view.seats.iter().take(8).skip(1) {
            assert!(seat.is_bot);
            assert!(seat.connected); // bots always connected
        }
    }

    #[test]
    fn view_pick_status_during_drafting() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        // During drafting, all seats with packs show as Pending
        let view = filter_for_player(&session, 0);
        for seat in &view.seats {
            assert_eq!(seat.pick_status, PickStatus::Pending);
        }

        // After seat 0 picks, the pack still exists (with one fewer card).
        // Picks only resolve when ALL seats pick, so individual pick status
        // during a round is tracked by the P2P host, not the session reducer.
        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();

        let view = filter_for_player(&session, 0);
        // Seat 0 still has a current_pack (13 cards remain), so shows as Pending
        assert_eq!(view.seats[0].pick_status, PickStatus::Pending);
    }

    #[test]
    fn view_pick_status_not_drafting() {
        let (session, _) = test_session(8);
        // Lobby status
        let view = filter_for_player(&session, 0);
        for seat in &view.seats {
            assert_eq!(seat.pick_status, PickStatus::NotDrafting);
        }
    }

    #[test]
    fn public_active_pack_count_tracks_the_actual_pick_and_pass_round() {
        let (mut session, source) = test_session(2);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let assert_counts = |session: &DraftSession, expected: &[u8]| {
            assert_eq!(
                filter_for_player(session, 0)
                    .seats
                    .iter()
                    .map(|seat| seat.active_pack_count)
                    .collect::<Vec<_>>(),
                expected,
            );
            assert_eq!(
                filter_for_spectator(session, SpectatorVisibility::Public)
                    .seats
                    .iter()
                    .map(|seat| seat.active_pack_count)
                    .collect::<Vec<_>>(),
                expected,
            );
        };

        assert_counts(&session, &[1, 1]);

        let seat_zero_card = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![seat_zero_card],
            },
            None,
        )
        .unwrap();
        // The pack remains until every seat picks, but seat 0 no longer has an
        // active pack in this round.
        assert_counts(&session, &[0, 1]);

        let seat_one_card = session.current_pack[1].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 1,
                card_instance_ids: vec![seat_one_card],
            },
            None,
        )
        .unwrap();
        // The real pass resets the per-seat picked flags for the next round.
        assert_counts(&session, &[1, 1]);

        // A present-but-empty pack is not active either.
        session.current_pack[0].as_mut().unwrap().0.clear();
        assert_counts(&session, &[0, 1]);

        // A stale current_pack is not an active pack once drafting has ended.
        session.status = DraftStatus::Deckbuilding;
        for seat in filter_for_player(&session, 0).seats {
            assert_eq!(seat.active_pack_count, 0);
        }
        for seat in filter_for_spectator(&session, SpectatorVisibility::Public).seats {
            assert_eq!(seat.active_pack_count, 0);
        }
    }

    #[test]
    fn view_standings_after_pairings() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        // Generate pairings
        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let winner_pid = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .players[0];

        session::apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: "r1-t0".to_string(),
                winner_seat: Some(winner_pid.0),
            },
            None,
        )
        .unwrap();

        let view = filter_for_player(&session, 0);
        assert!(!view.standings.is_empty());

        let winner_standing = view
            .standings
            .iter()
            .find(|s| s.seat_index == winner_pid.0)
            .unwrap();
        assert_eq!(winner_standing.match_wins, 1);
        assert_eq!(winner_standing.match_losses, 0);

        // Standings should be sorted by match_wins descending
        for window in view.standings.windows(2) {
            assert!(window[0].match_wins >= window[1].match_wins);
        }
    }

    #[test]
    fn view_standings_include_bot_seats() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        session.seats[7] = DraftSeat::Bot {
            name: "Bot 7".to_string(),
        };

        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let view = filter_for_player(&session, 0);
        let bot_standing = view
            .standings
            .iter()
            .find(|standing| standing.seat_index == 7)
            .unwrap();
        assert_eq!(bot_standing.display_name, "Bot 7");
    }

    #[test]
    fn view_standings_empty_before_pairings() {
        let (session, _) = test_session(8);
        let view = filter_for_player(&session, 0);
        assert!(view.standings.is_empty());
    }

    #[test]
    fn view_has_config_fields() {
        let (session, _) = test_session(8);
        let view = filter_for_player(&session, 0);
        assert_eq!(view.tournament_format, TournamentFormat::Swiss);
        assert_eq!(view.pod_policy, PodPolicy::Competitive);
        assert_eq!(view.current_round, 0);
        // Pins the engine's `>= 1` guarantee at the lobby state. NOT
        // discriminating on its own: a hard-coded `1` satisfies it too.
        assert_eq!(view.next_pairing_round, 1);
        assert!(view.timer_remaining_ms.is_none());
    }

    #[test]
    fn view_pairings_for_current_round() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let view = filter_for_player(&session, 0);
        assert_eq!(view.pairings.len(), 4);
        assert_eq!(view.current_round, 1);
        assert_eq!(view.next_pairing_round, 2);
        for pv in &view.pairings {
            assert_eq!(pv.round, 1);
            assert_eq!(pv.status, PairingStatus::Pending);
            assert!(pv.winner_seat.is_none());
        }
    }

    #[test]
    fn view_pairing_winner_seat_uses_pairing_result() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();

        session::apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id.clone(),
                winner_seat: Some(pairing.players[1].0),
            },
            None,
        )
        .unwrap();

        let view = filter_for_player(&session, 0);
        let pairing_view = view
            .pairings
            .iter()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap();
        assert_eq!(pairing_view.winner_seat, Some(pairing.players[1].0));
    }

    #[test]
    fn view_pairing_winner_seat_infers_legacy_completed_result() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();

        session
            .pairings
            .iter_mut()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap()
            .status = PairingStatus::Complete;
        session.match_records.insert(
            pairing.players[1],
            DraftMatchRecord {
                player: pairing.players[1],
                wins: 1,
                losses: 0,
                draws: 0,
                match_wins: 1,
                match_losses: 0,
            },
        );

        let view = filter_for_player(&session, 0);
        let pairing_view = view
            .pairings
            .iter()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap();
        assert_eq!(pairing_view.winner_seat, Some(pairing.players[1].0));
    }

    #[test]
    fn pairing_view_score_fields_default_to_none() {
        // BO3-06: PairingView score_a/score_b are None when match not started.
        // This test deliberately references score_a/score_b to create a compile
        // error until Plan 01 adds these fields to PairingView.
        let view = PairingView {
            round: 1,
            table: 1,
            seat_a: 0,
            name_a: "Alice".to_string(),
            seat_b: 1,
            name_b: "Bob".to_string(),
            match_id: "m1".to_string(),
            status: PairingStatus::Pending,
            winner_seat: None,
            score_a: None, // Compile-fails until Plan 01 adds this field
            score_b: None, // Compile-fails until Plan 01 adds this field
        };
        assert_eq!(view.score_a, None);
        assert_eq!(view.score_b, None);
    }

    #[test]
    fn spectator_public_view_hides_pools_and_packs() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_spectator(&session, SpectatorVisibility::Public);
        assert!(view.pools.is_none());
        assert!(view.current_packs.is_none());
        assert_eq!(view.seats.len(), 8);
        assert_eq!(view.status, DraftStatus::Drafting);
        assert_eq!(view.kind, DraftKind::Premier);
    }

    #[test]
    fn spectator_omniscient_view_exposes_all_pools() {
        let (mut session, source) = test_session(8);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let view = filter_for_spectator(&session, SpectatorVisibility::Omniscient);
        assert!(view.pools.is_some());
        assert_eq!(view.pools.as_ref().unwrap().len(), 8);
        assert!(view.current_packs.is_some());
        assert_eq!(view.current_packs.as_ref().unwrap().len(), 8);
        // All seats should have a current pack during drafting
        for pack in view.current_packs.as_ref().unwrap() {
            assert!(pack.is_some());
        }
    }

    #[test]
    fn spectator_public_view_has_standings_and_pairings() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        session::apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let view = filter_for_spectator(&session, SpectatorVisibility::Public);
        assert_eq!(view.pairings.len(), 4);
        assert!(view.pools.is_none());
    }

    /// U7 row 14 -- CR 903.13e: the grant is PUBLISHED on both views, on one
    /// axis with opposite verdicts.
    ///
    /// Both builders are asserted because one correctly-wired builder must not
    /// be able to vouch for the other. The `Some` half is the reach guard:
    /// without it, "the field is `None`" is satisfied by a builder that
    /// hard-codes `None`, which is exactly the mis-wiring this row exists to
    /// catch. And the `Some` half asserts EQUALITY WITH THE TABLE rather than
    /// naming a card, which additionally proves the builder reads the latch
    /// instead of constructing its own value.
    ///
    /// Rendering landed in phase 8 -- `PoolPanel`'s grant line and
    /// `LimitedDeckBuilder`'s addable list -- while this test still pins the
    /// publishing half.
    #[test]
    fn both_views_publish_the_latched_commander_filler() {
        fn commander_draft_session(set_code: &str) -> DraftSession {
            let (mut session, _) = test_session(4);
            session.kind = DraftKind::CommanderDraft;
            session.config.kind = DraftKind::CommanderDraft;
            session.config.source = DraftSource::single_set(set_code);
            session
        }

        let granting = commander_draft_session("CMM");
        let expected = engine::game::deck_validation::draft_set_concessions("CMM").fillers;
        assert!(
            !expected.is_empty(),
            "reach guard: CR 903.13e names Commander Masters as a granting set"
        );

        assert_eq!(
            filter_for_player(&granting, 0).grantable_commander_fillers,
            expected
        );
        assert_eq!(
            filter_for_spectator(&granting, SpectatorVisibility::default())
                .grantable_commander_fillers,
            expected
        );

        let non_granting = commander_draft_session("NEO");
        assert!(filter_for_player(&non_granting, 0)
            .grantable_commander_fillers
            .is_empty());
        assert!(
            filter_for_spectator(&non_granting, SpectatorVisibility::default())
                .grantable_commander_fillers
                .is_empty()
        );

        // CR 903.13e: a mixed-set draft publishes EVERY contained set's grant.
        // Both builders read one latch, so both must carry the union -- a
        // builder that published only the first would red on this pair.
        let mut mixed = commander_draft_session("CMM");
        mixed.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["CMM".to_string(), "CLB".to_string()],
            },
        };
        let union =
            engine::game::deck_validation::draft_set_concessions_for(["CMM", "CLB"]).fillers;
        assert_eq!(
            union.len(),
            2,
            "reach guard: CR 903.13e names DIFFERENT cards for CMM and CLB"
        );
        assert_eq!(
            filter_for_player(&mixed, 0).grantable_commander_fillers,
            union
        );
        assert_eq!(
            filter_for_spectator(&mixed, SpectatorVisibility::default())
                .grantable_commander_fillers,
            union
        );
    }

    /// V4 -- CR 903.13f(3): `DraftPlayerView.draft_set_codes` publishes the
    /// LATCHED concession set codes, and publishes them only for a Commander
    /// Draft whose source is a set.
    ///
    /// Four rows on one axis, because a single non-empty row is satisfied by
    /// `session.config.source.set_code()` -- which returns the CUBE ID for a
    /// cube, a code for every kind, and the JOINED `"CMM+CLB"` label for a
    /// mixed draft -- and would publish a grant CR 903.13 does not make, or a
    /// token no set-code lookup can match. Row (i) carries a reach guard
    /// (`grantable_commander_fillers` is non-empty) so the two empty rows
    /// cannot be vacuous greens from a fixture that concedes nothing in the
    /// first place.
    #[test]
    fn publishes_the_latched_concession_set_codes_only_for_a_commander_draft_from_a_set() {
        fn session_with(kind: DraftKind, source: DraftSource) -> DraftSession {
            let (mut session, _) = test_session(4);
            session.kind = kind;
            session.config.kind = kind;
            session.config.source = source;
            session
        }

        // (i) Commander Draft from a granting set: the latch is published.
        let from_set = session_with(DraftKind::CommanderDraft, DraftSource::single_set("CMM"));
        let from_set_view = filter_for_player(&from_set, 0);
        assert!(
            !from_set_view.grantable_commander_fillers.is_empty(),
            "reach guard: CR 903.13e names Commander Masters as a granting set, \
             so this fixture really is a conceding session"
        );
        assert_eq!(from_set_view.draft_set_codes, vec!["CMM".to_string()]);

        // (i-b) A mixed Commander Draft publishes EVERY set it contained, as
        // separate codes. The `"CMM+CLB"` label `DraftSource::set_code()`
        // builds is a DISPLAY string that no concession lookup can match, so
        // publishing it here would silently disable both grants.
        let mixed = session_with(
            DraftKind::CommanderDraft,
            DraftSource::Set {
                layout: SetLayout::UniformByRound {
                    codes: vec!["CMM".to_string(), "CLB".to_string(), "CMM".to_string()],
                },
            },
        );
        assert_eq!(
            filter_for_player(&mixed, 0).draft_set_codes,
            vec!["CMM".to_string(), "CLB".to_string()],
            "CR 903.13e/f ask what the draft CONTAINED, and it contained both"
        );

        // (ii) A cube contains no draft boosters from any set. `set_code()`
        // would answer with the cube ID here, which is the wrong answer.
        let from_cube = session_with(
            DraftKind::CommanderDraft,
            DraftSource::Cube {
                id: "CMM".to_string(),
                name: "Test Cube".to_string(),
            },
        );
        assert!(filter_for_player(&from_cube, 0).draft_set_codes.is_empty());
        for original in [&from_cube, &from_set] {
            let projected = filter_for_player(original, 0);
            let json = serde_json::to_value(projected).unwrap();
            assert!(json.get("booster_pack_pool").is_none());
        }

        // (iii) CR 903.13 scopes both concessions to Commander Draft.
        let sealed = session_with(DraftKind::Sealed, DraftSource::single_set("CMM"));
        assert!(filter_for_player(&sealed, 0).draft_set_codes.is_empty());
    }
    /// VM row 3 — PF3 / U25. CR 903.13b: the published pick-step count, folded
    /// over every kind in the procedure table.
    ///
    /// `pick_number` counts STEPS, not cards, so a 14-card Commander pack is
    /// SEVEN steps. Revert the publication and the field is gone (a compile
    /// error); publish `cards_per_pack` instead and the CommanderDraft row
    /// reds at 14 against an expected 7.
    ///
    /// The fold is its own reach-guard: it asserts a nonzero, per-kind value
    /// for every kind in `DraftKind::ALL`, so an all-zeros field cannot pass
    /// it. The four
    /// CR 905.1a kinds are the reach-guard against a field that is only
    /// correct for CommanderDraft — for them the value EQUALS `cards_per_pack`,
    /// so a field that merely echoed `cards_per_pack` would pass 4/5 and fail
    /// only on the fifth.
    #[test]
    fn the_published_pick_step_count_is_per_kind_and_matches_the_procedure_table() {
        for kind in DraftKind::ALL {
            let (mut session, _) = test_session(4);
            session.kind = kind;
            session.config.kind = kind;

            let procedure = kind.procedure();
            let cards_per_pack = session.config.cards_per_pack;

            // The divisor invariant §Rust Idioms relies on, pinned rather than
            // defended with a `.max(1)`: a future table row that set `0` here
            // reds this assertion instead of dividing by zero.
            assert!(
                procedure.cards_per_pick >= 1,
                "{kind:?}: every kind takes at least one card per pick step"
            );

            let expected = cards_per_pack.div_ceil(procedure.cards_per_pick);
            assert!(expected >= 1, "{kind:?}: a pack is at least one step");

            assert_eq!(
                filter_for_player(&session, 0).pick_steps_per_pack,
                expected,
                "{kind:?}: the player view must publish the engine's own step count"
            );
            assert_eq!(
                filter_for_spectator(&session, SpectatorVisibility::Public).pick_steps_per_pack,
                expected,
                "{kind:?}: the spectator view publishes the same count"
            );
        }

        // The values the fold above computes, stated as literals so a reader
        // can see WHAT is being asserted and not merely that two expressions
        // agree. A 14-card pack is 14 steps at one card per step (CR 905.1a)
        // and 7 at two (CR 903.13b).
        assert_eq!(DraftKind::Premier.procedure().pick_steps_per_pack(14), 14);
        assert_eq!(
            DraftKind::CommanderDraft
                .procedure()
                .pick_steps_per_pack(14),
            7
        );
        // Rounds UP: an odd pack's final step takes the remainder.
        assert_eq!(
            DraftKind::CommanderDraft
                .procedure()
                .pick_steps_per_pack(15),
            8
        );
    }

    #[test]
    fn player_view_publishes_the_procedure_owned_post_draft_play() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        assert_eq!(
            filter_for_player(&session, 0).post_draft_play,
            PostDraftPlay::CompleteImmediately,
            "CR 903.13a: a Commander Draft pod plays no in-session rounds"
        );

        session.kind = DraftKind::Premier;
        session.config.kind = DraftKind::Premier;
        assert_eq!(
            filter_for_player(&session, 0).post_draft_play,
            PostDraftPlay::TournamentPairings
        );
    }

    #[test]
    fn player_view_publishes_the_deck_submission_window() {
        let (mut session, _) = test_session(4);
        let mut open_at = |policy, status| {
            session.config.pod_policy = policy;
            session.status = status;
            filter_for_player(&session, 0).deck_submission_open
        };

        assert!(open_at(PodPolicy::Casual, DraftStatus::RoundComplete));
        assert!(open_at(PodPolicy::Competitive, DraftStatus::Deckbuilding));
        assert!(
            !open_at(PodPolicy::Competitive, DraftStatus::RoundComplete),
            "MTR 7.3: a Competitive pod's submitted deck is final"
        );
        assert!(!open_at(PodPolicy::Casual, DraftStatus::MatchInProgress));
    }

    #[test]
    fn player_view_publishes_the_procedure_owned_launch_capability() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::Quick;
        session.config.kind = DraftKind::Quick;
        assert_eq!(
            filter_for_player(&session, 0).launch_capability,
            DraftLaunchCapability::None,
            "complete-immediately alone must not authorize a multiplayer pod game"
        );

        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        assert_eq!(
            filter_for_player(&session, 0).launch_capability,
            DraftLaunchCapability::CommanderMultiplayer,
            "the Commander procedure's post-draft and designation axes authorize its pod game"
        );

        session.kind = DraftKind::Premier;
        session.config.kind = DraftKind::Premier;
        assert_eq!(
            filter_for_player(&session, 0).launch_capability,
            DraftLaunchCapability::None,
            "in-session tournament pairings must not expose an external game launch"
        );
    }

    #[test]
    fn player_view_publishes_the_procedure_owned_commander_count() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::Quick;
        assert_eq!(
            filter_for_player(&session, 0).commanders_required,
            1,
            "the projection follows the active procedure, not unrelated config identity"
        );

        session.kind = DraftKind::Premier;
        session.config.kind = DraftKind::CommanderDraft;
        assert_eq!(
            filter_for_player(&session, 0).commanders_required,
            0,
            "a CommanderDraft config label must not leak designation into a Premier view"
        );
    }

    /// CR 903.13b, per pack. `pack_pick_steps` is the per-pack counterpart of
    /// the scalar above, and it exists because BOTH axes vary independently: a
    /// multi-set draft's boosters differ in size, and the kind's procedure
    /// decides how many cards one step takes.
    ///
    /// CommanderDraft is the discriminating kind. At two cards per step
    /// (CR 903.13b), boosters of 20/14/16 cards are 10/7/8 steps — a triple
    /// that no competing implementation reproduces:
    ///   - publishing `pack_sizes` gives [20, 14, 16] (cards, not steps);
    ///   - broadcasting the scalar `pick_steps_per_pack` gives [7, 7, 7]
    ///     (the current pack's count, applied to every pack);
    ///   - halving a session-wide `config.cards_per_pack` gives [7, 7, 7] too.
    ///
    /// Each of those reds here while passing every single-set fixture.
    #[test]
    fn the_published_per_pack_step_counts_track_each_boosters_own_size() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        session.config.pack_count = 3;
        // A multi-set Commander draft: three boosters, three sizes.
        session.pack_sizes = vec![20, 14, 16];

        let player = filter_for_player(&session, 0);
        assert_eq!(
            player.pack_pick_steps,
            vec![10, 7, 8],
            "each booster is measured in its own pick steps, not its card count"
        );
        assert_eq!(
            filter_for_spectator(&session, SpectatorVisibility::Public).pack_pick_steps,
            vec![10, 7, 8],
            "the spectator view publishes the same per-pack counts"
        );

        // The array and the scalar are one contract: the scalar is the entry
        // for the booster in play, so a display reading either agrees.
        for pack in 0..session.config.pack_count {
            session.current_pack_number = pack;
            let view = filter_for_player(&session, 0);
            assert_eq!(
                view.pick_steps_per_pack,
                view.pack_pick_steps[usize::from(pack)],
                "pack {pack}: the scalar must equal this pack's entry"
            );
        }

        // Reach-guard for the CR 905.1a kinds: at one card per step the steps
        // ARE the sizes, so the field still tracks per-pack shape rather than
        // collapsing to a single number.
        session.kind = DraftKind::Premier;
        session.config.kind = DraftKind::Premier;
        assert_eq!(
            filter_for_player(&session, 0).pack_pick_steps,
            vec![20, 14, 16],
            "one card per step means steps equal cards — still per pack"
        );
    }
    // ---------------------------------------------------------------------
    // Shared-stack (Winston) view publication -- VM rows V8-V11, V27, V28.
    //
    // Every row below drives the REAL reducer (`session::apply`); none builds a
    // `SharedStackState` by hand. A hand-built state could satisfy the reveal
    // assertions while the reducer that produces the real one violated them.
    // ---------------------------------------------------------------------

    /// A human-only shared-stack pod, undealt.
    ///
    /// `cards_per_pack` is a parameter and the callers pass something small on
    /// purpose: at 4 cards a 2-seat pod is 24 cards, so a decline-first walk
    /// reaches the endgame (`main_stack_remaining` at 2, 1 and 0) inside a
    /// test, and the endgame is where the published legality vector's `Some`
    /// answers live.
    fn winston_session(pod_size: u8, cards_per_pack: u8) -> (DraftSession, FixturePackSource) {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Winston,
            pod_size,
            cards_per_pack,
            // `apply_start_draft` refuses anything but the procedure's own
            // `packs_per_player` and `min_deck_size`.
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 20_260_913,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack,
        };
        (
            DraftSession::new(config, seats, "WIN-VIEW".to_string()),
            source,
        )
    }

    fn started_winston(pod_size: u8, cards_per_pack: u8) -> DraftSession {
        let (mut session, source) = winston_session(pod_size, cards_per_pack);
        session::apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect("a human-only Winston pod starts");
        session
    }

    fn stack_of(session: &DraftSession) -> &SharedStackState {
        session
            .shared_stack
            .as_ref()
            .expect("a drafting Winston session carries its stack")
    }

    /// Which decision a driving walk prefers when BOTH are legal. A typed axis
    /// rather than a `bool`, and both values are needed because each is
    /// degenerate for something the rows below assert:
    ///
    /// * `TakeFirst` ends the turn on its first decision, so it never advances
    ///   the cursor and never produces a mid-turn state (`cursor > 0`, two
    ///   piles inspected) — but it moves exactly one card out of the stack per
    ///   decision, so it steps through EVERY value of
    ///   `main_stack_remaining` down to zero, including the endgame values
    ///   `2` and `1` the adjudication turns on.
    /// * `DeclineFirst` reaches every mid-turn state and the final-pile forced
    ///   draw — but a final-pile decline consumes two stack cards at once, so
    ///   its stride SKIPS values and cannot be relied on to land on `2`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum WalkPolicy {
        TakeFirst,
        DeclineFirst,
    }

    impl WalkPolicy {
        /// Derived from `SharedStackPileDecision::ALL`, so it cannot go narrow.
        const ALL: [WalkPolicy; 2] = [WalkPolicy::TakeFirst, WalkPolicy::DeclineFirst];

        fn preference(self) -> [SharedStackPileDecision; 2] {
            let mut order = SharedStackPileDecision::ALL;
            if self == WalkPolicy::DeclineFirst {
                order.reverse();
            }
            order
        }
    }

    /// The first legal decision for the active seat in this policy's order,
    /// chosen through the single legality authority rather than re-derived.
    fn first_legal(state: &SharedStackState, policy: WalkPolicy) -> SharedStackPileDecision {
        policy
            .preference()
            .into_iter()
            .find(|decision| {
                shared_stack::refusal_for(state, state.active_seat, state.cursor, *decision)
                    .is_none()
            })
            .expect("the active seat always has a legal move while drafting")
    }

    /// Decline-first, the policy the reveal rows need: it is the only one that
    /// produces a mid-turn cursor.
    fn decline_first(state: &SharedStackState) -> SharedStackPileDecision {
        first_legal(state, WalkPolicy::DeclineFirst)
    }

    /// Apply one decision for whichever seat is active, through the real
    /// reducer.
    fn decide(
        session: &mut DraftSession,
        decision: SharedStackPileDecision,
    ) -> Result<Vec<DraftDelta>, DraftError> {
        let (seat, pile) = {
            let state = stack_of(session);
            (state.active_seat, state.cursor)
        };
        session::apply(
            session,
            DraftAction::SharedStackDecision {
                seat,
                pile,
                decision,
            },
            None,
        )
    }

    /// The three new view fields are ABSENT, not null, on a non-shared-stack
    /// frame — the property `#[serde(default, skip_serializing_if)]` buys and
    /// the one every non-Winston wire fixture (and every TypeScript mirror
    /// declared optional) depends on.
    ///
    /// Drop either attribute and the serialized frame grows
    /// `"shared_stack": null`, which is a wire-shape change to every existing
    /// kind rather than an additive one. The Winston leg is the paired positive
    /// that the keys are not simply unimplemented.
    #[test]
    fn a_non_shared_stack_view_serializes_without_the_new_keys() {
        let (mut premier, source) = test_session(4);
        start_and_pick(&mut premier, &source);

        let player = serde_json::to_value(filter_for_player(&premier, 0)).unwrap();
        assert!(player.get("shared_stack").is_none(), "absent, not null");
        assert!(
            player.get("play_first_chooser").is_none(),
            "absent, not null"
        );
        let spectator = serde_json::to_value(filter_for_spectator(
            &premier,
            SpectatorVisibility::Omniscient,
        ))
        .unwrap();
        assert!(spectator.get("shared_stack").is_none(), "absent, not null");

        // Paired positive: a live Winston frame DOES carry all three, so the
        // absence above is the attribute doing its job and not a field that is
        // never populated.
        let winston = started_winston(2, 4);
        let winston_player = serde_json::to_value(filter_for_player(&winston, 0)).unwrap();
        assert!(winston_player.get("shared_stack").is_some());
        assert!(winston_player.get("play_first_chooser").is_some());
        assert!(
            serde_json::to_value(filter_for_spectator(&winston, SpectatorVisibility::Public))
                .unwrap()
                .get("shared_stack")
                .is_some()
        );
        // And the stack's ORDER is published to nobody: the projection has no
        // representation for a main-stack card at all.
        let serialized = serde_json::to_string(&winston_player).unwrap();
        for card in &stack_of(&winston).main_stack {
            assert!(
                !serialized.contains(card.instance_id.as_str()),
                "a main-stack card reached a view"
            );
        }
    }

    /// VM row V8 — leak direction 1: a NON-ACTIVE seat learns no pile CONTENTS.
    ///
    /// Not "learns nothing": the counts and the cursor are public, and the
    /// assertions below pin them as EQUAL to the active seat's own values.
    ///
    /// Asserted MID-TURN, after one decline, which is also what makes this a
    /// regression test for the `inspected` cursor-advance write: with that
    /// write missing the paired positive below (the active seat's own two
    /// revealed piles) collapses to one.
    ///
    /// Revert the viewer gate — publish `revealed` unconditionally — and the
    /// onlooker's `revealed` assertions red. `revealed` is the WHOLE of what
    /// this test pins, because it is the whole of what is secret: `active_pile`
    /// is public by design and is asserted EQUAL across the two viewers below,
    /// which is the positive form of that decision rather than the absence of
    /// an assertion.
    #[test]
    fn non_active_seat_sees_no_pile_cards() {
        let mut session = started_winston(2, 4);
        // One decline: the active seat has now inspected pile 0 AND pile 1, and
        // pile 0 carries the card that decline drew.
        decide(&mut session, SharedStackPileDecision::Decline)
            .expect("the opening decline is legal");

        let active = stack_of(&session).active_seat;
        let onlooker = (active + 1) % 2;
        assert_eq!(
            stack_of(&session).cursor,
            1,
            "the decline advanced the cursor"
        );

        // Paired positive, SAME session, SAME instant: there is something to
        // leak. Without this the emptiness below would be the emptiness of a
        // dead session.
        let active_view = filter_for_player(&session, active)
            .shared_stack
            .expect("a live pile turn publishes its stack");
        assert_eq!(active_view.active_pile, 1);
        let revealed_piles = active_view
            .piles
            .iter()
            .filter(|pile| !pile.revealed.is_empty())
            .count();
        assert_eq!(
            revealed_piles, 2,
            "the active seat has looked at pile 0 and pile 1 this turn"
        );

        let onlooker_view = filter_for_player(&session, onlooker)
            .shared_stack
            .expect("the counts are public at a physical table");
        // PUBLIC, and asserted as such: at a physical table the onlooker watches
        // which pile is being handled. Equal to the active seat's own value —
        // not merely present — so a future re-gating that published a
        // placeholder would red here too. The pile's CONTENTS are the secret,
        // and that is the loop immediately below.
        assert_eq!(
            onlooker_view.active_pile, active_view.active_pile,
            "which pile is being decided on is open information at the table"
        );
        for pile in &onlooker_view.piles {
            assert!(
                pile.revealed.is_empty(),
                "pile {} leaked {} card(s) to a non-active seat",
                pile.index,
                pile.revealed.len()
            );
        }
        // The counts ARE public: a face-down pile's height is visible across
        // the table, and the endgame adjudication is unverifiable without them.
        assert_eq!(
            onlooker_view
                .piles
                .iter()
                .map(|pile| pile.total)
                .collect::<Vec<_>>(),
            active_view
                .piles
                .iter()
                .map(|pile| pile.total)
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            onlooker_view.main_stack_remaining,
            active_view.main_stack_remaining
        );
        assert_eq!(onlooker_view.active_seat, active);
    }

    /// VM row V9 — leak direction 2: the card a decline appends is NOT in the
    /// declining seat's own revealed prefix.
    ///
    /// Set `inspected[i] = piles[i].len()` after the refill, or slice the
    /// prefix by `total` instead of by `inspected`, and the identity assertion
    /// on the drawn card reds.
    #[test]
    fn declined_pile_refill_is_not_revealed_to_the_decliner() {
        let mut session = started_winston(2, 4);
        let active = stack_of(&session).active_seat;

        // Read the card the decline WILL draw from the pre-decision state: the
        // last element is the top of the stack.
        let drawn = stack_of(&session)
            .main_stack
            .last()
            .expect("the opening stack is non-empty")
            .instance_id
            .clone();

        decide(&mut session, SharedStackPileDecision::Decline)
            .expect("the opening decline is legal");
        assert_eq!(
            stack_of(&session).active_seat,
            active,
            "a non-final decline does not end the turn"
        );

        let view = filter_for_player(&session, active)
            .shared_stack
            .expect("a live pile turn publishes its stack");
        let declined = &view.piles[0];
        assert_eq!(declined.total, 2, "the decline appended the drawn card");
        assert_eq!(
            declined.revealed.len(),
            declined.total - 1,
            "the prefix is strictly shorter than the pile"
        );
        assert!(
            !declined
                .revealed
                .iter()
                .any(|card| card.instance_id == drawn),
            "the declining seat was shown the card its own decline drew"
        );
        // And the absent instance is EXACTLY the one the stack popped, not just
        // some card: the prefix plus the drawn card is the whole pile.
        let mut prefix_plus_drawn: Vec<String> = declined
            .revealed
            .iter()
            .map(|card| card.instance_id.clone())
            .collect();
        prefix_plus_drawn.push(drawn.clone());
        let whole_pile: Vec<String> = stack_of(&session).piles[0]
            .iter()
            .map(|card| card.instance_id.clone())
            .collect();
        assert_eq!(prefix_plus_drawn, whole_pile);
    }

    /// VM row V10 — spectators get counts, never contents, in BOTH
    /// visibilities.
    ///
    /// An `Omniscient` spectator seeing pile contents would know strictly more
    /// than every player at the table: the active seat holds only its own
    /// inspected prefix, and nobody holds the rest. Reuse the `Omniscient`
    /// pool/pack arm for the shared stack and the `revealed` assertions red.
    #[test]
    fn omniscient_spectator_sees_shared_stack_counts_only() {
        let mut session = started_winston(2, 4);
        // A take first, so some seat's pool is non-empty and the `Omniscient`
        // paired positive below has something to publish; then a decline, so
        // there is a revealed prefix to leak at the instant we look.
        decide(&mut session, SharedStackPileDecision::Take).expect("the opening take is legal");
        decide(&mut session, SharedStackPileDecision::Decline).expect("the next seat may decline");

        let active = stack_of(&session).active_seat;
        // Reach-guard: at THIS instant a player view really does carry faces,
        // so an empty spectator `revealed` is a redaction and not a vacuum.
        let leakable: usize = filter_for_player(&session, active)
            .shared_stack
            .expect("a live pile turn publishes its stack")
            .piles
            .iter()
            .map(|pile| pile.revealed.len())
            .sum();
        assert!(leakable > 0, "there must be something to leak");

        for visibility in [SpectatorVisibility::Public, SpectatorVisibility::Omniscient] {
            let view = filter_for_spectator(&session, visibility);
            let stack = view
                .shared_stack
                .as_ref()
                .expect("the counts are public in both visibilities");
            // The CURSOR is public in both visibilities, like `active_seat`:
            // a spectator at the table sees which pile is being handled. What
            // no spectator gets is the pile's CONTENTS, asserted next.
            assert_eq!(
                stack.active_pile,
                stack_of(&session).cursor,
                "{visibility:?}: the cursor is public, exactly as the counts are"
            );
            for pile in &stack.piles {
                assert!(
                    pile.revealed.is_empty(),
                    "{visibility:?}: pile {} leaked {} card(s) to a spectator",
                    pile.index,
                    pile.revealed.len()
                );
            }
            // The counts, which ARE public.
            assert_eq!(
                stack.main_stack_remaining,
                stack_of(&session).main_stack.len()
            );
            assert_eq!(
                stack.piles.iter().map(|pile| pile.total).sum::<usize>()
                    + stack.main_stack_remaining,
                stack.total_cards
            );
        }

        // Paired positive: `Omniscient` is NOT redacting wholesale — it still
        // publishes every seat's pool, which is player-held information.
        let omniscient = filter_for_spectator(&session, SpectatorVisibility::Omniscient);
        let pools = omniscient.pools.expect("Omniscient publishes pools");
        assert!(
            pools.iter().any(|pool| !pool.is_empty()),
            "the take above put cards in a pool"
        );
        // And `Public` still withholds them, so the two visibilities differ
        // everywhere EXCEPT the shared stack.
        assert!(filter_for_spectator(&session, SpectatorVisibility::Public)
            .pools
            .is_none());
    }

    /// The forced-draw notice reaches its owner and NOBODY else — not the
    /// opponent, not either spectator visibility.
    ///
    /// This is the only card-bearing field on `SharedStackView`, so its gate is
    /// the one that has to hold: the card came off a face-down stack straight
    /// into a pool, and a pool is not public. Both spectator legs are asserted
    /// rather than only the opponent's, because `Omniscient` is the visibility
    /// that deliberately DOES publish other seats' pools — and a spectator who
    /// can see the pool still must not be handed "this card arrived unseen,
    /// just now", which is information the players themselves do not share.
    #[test]
    fn a_forced_draw_notice_reaches_only_the_seat_that_drew_it() {
        let mut session = started_winston(2, 4);
        let drawing_seat = stack_of(&session).active_seat;
        let piles = stack_of(&session).piles.len();
        for _ in 0..piles {
            let (seat, pile) = {
                let state = stack_of(&session);
                (state.active_seat, state.cursor)
            };
            session::apply(
                &mut session,
                DraftAction::SharedStackDecision {
                    seat,
                    pile,
                    decision: SharedStackPileDecision::Decline,
                },
                None,
            )
            .expect("declining every pile takes the forced draw");
        }

        let owner = filter_for_player(&session, drawing_seat)
            .shared_stack
            .expect("a live pile turn publishes its stack");
        let drawn = owner
            .forced_draw
            .expect("the seat that drew is told what it drew");
        // Reach guard: the notice names a real card this seat now holds, so the
        // legs below are hiding something that genuinely exists.
        assert!(session.pools[usize::from(drawing_seat)]
            .iter()
            .any(|card| card.instance_id == drawn.instance_id));

        let opponent = filter_for_player(&session, (drawing_seat + 1) % 2)
            .shared_stack
            .expect("the opponent sees the same live turn");
        assert!(opponent.forced_draw.is_none());

        for visibility in [SpectatorVisibility::Public, SpectatorVisibility::Omniscient] {
            let spectator = filter_for_spectator(&session, visibility)
                .shared_stack
                .expect("a spectator sees the live turn");
            assert!(
                spectator.forced_draw.is_none(),
                "{visibility:?} spectators are not told what came off the stack"
            );
        }
    }

    /// Every seat's drafted count is published to every viewer, and it is the
    /// pool's real size rather than a constant.
    ///
    /// The asymmetry is the assertion: after ONE take the two seats hold
    /// different numbers of cards, so a field wired to a shared counter (a pick
    /// number, a decision count) would report them equal and pass a test that
    /// only looked at one seat.
    #[test]
    fn every_viewer_is_told_how_many_cards_each_seat_has_drafted() {
        let mut session = started_winston(2, 4);
        let taking_seat = stack_of(&session).active_seat;
        let (seat, pile) = {
            let state = stack_of(&session);
            (state.active_seat, state.cursor)
        };
        session::apply(
            &mut session,
            DraftAction::SharedStackDecision {
                seat,
                pile,
                decision: SharedStackPileDecision::Take,
            },
            None,
        )
        .expect("taking the first pile");

        let expected: Vec<usize> = session.pools.iter().map(Vec::len).collect();
        assert_ne!(
            expected[usize::from(taking_seat)],
            expected[usize::from((taking_seat + 1) % 2)],
            "the fixture must leave the seats holding different amounts"
        );

        for viewer in 0..2u8 {
            let seats = filter_for_player(&session, viewer).seats;
            assert_eq!(
                seats
                    .iter()
                    .map(|seat| seat.drafted_card_count)
                    .collect::<Vec<_>>(),
                expected,
                "viewer {viewer} is told every seat's real drafted count"
            );
        }
    }

    /// VM row V11 — the published legality IS the enforced legality, per pile
    /// per decision, and it is published globally.
    ///
    /// The equivalence is asserted against the REDUCER, not against
    /// `refusal_for` — comparing the view to the function the view calls would
    /// be circular. Every (pile, decision) pair is submitted to a CLONE of the
    /// session at every state of a full decline-first walk, and the reducer's
    /// `Ok`/`Err` must agree with what the view published for that pair.
    ///
    /// Mint a second legality authority in the view, gate the vector per
    /// viewer, or drop an `ALL` entry from a pile's vector, and this reds.
    #[test]
    fn view_publishes_the_legality_the_reducer_enforces() {
        let mut published_legal = 0usize;
        let mut published_refused = 0usize;
        let mut reasons_seen: Vec<SharedStackRefusal> = Vec::new();
        let mut stacks_seen: Vec<usize> = Vec::new();
        let mut mid_turn_states = 0usize;

        // Both policies, because each is degenerate for something this row
        // asserts -- see `WalkPolicy`.
        for policy in WalkPolicy::ALL {
            let mut session = started_winston(2, 4);
            let mut steps = 0usize;

            while session.status == DraftStatus::Drafting {
                steps += 1;
                assert!(steps < 500, "the walk must terminate, not hang");

                let (active, cursor, remaining) = {
                    let state = stack_of(&session);
                    (state.active_seat, state.cursor, state.main_stack.len())
                };
                stacks_seen.push(remaining);
                if cursor > 0 {
                    mid_turn_states += 1;
                }

                let active_view = filter_for_player(&session, active)
                    .shared_stack
                    .expect("a live pile turn publishes its stack");
                let onlooker_view = filter_for_player(&session, (active + 1) % 2)
                    .shared_stack
                    .expect("the legality vector is published globally");

                for pile_view in &active_view.piles {
                    // Totality: every decision exactly once, in `ALL`'s order.
                    assert_eq!(
                        pile_view
                            .legality
                            .iter()
                            .map(|entry| entry.decision)
                            .collect::<Vec<_>>(),
                        SharedStackPileDecision::ALL.to_vec(),
                        "pile {} must publish every decision exactly once",
                        pile_view.index
                    );

                    // Published globally: byte-for-byte the same vector for a seat
                    // that cannot act on it.
                    let onlooker_pile = &onlooker_view.piles[usize::from(pile_view.index)];
                    assert_eq!(
                        pile_view.legality, onlooker_pile.legality,
                        "pile {}: the refusal vector is not viewer-scoped",
                        pile_view.index
                    );

                    for entry in &pile_view.legality {
                        let mut probe = session.clone();
                        let outcome = session::apply(
                            &mut probe,
                            DraftAction::SharedStackDecision {
                                seat: active,
                                pile: pile_view.index,
                                decision: entry.decision,
                            },
                            None,
                        );
                        match (entry.refusal, outcome) {
                            (None, Ok(_)) => published_legal += 1,
                            (
                                Some(published),
                                Err(DraftError::SharedStackDecisionRefused { reason, .. }),
                            ) => {
                                assert_eq!(
                                    published, reason,
                                    "pile {} / {:?}: the view published a different reason \
                                 than the reducer enforced",
                                    pile_view.index, entry.decision
                                );
                                published_refused += 1;
                                reasons_seen.push(published);
                            }
                            (published, outcome) => panic!(
                                "pile {} / {:?}: view published {published:?} but the reducer \
                             answered {outcome:?}",
                                pile_view.index, entry.decision
                            ),
                        }
                    }
                }

                let decision = first_legal(stack_of(&session), policy);
                decide(&mut session, decision).expect("the chosen decision was proved legal");
            }
        }

        // Reach-guards: the sweep must have observed BOTH answers, mid-turn
        // states, the endgame the adjudication governs, and EVERY refusal
        // reason -- otherwise an agreement between view and reducer could be
        // an agreement about nothing.
        assert!(
            published_legal > 0,
            "the sweep never observed a legal decision"
        );
        assert!(published_refused > 0, "the sweep never observed a refusal");
        assert!(
            mid_turn_states > 0,
            "the walk never reached a mid-turn cursor"
        );
        for reason in [
            SharedStackRefusal::PileNotActive,
            SharedStackRefusal::PileEmpty,
            SharedStackRefusal::NoGuaranteedCard,
        ] {
            assert!(
                reasons_seen.contains(&reason),
                "the sweep never published {reason:?}"
            );
        }
        for remaining in [0usize, 1, 2] {
            assert!(
                stacks_seen.contains(&remaining),
                "the walk never observed main_stack_remaining == {remaining}; \
                 seen: {stacks_seen:?}"
            );
        }
    }

    /// VM row V27 — `play_first_chooser` is derived from the LATCHED starting
    /// seat and is honestly scoped to the two-player game.
    ///
    /// Re-derive it from `active_seat` and the post-advance assertion reds;
    /// invent a chooser for a larger pod and the 3/4-seat assertions red.
    #[test]
    fn play_first_chooser_names_the_non_starting_seat_only_in_a_two_seat_pod() {
        let mut session = started_winston(2, 4);
        let starting_seat = stack_of(&session).starting_seat;
        let expected = (starting_seat + 1) % 2;
        assert_eq!(
            filter_for_player(&session, 0).play_first_chooser,
            Some(expected),
            "WotC: Player A drafts first, Player B chooses who plays first"
        );

        // Multi-authority hostile fixture: advance until the turn has passed,
        // so `active_seat != starting_seat` and the two candidate authorities
        // disagree.
        let mut steps = 0;
        while stack_of(&session).active_seat == starting_seat {
            steps += 1;
            assert!(steps < 50, "a take ends the turn, so this terminates");
            decide(&mut session, SharedStackPileDecision::Take)
                .expect("a take is legal at a full pile");
        }
        assert_ne!(stack_of(&session).active_seat, starting_seat);
        assert_eq!(
            filter_for_player(&session, 0).play_first_chooser,
            Some(expected),
            "the chooser is latched, not re-derived from whose turn it is"
        );

        // Honestly scoped: the published rules define "Player B" only for the
        // two-player game.
        for pod_size in [3u8, 4] {
            let bigger = started_winston(pod_size, 4);
            assert_eq!(
                filter_for_player(&bigger, 0).play_first_chooser,
                None,
                "{pod_size}-seat pod: the rules define no Player B"
            );
        }

        // And no non-shared-stack kind publishes one at all.
        let (mut premier, source) = test_session(4);
        start_and_pick(&mut premier, &source);
        assert_eq!(filter_for_player(&premier, 0).play_first_chooser, None);
    }

    /// VM row V28 — the published shared stack is scoped to a LIVE turn.
    ///
    /// The session retains its stack past the terminal transition (it is the
    /// conservation evidence, and `validate_persisted_snapshot` keys on it), so
    /// publishing the field unconditionally would show a finished pod a
    /// live-looking legality vector. Drop the status gate and the completed-pod
    /// assertions red.
    #[test]
    fn completed_winston_draft_publishes_no_shared_stack() {
        let mut session = started_winston(2, 4);

        // Paired positive: DURING the draft the same session publishes `Some`,
        // to a player and to a spectator alike.
        assert!(filter_for_player(&session, 0).shared_stack.is_some());
        assert!(filter_for_spectator(&session, SpectatorVisibility::Public)
            .shared_stack
            .is_some());

        let mut steps = 0;
        while session.status == DraftStatus::Drafting {
            steps += 1;
            assert!(steps < 500, "the walk must terminate, not hang");
            let decision = decline_first(stack_of(&session));
            decide(&mut session, decision).expect("the chosen decision was proved legal");
        }
        assert_eq!(session.status, DraftStatus::Deckbuilding);

        // Retained on the SESSION -- the gate is in the projection, not a
        // clearing of state.
        assert!(
            session.shared_stack.is_some(),
            "the completed session keeps its stack as conservation evidence"
        );
        assert!(
            filter_for_player(&session, 0).shared_stack.is_none(),
            "a finished pod must not publish a live-looking legality vector"
        );
        assert!(
            filter_for_spectator(&session, SpectatorVisibility::Omniscient)
                .shared_stack
                .is_none()
        );
        // The advisory chooser is NOT status-gated: it is exercised in the
        // games after the draft, so it survives the transition.
        assert!(filter_for_player(&session, 0).play_first_chooser.is_some());

        // Sibling: a shared-stack session whose stack is missing answers
        // `None` and `NotDrafting` rather than panicking. This is the answer
        // that makes a `DraftKind::ALL` fold over these builders survive by
        // design rather than by luck.
        let mut stackless = started_winston(2, 4);
        stackless.shared_stack = None;
        assert_eq!(stackless.status, DraftStatus::Drafting);
        let view = filter_for_player(&stackless, 0);
        assert!(view.shared_stack.is_none());
        assert!(view.play_first_chooser.is_none());
        for seat in &view.seats {
            assert_eq!(seat.pick_status, PickStatus::NotDrafting);
        }
        assert!(
            filter_for_spectator(&stackless, SpectatorVisibility::Public)
                .shared_stack
                .is_none()
        );
    }

    /// The seat status a shared-stack pod publishes: `Pending` for the one seat
    /// that owes a decision, `Waiting` for every other.
    ///
    /// Leave the pick-and-pass expression in place and every Winston seat
    /// reports `Picked`, because no seat under this distribution ever holds a
    /// `current_pack`. The Premier leg is the paired positive that the
    /// dispatch did not break the kinds that DO pass packs.
    #[test]
    fn shared_stack_seats_are_pending_only_for_the_active_seat() {
        let mut session = started_winston(4, 4);
        for round in 0..2 {
            let active = stack_of(&session).active_seat;
            for view_seat in 0..4u8 {
                // The status is public: every viewer sees the same table.
                let seats = filter_for_player(&session, view_seat).seats;
                for (i, seat) in seats.iter().enumerate() {
                    let expected = if i as u8 == active {
                        PickStatus::Pending
                    } else {
                        PickStatus::Waiting
                    };
                    assert_eq!(
                        seat.pick_status, expected,
                        "round {round}, viewer {view_seat}, seat {i}"
                    );
                    assert_eq!(
                        seat.active_pack_count, 0,
                        "a shared stack has no per-seat pack"
                    );
                }
            }
            let spectator = filter_for_spectator(&session, SpectatorVisibility::Public);
            assert_eq!(
                spectator.seats[usize::from(active)].pick_status,
                PickStatus::Pending
            );
            assert_eq!(
                spectator
                    .seats
                    .iter()
                    .filter(|seat| seat.pick_status == PickStatus::Waiting)
                    .count(),
                3
            );
            // A take ends the turn, so the next round observes a different
            // active seat -- the status must MOVE, not be a constant.
            decide(&mut session, SharedStackPileDecision::Take)
                .expect("a take is legal at a full pile");
            assert_ne!(stack_of(&session).active_seat, active);
        }

        // Paired positive: pick-and-pass still reports the pack-based pair.
        let (mut premier, source) = test_session(4);
        session::apply(&mut premier, DraftAction::StartDraft, Some(&source)).unwrap();
        let statuses: Vec<PickStatus> = filter_for_player(&premier, 0)
            .seats
            .iter()
            .map(|seat| seat.pick_status)
            .collect();
        assert_eq!(statuses, vec![PickStatus::Pending; 4]);
        assert!(!statuses.contains(&PickStatus::Waiting));
    }

    #[test]
    fn pick_clock_classification_covers_all_distributions_and_policies() {
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Traditional, PodPolicy::Competitive),
            PickClockClassification::Timed
        );
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Traditional, PodPolicy::Casual),
            PickClockClassification::Untimed
        );
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Winston, PodPolicy::Competitive),
            PickClockClassification::Timed
        );
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Winston, PodPolicy::Casual),
            PickClockClassification::Untimed
        );
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Sealed, PodPolicy::Competitive),
            PickClockClassification::Inapplicable
        );
        assert_eq!(
            PickClockClassification::for_p2p(DraftKind::Sealed, PodPolicy::Casual),
            PickClockClassification::Inapplicable
        );
        assert_eq!(
            PickClockClassification::from_distribution_and_policy(
                PackDistribution::PickAndPass,
                PickClockPolicy::Fixed {
                    duration_ms: 75_000
                }
            ),
            PickClockClassification::Timed
        );
        assert_eq!(
            PickClockClassification::from_distribution_and_policy(
                PackDistribution::PickAndPass,
                PickClockPolicy::Off
            ),
            PickClockClassification::Untimed
        );
    }

    #[test]
    fn filter_for_player_publishes_pick_clock_for_fifo_and_sealed_and_omits_legacy_pick_phase() {
        // Legacy PickAndPass: reducer does not own an external timer -> None.
        let (legacy, _) = test_session(4);
        assert_eq!(filter_for_player(&legacy, 0).pick_clock, None);

        // Sealed (AllAtOnce): always Inapplicable.
        let (mut sealed, _) = test_session(4);
        sealed.kind = DraftKind::Sealed;
        sealed.config.kind = DraftKind::Sealed;
        assert_eq!(
            filter_for_player(&sealed, 0).pick_clock,
            Some(PickClockClassification::Inapplicable)
        );

        // FIFO timed (Fixed) vs untimed (Off).
        let (mut fifo_timed, _) = test_session(4);
        fifo_timed.config.flow = DraftFlow::FifoAsync;
        fifo_timed.config.clock_policy = DraftClockPolicy::native(Some(60), 0).unwrap();
        assert_eq!(
            filter_for_player(&fifo_timed, 0).pick_clock,
            Some(PickClockClassification::Timed)
        );

        let (mut fifo_untimed, _) = test_session(4);
        fifo_untimed.config.flow = DraftFlow::FifoAsync;
        fifo_untimed.config.clock_policy = DraftClockPolicy::native(Some(0), 0).unwrap();
        assert_eq!(
            filter_for_player(&fifo_untimed, 0).pick_clock,
            Some(PickClockClassification::Untimed)
        );
    }

    #[test]
    fn lobby_source_view_and_visible_pack_set_codes_redact_chaos_and_expand_uniform() {
        let uniform = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["ISD".to_string(), "DKA".to_string()],
            },
        };
        assert_eq!(
            lobby_source_view(&uniform),
            DraftSourceView::Set {
                layout: SetLayoutView::UniformByRound {
                    codes: vec!["ISD".to_string(), "DKA".to_string()],
                },
            }
        );
        assert_eq!(
            visible_pack_set_codes_for_source(&uniform, 3),
            vec!["ISD", "DKA", "DKA"]
        );

        let chaos = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["CMR".to_string(), "CLB".to_string()],
                assignments: vec![vec!["CMR".to_string(); 3]],
            },
        };
        assert_eq!(
            lobby_source_view(&chaos),
            DraftSourceView::Set {
                layout: SetLayoutView::Chaos {
                    candidate_codes: vec!["CMR".to_string(), "CLB".to_string()],
                    current_pack_code: None,
                    completed_own_pack_codes: None,
                    actual_set_codes: None,
                },
            }
        );
        assert!(visible_pack_set_codes_for_source(&chaos, 3).is_empty());

        let cube = DraftSource::Cube {
            id: "custom-cube".to_string(),
            name: "Vintage Cube".to_string(),
        };
        assert_eq!(
            visible_pack_set_codes_for_source(&cube, 4),
            vec!["custom-cube"; 4]
        );
    }

    #[test]
    fn draft_log_hides_other_seats_during_play_and_exposes_all_at_complete() {
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.pod_size = 2;
        config.pack_count = 1;
        config.cards_per_pack = 2;
        let seats = vec![
            DraftSeat::Human {
                player_id: PlayerId(0),
                display_name: "Alice".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 1".to_string(),
            },
        ];
        let mut session = DraftSession::new(config, seats, "LOGVIS".to_string());
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 2,
        };
        // Lobby: no draft_log yet.
        assert!(filter_for_player(&session, 0).draft_log.is_none());

        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Before Pick 1: still None.
        assert!(filter_for_player(&session, 0).draft_log.is_none());

        // Only seat 1 picks first — seat 0 must still get None (no leak!).
        let seat1_card0 = session.current_pack[1].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let seat1_pack0_ids: Vec<String> = session.current_pack[1]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 1,
                card_instance_ids: vec![seat1_card0],
            },
            None,
        )
        .unwrap();
        assert!(
            filter_for_player(&session, 0).draft_log.is_none(),
            "seat 0 has no picks yet and must not see seat 1's log"
        );

        // Seat 0 picks from its own pack — now seat 0 sees ONLY seat 0's pick and cards.
        let seat0_pack0_ids: Vec<String> = session.current_pack[0]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![seat0_pack0_ids[0].clone()],
            },
            None,
        )
        .unwrap();

        // Check every non-Complete status hides seat 1's log from seat 0.
        for status in DraftStatus::ALL {
            if status == DraftStatus::Complete {
                continue;
            }
            let mut probe = session.clone();
            probe.status = status;
            let view = filter_for_player(&probe, 0);
            let log = view
                .draft_log
                .expect("seat 0 has made a pick so its own log is visible");
            assert_eq!(
                log.visibility,
                DraftLogVisibility::OwnSeatUntilComplete,
                "status {status:?} must publish OwnSeatUntilComplete visibility"
            );
            assert_eq!(
                log.seats.iter().map(|s| s.seat_index).collect::<Vec<_>>(),
                vec![0],
                "status {status:?} must expose only viewer's own seat"
            );
            let first_pack = &log.seats[0].packs[0];
            assert_eq!(first_pack.pack_number, 0);
            assert_eq!(first_pack.picks.len(), 1);
            assert_eq!(
                first_pack.picks[0].pack_cards,
                vec![
                    DraftLogPackCardView {
                        instance_id: seat0_pack0_ids[0].clone(),
                        picked: true,
                    },
                    DraftLogPackCardView {
                        instance_id: seat0_pack0_ids[1].clone(),
                        picked: false,
                    },
                ]
            );
            for seat1_only_id in &seat1_pack0_ids {
                assert!(
                    !log.cards.contains_key(seat1_only_id),
                    "status {status:?} must not leak seat 1's unseen card {seat1_only_id} in cards catalog"
                );
            }
            for seat0_id in &seat0_pack0_ids {
                assert!(
                    log.cards.contains_key(seat0_id),
                    "seat 0's own pack card {seat0_id} must resolve"
                );
            }
        }

        // Complete the remaining pick, then mark Complete: all seats are exposed.
        for seat in 0..2u8 {
            let id = session.current_pack[usize::from(seat)].as_ref().unwrap().0[0]
                .instance_id
                .clone();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids: vec![id],
                },
                None,
            )
            .unwrap();
        }
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        let deckbuilding_log = filter_for_player(&session, 0).draft_log.unwrap();
        assert_eq!(
            deckbuilding_log.visibility,
            DraftLogVisibility::OwnSeatUntilComplete
        );
        assert_eq!(
            deckbuilding_log.seats.len(),
            1,
            "Deckbuilding still exposes only viewer's own seat"
        );

        session.status = DraftStatus::Complete;
        let complete_view = filter_for_player(&session, 0);
        let complete_log = complete_view
            .draft_log
            .expect("Complete view exposes full pod draft_log");
        assert_eq!(complete_log.visibility, DraftLogVisibility::AllSeats);
        assert_eq!(
            complete_log
                .seats
                .iter()
                .map(|s| s.seat_index)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(complete_log.seats[0].packs.len(), 1);
        assert_eq!(complete_log.seats[0].packs[0].picks.len(), 2);
        assert_eq!(complete_log.seats[1].packs.len(), 1);
        assert_eq!(complete_log.seats[1].packs[0].picks.len(), 2);
        for id in seat0_pack0_ids.iter().chain(&seat1_pack0_ids) {
            assert!(
                complete_log.cards.contains_key(id),
                "Complete view must resolve every card {id}"
            );
        }
    }

    #[test]
    fn completed_partial_legacy_log_publishes_all_seats_visibility_with_one_seat() {
        // Resumed pre-feature two-seat snapshot where only seat 0 made a pick
        // after upgrade and then the session completed: `seats.len() == 1`, yet
        // `visibility` is `AllSeats` so the UI does not falsely promise unlock.
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.pod_size = 2;
        config.pack_count = 1;
        config.cards_per_pack = 2;
        let mut session = DraftSession::new(config, base.seats, "PARTLOG".to_string());
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 2,
        };
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Simulate pre-feature picks already done before upgrade: seat 1 has no log entries,
        // seat 0 records one final pick, then session reaches Complete.
        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();
        session.status = DraftStatus::Complete;

        let log = filter_for_player(&session, 0)
            .draft_log
            .expect("partial completed log is still projected");
        assert_eq!(log.seats.len(), 1);
        assert_eq!(log.visibility, DraftLogVisibility::AllSeats);
    }

    #[test]
    fn commander_draft_complete_hides_opponent_picks_before_multiplayer_game() {
        let (base, _) = test_session(4);
        let mut config = base.config;
        config.kind = DraftKind::CommanderDraft;
        config.pod_size = 4;
        config.pack_count = 1;
        config.cards_per_pack = 4;
        let seats = (0..4u8)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let mut session = DraftSession::new(config, seats, "CMDRLOG".to_string());
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 4,
        };
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let seat1_pack_ids: Vec<String> = session.current_pack[1]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        // Every seat picks 2 cards (CR 903.13b) so every seat has recorded entries.
        for seat in 0..4u8 {
            let chosen: Vec<String> = session.current_pack[usize::from(seat)]
                .as_ref()
                .unwrap()
                .0
                .iter()
                .take(2)
                .map(|c| c.instance_id.clone())
                .collect();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids: chosen,
                },
                None,
            )
            .unwrap();
        }
        // CommanderDraft transitions straight to Complete after deck submission,
        // BEFORE the multiplayer Commander game is played.
        session.status = DraftStatus::Complete;

        let log = filter_for_player(&session, 0)
            .draft_log
            .expect("viewer still sees own picks in CommanderDraft Complete");
        assert_eq!(log.visibility, DraftLogVisibility::OwnSeatOnly);
        assert_eq!(
            log.seats.iter().map(|s| s.seat_index).collect::<Vec<_>>(),
            vec![0],
            "CommanderDraft Complete must not expose opponents' pick logs before play"
        );
        for opp_id in &seat1_pack_ids {
            assert!(
                !log.cards.contains_key(opp_id),
                "CommanderDraft Complete must not leak seat 1's unseen card {opp_id}"
            );
        }
    }

    #[test]
    fn fifo_draft_log_falls_back_to_retained_fifo_cards_when_removed_ledger_lacks_entry() {
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.flow = DraftFlow::FifoAsync;
        config.pod_size = 2;
        config.pack_count = 1;
        config.cards_per_pack = 3;
        config.selection_policy = DraftSelectionPolicy {
            burns_per_pick: 1,
            discard_threshold: 1,
        };
        let mut session = DraftSession::new_fifo(
            config,
            base.seats,
            "FIFOCAT".to_string(),
            DraftSessionId("fifo-cat".to_string()),
        )
        .unwrap();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 3,
        };
        session::apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1_000).unwrap();

        let prompt_id = session.fifo.as_ref().unwrap().seats[0]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let pack_ids: Vec<String> = session
            .head_pack(0)
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        let seat1_pack_ids: Vec<String> = session
            .head_pack(1)
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 0,
                prompt_id,
                picked_card_instance_ids: vec![pack_ids[0].clone()],
                burned_card_instance_ids: vec![pack_ids[1].clone()],
                effect_card_instance_ids: Vec::new(),
            },
            None,
            1_100,
        )
        .unwrap();
        // Simulate removed_pick_log_cards hitting capacity and omitting a removed card.
        session.removed_pick_log_cards.clear();

        let log = filter_for_player(&session, 0)
            .draft_log
            .expect("seat 0 log resolves via fifo.cards");
        for id in &pack_ids {
            assert!(
                log.cards.contains_key(id),
                "referenced card {id} must resolve from fifo.cards even when omitted from removed_pick_log_cards"
            );
        }
        for unseen_id in &seat1_pack_ids {
            assert!(
                !log.cards.contains_key(unseen_id),
                "unreferenced card {unseen_id} from fifo.cards must never leak"
            );
        }
    }

    #[test]
    fn non_pick_and_pass_formats_omit_draft_log() {
        let winston = started_winston(2, 6);
        assert!(filter_for_player(&winston, 0).draft_log.is_none());

        let (base, _) = test_session(2);
        let mut sealed_config = base.config;
        sealed_config.kind = DraftKind::Sealed;
        sealed_config.pack_count = 6;
        sealed_config.cards_per_pack = 14;
        sealed_config.source = DraftSource::single_set("TST");
        let mut sealed = DraftSession::new(sealed_config, base.seats, "SEALEDLOG".to_string());
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        session::apply(&mut sealed, DraftAction::StartDraft, Some(&source)).unwrap();
        sealed.status = DraftStatus::Complete;
        assert!(filter_for_player(&sealed, 0).draft_log.is_none());
    }
}
