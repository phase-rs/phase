//! The Limited deck workspace's engine-owned decisions.
//!
//! The deck builder arranges exact pool instances and the *virtual additions*
//! (basic lands, a cube's custom addable cards, CR 903.13e commander fillers)
//! a player materializes on top of the pool. Every decision about what those
//! additions may be -- how many more of a name the event authorizes, which
//! saved copies the event no longer permits where they sit, how a suggestion
//! replaces them -- and every fact about what a card IS (its type line, mana
//! value and mana symbols) is answered here, so the display layer only
//! projects the identities it holds and applies the identities it is given.
//!
//! The operations are stateless: they read the request alone (plus the card
//! database for [`analyze_workspace_deck`]), never a draft session, so a P2P
//! guest, a native-server player and a local draft ask them alike.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use engine::database::CardDatabase;
use engine::game::deck_loading::DeckEntry;
use engine::game::deck_validation::GrantableCommanderFiller;
use engine::game::mana_payment::land_subtype_to_mana_type;
use engine::game::mana_sources::{
    mana_type_to_color, static_production_colors, StaticProductionColors,
};
use engine::types::ability::{is_mana_ability, AbilityKind, Effect};
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::mana::{ManaColor, ManaCost};
use serde::{Deserialize, Serialize};

use crate::types::DraftCardInstance;
pub use crate::types::DraftWorkspaceLandKind;
use crate::validation::{
    drafted_copies_outside_deck, remaining_grant_copies, DraftedPoolCopy, BASIC_LAND_NAMES,
    STANDARD_BASIC_LANDS,
};
use crate::view::DraftPoolColorCounts;

/// The most virtual additions one workspace may materialize. Mirrored by the
/// client's structural admission of saved and networked workspaces
/// (`MAX_MATERIALIZED_VIRTUAL_BASICS`); a client test pins the two together.
pub const MAX_MATERIALIZED_VIRTUAL_ADDITIONS: u32 = 1000;

/// Where a virtual addition sits in the workspace. `Unplaced` is a saved copy
/// whose placement is missing; the workspace gives it its default (Deck) seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftWorkspaceZone {
    Deck,
    /// The workspace location for drafted cards outside the Deck and for
    /// virtual additions the player has staged there. The rules sideboard
    /// (CR 100.4b) is the registered submission's drafted copies outside the
    /// main deck (`resolve_deck_registration`), which leaves staged additions
    /// out.
    Pool,
    Unplaced,
}

/// One virtual addition the workspace holds, by its workspace identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceVirtualCopy {
    pub instance_id: String,
    pub name: String,
    pub zone: DraftWorkspaceZone,
}

/// The event's addition authority plus the virtual additions a workspace holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspacePolicyRequest {
    /// Names the event lets a player add in unlimited quantity (the view's
    /// `addable_cards`).
    #[serde(default)]
    pub addable_cards: Vec<String>,
    /// CR 903.13e: the commander fillers the event grants, with their caps.
    #[serde(default)]
    pub grantable_commander_fillers: Vec<GrantableCommanderFiller>,
    #[serde(default)]
    pub virtual_copies: Vec<DraftWorkspaceVirtualCopy>,
    /// The names of the drafted copies in the Deck, one entry per copy.
    #[serde(default)]
    pub drafted_deck: Vec<String>,
    /// CR 205.4c: the Deck's drafted names whose engine-owned `land_kind` is
    /// `Basic`, forwarded from the drafted copies on the view so a P2P guest or
    /// offline workspace recognizes importable basics (such as Barry's Land)
    /// before loading the card database.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deck_basic_lands: Vec<String>,
}

/// How many more copies of an authorized name the workspace may add now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceAdditionCapacity {
    pub name: String,
    /// Already bounded by `DraftWorkspacePolicy::remaining_materialization`.
    pub remaining: u32,
}

/// The Deck's copies of one name, drafted and added together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckCount {
    pub name: String,
    pub count: usize,
    /// CR 205.4c: `Basic` for a name classified by the installed card database
    /// or, without one, by the drafted copies' carried `land_kind` or the
    /// built-in fallback list ([`BASIC_LAND_NAMES`]). `None` means the policy has
    /// no basic-land classification for the name.
    pub land_kind: Option<DraftWorkspaceLandKind>,
}

/// The workspace's addition capabilities, computed AFTER the repair it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspacePolicy {
    /// Every authorized name, in authorization order (addable names, then any
    /// granted name not among them), with its per-name remaining capacity.
    pub addable: Vec<DraftWorkspaceAdditionCapacity>,
    /// Virtual additions the workspace may still materialize across all names.
    /// A batch of additions is bounded by this total and by each name's own
    /// `remaining`.
    pub remaining_materialization: u32,
    /// Retained virtual copies that may sit only in the Deck.
    pub virtual_deck_only_ids: Vec<String>,
    /// Saved virtual copies the event does not permit where they sit; the
    /// workspace removes exactly these (with their placements).
    pub remove_virtual_ids: Vec<String>,
    /// Every name in the Deck with its copy count, in name order. What the Deck
    /// holds, whether or not the event lets the player add more of it.
    pub deck_counts: Vec<DraftWorkspaceDeckCount>,
}

/// CR 903.13e: the event's grants by card name. A name's grant is checked
/// BEFORE the unlimited `addable_cards`, as submission does, so a name listed
/// by both authorities keeps its cap. Where several grants name one card, the
/// first applies. Indexed once, so every per-name lookup below is constant
/// time: the lists arrive from a peer, and no lookup may scan them.
fn grants_by_name(grants: &[GrantableCommanderFiller]) -> HashMap<&str, &GrantableCommanderFiller> {
    let mut by_name = HashMap::with_capacity(grants.len());
    for grant in grants {
        by_name.entry(grant.card_name.as_str()).or_insert(grant);
    }
    by_name
}

/// CR 903.13e: "each player may add up to two cards named The Prismatic Piper
/// to their card pool, but only if those cards are used as the player's
/// commander(s)". An ADDED filler exists only to be a commander, and a
/// commander is a card of the deck, so a virtual filler copy cannot occupy the
/// Pool: a saved one found there is removed. A drafted twin of the same name
/// is an ordinary pool card and never reaches this input.
fn repair_removals<'a>(
    request: &'a DraftWorkspacePolicyRequest,
    grants: &HashMap<&str, &GrantableCommanderFiller>,
) -> HashSet<&'a str> {
    request
        .virtual_copies
        .iter()
        .filter(|copy| {
            copy.zone == DraftWorkspaceZone::Pool && grants.contains_key(copy.name.as_str())
        })
        .map(|copy| copy.instance_id.as_str())
        .collect()
}

fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// CR 205.4c: "Any land with the supertype 'basic' is a basic land."
/// Single typed land classifier shared across drafted copies, workspace policy,
/// deck analysis, and Premier Cube admission.
pub fn land_kind_for_card_type(card_type: &CardType) -> DraftWorkspaceLandKind {
    if !card_type.core_types.contains(&CoreType::Land) {
        DraftWorkspaceLandKind::Nonland
    } else if card_type.supertypes.contains(&Supertype::Basic) {
        DraftWorkspaceLandKind::Basic
    } else {
        DraftWorkspaceLandKind::Nonbasic
    }
}

/// CR 205.1 + CR 205.4a: the land classification of a printed type line
/// ("Basic Snow Land — Forest"), whose supertypes come directly before its card
/// types and whose subtypes follow the em dash. `None` when the line names no
/// card type, as when the pool data has none for the card: the type is unknown
/// then, never guessed. MTGJSON prints each face of a card on its own line.
pub fn land_kind_for_type_line(type_line: &str) -> Option<DraftWorkspaceLandKind> {
    let (types, _subtypes) = type_line.split_once('—').unwrap_or((type_line, ""));
    let mut card_type = CardType::default();
    for word in types.split_whitespace() {
        if let Ok(supertype) = word.parse::<Supertype>() {
            card_type.supertypes.push(supertype);
        } else if let Ok(core_type) = word.parse::<CoreType>() {
            card_type.core_types.push(core_type);
        }
    }
    (!card_type.core_types.is_empty()).then(|| land_kind_for_card_type(&card_type))
}

/// CR 205.4c: whether `card_type` is a basic land.
pub fn is_basic_land_type(card_type: &CardType) -> bool {
    land_kind_for_card_type(card_type) == DraftWorkspaceLandKind::Basic
}

/// CR 205.4c + CR 712.6a + CR 709.4c: whether `name` resolves to a basic land.
/// `DeckEntry::from_resolved_face` supplies the front-face type for double-faced
/// cards and the combined type for split cards, as in deck analysis and cube import.
pub fn is_basic_land_name(db: &CardDatabase, name: &str) -> bool {
    let Some(face) = db.get_face_by_name(name) else {
        return false;
    };
    let entry = DeckEntry::from_resolved_face(db, face, 1);
    is_basic_land_type(entry.off_stack_card_type())
}

/// The workspace's addition capabilities and the repair a saved workspace
/// needs, resolved together so capacity is measured on the repaired workspace.
///
/// Linear in the request's sizes (expected, by hashing): the addable names,
/// grants and virtual copies come from a peer's view, so nothing here scans
/// one list per item of another.
pub fn resolve_workspace_policy(request: &DraftWorkspacePolicyRequest) -> DraftWorkspacePolicy {
    resolve_workspace_policy_with_db(request, None)
}

/// Like [`resolve_workspace_policy`], also consulting an installed card
/// database through [`is_basic_land_name`] (CR 205.4c + CR 712.6a) so policy
/// and [`analyze_workspace_deck`] share one off-stack basic-land rule.
pub fn resolve_workspace_policy_with_db(
    request: &DraftWorkspacePolicyRequest,
    db: Option<&CardDatabase>,
) -> DraftWorkspacePolicy {
    let grants = grants_by_name(&request.grantable_commander_fillers);
    let removed = repair_removals(request, &grants);
    let retained: Vec<&DraftWorkspaceVirtualCopy> = request
        .virtual_copies
        .iter()
        .filter(|copy| !removed.contains(copy.instance_id.as_str()))
        .collect();
    let remaining_materialization =
        MAX_MATERIALIZED_VIRTUAL_ADDITIONS.saturating_sub(count_u32(retained.len()));
    // Retained copies per name, counted once for every granted name's cap.
    let mut retained_by_name: HashMap<&str, usize> = HashMap::new();
    for copy in &retained {
        *retained_by_name.entry(copy.name.as_str()).or_insert(0) += 1;
    }

    // Every authorized name once, in authorization order.
    let mut seen: HashSet<&str> = HashSet::new();
    let names: Vec<&str> = request
        .addable_cards
        .iter()
        .chain(
            request
                .grantable_commander_fillers
                .iter()
                .map(|grant| &grant.card_name),
        )
        .map(String::as_str)
        .filter(|name| seen.insert(name))
        .collect();
    let addable = names
        .into_iter()
        .map(|name| {
            let per_name = match grants.get(name) {
                Some(grant) => {
                    let added = count_u32(retained_by_name.get(name).copied().unwrap_or(0));
                    // An over-cap saved workspace has nothing left to add; the
                    // deck itself is refused at submission by the same seam.
                    remaining_grant_copies(grant, added).unwrap_or(0)
                }
                None => remaining_materialization,
            };
            DraftWorkspaceAdditionCapacity {
                name: name.to_string(),
                remaining: per_name.min(remaining_materialization),
            }
        })
        .collect();

    // An unplaced copy takes its default seat, which is the Deck.
    let mut deck_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for name in request.drafted_deck.iter().chain(
        retained
            .iter()
            .filter(|copy| copy.zone != DraftWorkspaceZone::Pool)
            .map(|copy| &copy.name),
    ) {
        *deck_counts.entry(name.as_str()).or_insert(0) += 1;
    }

    let carried_basic_lands: HashSet<&str> = request
        .deck_basic_lands
        .iter()
        .map(String::as_str)
        .collect();

    DraftWorkspacePolicy {
        addable,
        remaining_materialization,
        deck_counts: deck_counts
            .into_iter()
            .map(|(name, count)| DraftWorkspaceDeckCount {
                name: name.to_string(),
                count,
                land_kind: if let Some(db) = db {
                    // CR 205.4c: the installed card database is authoritative,
                    // so it wins over the `deck_basic_lands` classification the
                    // drafted copies carried from their host.
                    is_basic_land_name(db, name).then_some(DraftWorkspaceLandKind::Basic)
                } else if carried_basic_lands.contains(name) || BASIC_LAND_NAMES.contains(&name) {
                    Some(DraftWorkspaceLandKind::Basic)
                } else {
                    None
                },
            })
            .collect(),
        virtual_deck_only_ids: retained
            .iter()
            .filter(|copy| grants.contains_key(copy.name.as_str()))
            .map(|copy| copy.instance_id.clone())
            .collect(),
        remove_virtual_ids: request
            .virtual_copies
            .iter()
            .filter(|copy| removed.contains(copy.instance_id.as_str()))
            .map(|copy| copy.instance_id.clone())
            .collect(),
    }
}

/// Which virtual additions a suggestion replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftWorkspaceSuggestionMode {
    /// A whole suggested deck: every virtual addition is replaced.
    FullDeck,
    /// Suggested lands: only the standard basic land copies are replaced; a
    /// cube's custom additions and commander fillers stay.
    AutoLands,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceSuggestionRequest {
    pub policy: DraftWorkspacePolicyRequest,
    pub mode: DraftWorkspaceSuggestionMode,
    /// The suggestion's per-name quantities, as the suggester produced them.
    #[serde(default)]
    pub requested: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceAdditionQuantity {
    pub name: String,
    pub count: u32,
}

/// The exact edit that applies a suggestion: remove these virtual copies, then
/// materialize these quantities, all in the Deck.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceSuggestionPlan {
    pub remove_virtual_ids: Vec<String>,
    pub additions: Vec<DraftWorkspaceAdditionQuantity>,
}

/// Plan a suggestion's write through the same authority as interactive adds.
///
/// Repairs first, then replaces the mode's scope. A suggested name is honored
/// only when the event authorizes it as an ordinary (uncapped) addition and it
/// lies in the mode's scope; a granted filler is never a suggested land, since
/// CR 903.13e lets it be added only as a commander. An Auto Lands suggestion
/// naming a basic land the event does not authorize plans only the repair, so
/// the Deck keeps its current lands instead of losing them unreplaced. Quantities are allocated in
/// stable name order under the shared materialization ceiling. A name whose
/// Deck quantity already matches keeps its existing copies rather than being
/// removed and recreated, so an unchanged suggestion plans no edit at all.
pub fn plan_workspace_suggestion(
    request: &DraftWorkspaceSuggestionRequest,
) -> DraftWorkspaceSuggestionPlan {
    let policy = &request.policy;
    let mut removed: Vec<String> = resolve_workspace_policy(policy).remove_virtual_ids;
    // Membership by hashing: the policy's lists arrive from a peer. `removed_ids`
    // mirrors `removed` (which keeps its order) as copies join it.
    let mut removed_ids: HashSet<String> = removed.iter().cloned().collect();
    let addable: HashSet<&str> = policy.addable_cards.iter().map(String::as_str).collect();
    let grants = grants_by_name(&policy.grantable_commander_fillers);
    let in_scope = |name: &str| match request.mode {
        DraftWorkspaceSuggestionMode::FullDeck => true,
        DraftWorkspaceSuggestionMode::AutoLands => STANDARD_BASIC_LANDS.contains(&name),
    };
    let honored =
        |name: &str| in_scope(name) && addable.contains(name) && !grants.contains_key(name);
    // Suggested lands replace the Deck's basics, so a land suggestion naming a
    // basic the event does not authorize -- a color whose basic it offers in no
    // form (CR 305.6) -- plans nothing but the repair: the Deck keeps its
    // current lands rather than losing that color's sources without a
    // replacement. A name outside the mode's scope replaces nothing; it is
    // dropped.
    if request.mode == DraftWorkspaceSuggestionMode::AutoLands
        && request
            .requested
            .iter()
            .any(|(name, count)| *count > 0 && in_scope(name) && !honored(name))
    {
        return DraftWorkspaceSuggestionPlan {
            remove_virtual_ids: removed,
            additions: Vec::new(),
        };
    }
    let wanted: BTreeMap<&str, u32> = request
        .requested
        .iter()
        .filter(|(name, _)| honored(name))
        .map(|(name, count)| (name.as_str(), *count))
        .collect();

    let mut kept: HashMap<&str, u32> = HashMap::new();
    let mut retained = 0u32;
    for copy in &policy.virtual_copies {
        if removed_ids.contains(&copy.instance_id) {
            continue;
        }
        if !in_scope(&copy.name) {
            retained += 1;
            continue;
        }
        // A suggestion puts its additions in the Deck, so a Pool copy is never
        // the copy a suggestion keeps.
        let keepable = copy.zone != DraftWorkspaceZone::Pool
            && wanted.get(copy.name.as_str()).copied().unwrap_or(0)
                > kept.get(copy.name.as_str()).copied().unwrap_or(0);
        if keepable {
            *kept.entry(copy.name.as_str()).or_insert(0) += 1;
            retained += 1;
        } else {
            removed_ids.insert(copy.instance_id.clone());
            removed.push(copy.instance_id.clone());
        }
    }

    let mut available = MAX_MATERIALIZED_VIRTUAL_ADDITIONS.saturating_sub(retained);
    let additions = wanted
        .into_iter()
        .filter_map(|(name, count)| {
            let missing = count.saturating_sub(kept.get(name).copied().unwrap_or(0));
            let count = missing.min(available);
            available -= count;
            (count > 0).then(|| DraftWorkspaceAdditionQuantity {
                name: name.to_string(),
                count,
            })
        })
        .collect();

    DraftWorkspaceSuggestionPlan {
        remove_virtual_ids: removed,
        additions,
    }
}

/// How a deck submission registers its main deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeckRegistrationRoute {
    /// Each drafted main-deck card by its exact copy (an exact-copy route).
    ExactCopies,
    /// The main deck by card name alone (a P2P names-only route: Bo3, a
    /// Commander pod, a NamesOnly host).
    Names,
}

/// One drafted copy of the seat's pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRegistrationCopy {
    pub instance_id: String,
    pub name: String,
}

impl DraftedPoolCopy for DraftRegistrationCopy {
    fn pool_instance_id(&self) -> &str {
        &self.instance_id
    }
}

/// One main-deck slot of a submission, as its submitter knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftRegistrationSlot {
    /// A drafted copy, by its instance.
    Drafted { instance_id: String },
    /// A virtual addition, by its workspace identity.
    Added { instance_id: String, name: String },
    /// A card name alone: what a names-only host receives.
    Named { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRegistrationRequest {
    pub route: DeckRegistrationRoute,
    /// The seat's drafted copies, in pool order.
    #[serde(default)]
    pub pool: Vec<DraftRegistrationCopy>,
    /// The main deck, in submission order.
    #[serde(default)]
    pub main_deck: Vec<DraftRegistrationSlot>,
}

/// A drafted copy the names-only registration counts for an added main-deck copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRegistrationStandIn {
    pub added_instance_id: String,
    pub drafted_instance_id: String,
}

/// The deck a submission registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRegistration {
    /// The main deck's names, in submission order.
    pub main_deck: Vec<String>,
    /// CR 100.4b: the drafted copies outside the registered main deck, by name.
    pub sideboard: Vec<String>,
    /// The same copies, by instance.
    pub sideboard_instance_ids: Vec<String>,
    /// Names route only: which drafted copy each added main-deck copy
    /// registers as. Empty on the exact-copy route.
    pub stand_ins: Vec<DraftRegistrationStandIn>,
}

/// The deck a submission registers -- its main deck and, CR 100.4b ("all cards
/// in a player's card pool not included in their deck are in that player's
/// sideboard"), the drafted copies outside it -- the one authority the P2P host
/// launches with and every export, saved deck and Bo3 sideboarding seed reads.
///
/// A drafted main-deck copy is always its own copy. On the exact-copy route an
/// added copy (or a bare name) accounts for no drafted copy, and the copies
/// outside the deck come from the partition authority an accepted submission
/// uses (`drafted_copies_outside_deck`). On the names
/// route the deck is registered by name alone, which cannot say which copy a
/// name is; this application's convention is that each added copy or bare name
/// accounts for an unclaimed drafted copy of the same card first, in pool
/// order (that copy stands in for an added one), so a names-only main-deck
/// Forest beside a drafted Forest registers as the drafted one. The names
/// route's sideboard groups its copies by name in the order each name first
/// appears in the complete pool (even when that first copy is in the main
/// deck), the order names-only launches have always used.
pub fn resolve_deck_registration(request: &DraftRegistrationRequest) -> DraftRegistration {
    let mut claimed: HashSet<&str> = HashSet::new();
    let pool_ids: HashSet<&str> = request
        .pool
        .iter()
        .map(|copy| copy.instance_id.as_str())
        .collect();
    let names_by_id: HashMap<&str, &str> = request
        .pool
        .iter()
        .map(|copy| (copy.instance_id.as_str(), copy.name.as_str()))
        .collect();
    let mut main_deck = Vec::with_capacity(request.main_deck.len());
    // A drafted slot is its own copy, whatever the route.
    for slot in &request.main_deck {
        match slot {
            DraftRegistrationSlot::Drafted { instance_id } => {
                if pool_ids.contains(instance_id.as_str()) {
                    claimed.insert(instance_id.as_str());
                }
                main_deck.push(
                    names_by_id
                        .get(instance_id.as_str())
                        .copied()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
            DraftRegistrationSlot::Added { name, .. } | DraftRegistrationSlot::Named { name } => {
                main_deck.push(name.clone());
            }
        }
    }
    let mut stand_ins = Vec::new();
    if request.route == DeckRegistrationRoute::Names {
        // Unclaimed drafted copies per name, in pool order.
        let mut unclaimed: HashMap<&str, VecDeque<&str>> = HashMap::new();
        for copy in &request.pool {
            if !claimed.contains(copy.instance_id.as_str()) {
                unclaimed
                    .entry(copy.name.as_str())
                    .or_default()
                    .push_back(copy.instance_id.as_str());
            }
        }
        for slot in &request.main_deck {
            let (name, added) = match slot {
                DraftRegistrationSlot::Drafted { .. } => continue,
                DraftRegistrationSlot::Added { instance_id, name } => {
                    (name.as_str(), Some(instance_id))
                }
                DraftRegistrationSlot::Named { name } => (name.as_str(), None),
            };
            let Some(drafted) = unclaimed
                .get_mut(name)
                .and_then(|copies| copies.pop_front())
            else {
                continue;
            };
            claimed.insert(drafted);
            if let Some(added) = added {
                stand_ins.push(DraftRegistrationStandIn {
                    added_instance_id: added.clone(),
                    drafted_instance_id: drafted.to_string(),
                });
            }
        }
    }
    // CR 100.4b: membership through the authority a submission's accepted
    // partition uses, so an exported or saved deck and the accepted deck hold
    // the same copies outside the main deck.
    let outside = drafted_copies_outside_deck(&request.pool, claimed.iter().copied());
    let ordered: Vec<&DraftRegistrationCopy> = match request.route {
        DeckRegistrationRoute::ExactCopies => outside,
        DeckRegistrationRoute::Names => {
            // Grouped by name, groups in the order each name first appears in
            // the complete pool -- a name whose first copy is in the main deck
            // keeps its place -- then filled with that name's unclaimed copies
            // (by hashing: the pool may arrive from a peer).
            let mut order: Vec<&str> = Vec::new();
            let mut groups: HashMap<&str, Vec<&DraftRegistrationCopy>> = HashMap::new();
            for copy in &request.pool {
                groups.entry(copy.name.as_str()).or_insert_with(|| {
                    order.push(copy.name.as_str());
                    Vec::new()
                });
            }
            for copy in outside {
                groups.entry(copy.name.as_str()).or_default().push(copy);
            }
            order
                .into_iter()
                .flat_map(|name| groups.remove(name).unwrap_or_default())
                .collect()
        }
    };
    DraftRegistration {
        main_deck,
        sideboard: ordered.iter().map(|copy| copy.name.clone()).collect(),
        sideboard_instance_ids: ordered
            .iter()
            .map(|copy| copy.instance_id.clone())
            .collect(),
        stand_ins,
    }
}

/// What the workspace's Deck holds, plus the additions the event authorizes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckRequest {
    /// The physical pool instances placed in the Deck.
    #[serde(default)]
    pub physical_deck: Vec<DraftCardInstance>,
    /// Actual board positions, including manual placements and custom sorts.
    #[serde(default)]
    pub deck_columns: HashMap<String, usize>,
    /// The virtual additions placed in the Deck (or awaiting their default
    /// Deck seat).
    #[serde(default)]
    pub virtual_deck: Vec<DraftWorkspaceVirtualCopy>,
    /// Every name the event authorizes the player to add.
    #[serde(default)]
    pub authorized_addition_names: Vec<String>,
}

/// An authorized addition's engine classification. Every field is `None` when
/// the card database does not know the name: the row stays addable, but
/// nothing about it is invented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceAddition {
    pub name: String,
    pub card_type: Option<CardType>,
    /// CR 205.4c: a land with the Basic supertype.
    pub basic_land: Option<bool>,
    pub land: Option<bool>,
    /// CR 205.4a: the Snow supertype.
    pub snow: Option<bool>,
    /// Colored mana this land can produce as far as the card alone tells,
    /// WUBRG (CR 105.1 + CR 305.6 + CR 605.1a), with the scope of
    /// [`DraftWorkspaceDeckStatistics::color_sources`]. All-false for nonlands
    /// and colorless-only lands; `None` when unresolved.
    pub mana_colors: Option<[bool; 5]>,
    /// Default two-row mana-value stack for an authorized spell.
    pub spell_stack: Option<DraftSpellStack>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSpellStack {
    pub row: usize,
    /// Uncapped mana value. The board clamps this to its current width.
    pub column: usize,
}

/// One card-type row of the deck statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceTypeRow {
    pub core_type: CoreType,
    pub count: usize,
}

/// The deck's statistics, available only when every Deck instance resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckStatistics {
    pub lands: usize,
    pub spells: usize,
    /// CR 205.4c: Basic is a supertype, so basic lands are their own count
    /// rather than a card-type row.
    pub basic_lands: usize,
    /// Nonland cards by mana value: 0, 1, 2, 3, 4, 5 and 6-or-more.
    pub curve: [usize; 7],
    /// The nonland cards' mean mana value; 0.0 when the deck has none.
    pub mean_mana_value: f64,
    /// Card counts per type, in the builder's row order. A card of several
    /// types (CR 205.2b) counts once in each of its rows.
    pub type_rows: Vec<DraftWorkspaceTypeRow>,
    /// Mana symbols of each color across the deck's mana costs, WUBRG.
    pub color_pips: [usize; 5],
    /// Lands able to produce each color of mana as far as each card alone
    /// tells, WUBRG (CR 105.1 + CR 305.6 + CR 605.1a). A land able to produce
    /// several colors counts once in each of those colors, and one that makes a
    /// chosen color (CR 105.4) in all five. A color the card names under a
    /// condition counts too (River of Tears).
    ///
    /// Not every source the deck has: mana from a triggered ability (Crumbling
    /// Vestige), a color the card leaves to other cards (CR 106.7: Reflecting
    /// Pool, Exotic Orchard), a commander's color identity (Command Tower) or
    /// other game state is not counted. A display must say so beside the counts.
    pub color_sources: [usize; 5],
    /// Cards of each color across the analyzed set (multicolor counts once per color).
    #[serde(default)]
    pub color_counts: DraftPoolColorCounts,
}

/// A section of the Deck's listing, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftWorkspaceDeckSectionKind {
    Creatures,
    NoncreatureSpells,
    /// CR 300.2a + CR 305.9: an object that is both a land and another card
    /// type can be played only as a land, never cast as a spell, so an
    /// artifact land or a land creature lists here, as the statistics count it.
    Lands,
    /// Copies the card database could not classify.
    Unresolved,
}

/// Every copy of one name in one section of the Deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckRow {
    pub name: String,
    /// The row's copies: physical copies in request order, then virtual ones.
    pub instance_ids: Vec<String>,
    /// How many copies the row holds.
    pub count: usize,
    /// CR 202.3d + CR 709.4b + CR 712.6a: the whole card's off-stack mana
    /// value; `None` for an unresolved row.
    pub mana_value: Option<u32>,
    /// Off-stack colors, in the same notation as the pool.
    pub colors: Vec<String>,
    /// Absent only when the card could not be resolved.
    pub land_kind: Option<DraftWorkspaceLandKind>,
    /// As [`DraftWorkspaceAddition::mana_colors`]: a drafted land the event does
    /// not let the player add has no addition entry to read them from.
    pub mana_colors: Option<[bool; 5]>,
}

/// One section of the Deck's listing: its rows in order and its copy count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckSection {
    pub kind: DraftWorkspaceDeckSectionKind,
    /// Rows by mana value, then name (an unresolved section by name).
    pub rows: Vec<DraftWorkspaceDeckRow>,
    /// Copies across the section's rows.
    pub count: usize,
}

/// The engine's reading of a workspace's Deck.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftWorkspaceDeckAnalysis {
    /// One entry per authorized addition name, in request order.
    pub additions: Vec<DraftWorkspaceAddition>,
    /// The Deck's card count, known whether or not every card resolved.
    pub total: usize,
    /// Deck instances (physical and virtual) that are basic lands.
    pub basic_land_ids: Vec<String>,
    /// Physical Deck instances resolved as anything but a basic land.
    pub nonbasic_physical_deck_ids: Vec<String>,
    /// Virtual additions in the Deck resolved as anything but a basic land:
    /// what Clear removes. An addition the player staged in the Pool is never
    /// Clear's -- Clear empties the Deck -- and a CR 903.13e filler displaced
    /// there is repaired by the workspace policy, not here.
    pub removable_virtual_ids: Vec<String>,
    /// Deck instances the card database could not classify.
    pub unresolved_ids: Vec<String>,
    /// `None` whenever a Deck instance is unresolved.
    pub statistics: Option<DraftWorkspaceDeckStatistics>,
    /// The Deck's copies (physical and virtual) in the builder's sections, in
    /// display order; empty sections are left out. Every layout that lists
    /// the Deck renders exactly these rows and counts.
    pub sections: Vec<DraftWorkspaceDeckSection>,
    /// CR 205.2b + CR 300.2a: every Deck copy that is a land, whatever its
    /// other card types: the copies a layout shows among its lands.
    pub land_ids: Vec<String>,
    pub basic_land_count: usize,
    /// Sparse (column, visible copies) pairs. Lands appear in the rail.
    pub stack_counts: Vec<(usize, usize)>,
    /// Arrangement input only. Never part of the physical pool.
    pub virtual_spells: Vec<DraftCardInstance>,
    /// Projected main-deck copies (physical and virtual) ready for sample-hand
    /// goldfishing so the frontend never reconstructs a deck from partitions.
    pub sample_deck: Vec<crate::sample_hand::SampleDeckCard>,
}

/// The builder's type rows, in display order.
const TYPE_ROWS: [CoreType; 7] = [
    CoreType::Land,
    CoreType::Sorcery,
    CoreType::Creature,
    CoreType::Planeswalker,
    CoreType::Artifact,
    CoreType::Enchantment,
    CoreType::Instant,
];

/// Signed card-count delta per WUBRG color between base and projected pools.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoolColorDeltas {
    pub white: i32,
    pub blue: i32,
    pub black: i32,
    pub red: i32,
    pub green: i32,
}

/// Signed count delta for one workspace section (`Creatures`, `NoncreatureSpells`, `Lands`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftWorkspaceSectionDelta {
    pub kind: DraftWorkspaceDeckSectionKind,
    pub delta: i32,
}

/// Engine-computed signed impact of committing a candidate pick onto the pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftPickPreviewImpact {
    /// Signed change in nonland spell count per mana-value bucket (0, 1, 2, 3, 4, 5, 6+).
    pub curve_deltas: [i32; 7],
    /// Signed change in card count per display section (creatures, noncreature_spells, lands).
    pub section_deltas: Vec<DraftWorkspaceSectionDelta>,
    /// Signed change in card count per WUBRG color (multicolor counts once per color).
    pub color_deltas: DraftPoolColorDeltas,
    /// Projected mean mana value after the pick.
    pub mean_mana_value: f64,
    /// Signed change in mean mana value (`projected - base`).
    pub mean_mana_value_delta: f64,
}

/// Request to project a candidate pick (including any activated draft-effect
/// cards that leave the pool as instructed by their abilities) onto the drafter's pool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickPreviewRequest {
    /// Cards currently in the drafter's pool.
    #[serde(default)]
    pub pool: Vec<DraftCardInstance>,
    /// Candidate pack card(s) under consideration before committing.
    #[serde(default)]
    pub candidate_cards: Vec<DraftCardInstance>,
    /// Activated draft-effect card instance IDs in `pool` that leave the pool
    /// when this pick commits, as their abilities instruct.
    /// Name one only when `candidate_cards` is a complete effect pick:
    /// `pick_pass::selection_requirements` sizes that pick from the session,
    /// which this stateless projection does not read.
    #[serde(default)]
    pub activated_effect_ids: Vec<String>,
}

/// Engine projection of a candidate pick against the current pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftPickPreviewAnalysis {
    /// Full analysis of the projected pool after applying the pick transition.
    /// `None` when the requested effect transition is invalid against `pool`.
    pub projected: Option<DraftWorkspaceDeckAnalysis>,
    /// Signed impact between the current pool and the projected pool.
    /// `None` when the effect transition is invalid or when either pool has unresolved cards.
    pub impact: Option<DraftPickPreviewImpact>,
}

/// A card's off-stack characteristics, read through the engine's authorities.
struct ResolvedCard {
    card_type: CardType,
    mana_value: u32,
    mana_costs: Vec<ManaCost>,
    colors: Vec<ManaColor>,
    /// Colored mana this land can produce as far as the card alone tells
    /// (`land_mana_colors`), WUBRG. Always all-false for nonlands.
    land_mana_colors: [bool; 5],
}

impl ResolvedCard {
    fn curve_bucket(&self) -> usize {
        usize::try_from(self.mana_value).map_or(6, |value| value.min(6))
    }

    fn spell_stack(&self) -> Option<DraftSpellStack> {
        let row = match deck_section_kind(self) {
            DraftWorkspaceDeckSectionKind::Creatures => 0,
            DraftWorkspaceDeckSectionKind::NoncreatureSpells => 1,
            DraftWorkspaceDeckSectionKind::Lands | DraftWorkspaceDeckSectionKind::Unresolved => {
                return None
            }
        };
        Some(DraftSpellStack {
            row,
            column: self.mana_value as usize,
        })
    }

    fn is_land(&self) -> bool {
        self.card_type.core_types.contains(&CoreType::Land)
    }

    /// CR 205.4c: "Any land with the supertype 'basic' is a basic land."
    fn is_basic_land(&self) -> bool {
        is_basic_land_type(&self.card_type)
    }
}

/// Colored mana a land's off-stack face can produce, WUBRG, as far as the card
/// alone tells. CR 305.6 covers intrinsic basic-land-type mana abilities;
/// CR 605.1a covers explicit activated mana abilities on the land. Nonlands
/// return all-false.
///
/// Each ability is read through its whole effect sequence: River of Tears'
/// "add {B} instead" is a continuation of its "Add {U}". CR 105.4: a chosen
/// color may be any of the five, so it counts for each of them. A color the card
/// does not name, leaving it to game state (Reflecting Pool, Exotic Orchard,
/// Command Tower), is not counted, and the statistic says so where it is shown.
fn land_mana_colors(card_type: &CardType, face: &CardFace) -> [bool; 5] {
    if !card_type.core_types.contains(&CoreType::Land) {
        return [false; 5];
    }
    let mut colors = [false; 5];
    let mut mark = |color: ManaColor| {
        if let Some(index) = ManaColor::ALL
            .iter()
            .position(|&candidate| candidate == color)
        {
            colors[index] = true;
        }
    };
    for subtype in &card_type.subtypes {
        if let Some(mana_type) = land_subtype_to_mana_type(subtype) {
            if let Some(color) = mana_type_to_color(mana_type) {
                mark(color);
            }
        }
    }
    for ability in &face.abilities {
        if ability.kind != AbilityKind::Activated || !is_mana_ability(ability) {
            continue;
        }
        let mut cursor = Some(ability);
        while let Some(node) = cursor {
            if let Effect::Mana { produced, .. } = &*node.effect {
                match static_production_colors(produced) {
                    StaticProductionColors::Concrete(colors) => {
                        colors.into_iter().for_each(&mut mark);
                    }
                    StaticProductionColors::Chosen => {
                        ManaColor::ALL.into_iter().for_each(&mut mark);
                    }
                    StaticProductionColors::StateDependent => {}
                }
            }
            cursor = node.sub_ability.as_deref();
        }
    }
    colors
}

/// CR 712.6a + CR 202.3d + CR 709.4b + CR 709.4c: resolve `name` as the whole
/// card it names, off the battlefield and stack, the way deck admission does:
/// the engine's deck entry carries the whole card's off-stack type line, mana
/// value and mana symbols from one off-stack authority, so a double-faced card
/// named by its back face reads as its front face, and a split card reports
/// its combined mana value, both halves' mana costs and both halves' card types.
fn resolve_card(db: &CardDatabase, name: &str) -> Option<ResolvedCard> {
    let face = db.get_face_by_name(name)?;
    let entry = DeckEntry::from_resolved_face(db, face, 1);
    let card_type = entry.off_stack_card_type().clone();
    let land_mana_colors = land_mana_colors(&card_type, entry.off_stack_face());
    Some(ResolvedCard {
        card_type,
        mana_value: entry.off_stack_mana_value(),
        mana_costs: entry.off_stack_mana_costs().to_vec(),
        colors: db.off_stack_colors_for_face(entry.off_stack_face()),
        land_mana_colors,
    })
}

/// Classify the workspace's Deck (its physical and virtual copies) against the
/// card database. Physical copies resolve by their canonical
/// draft name; the printing is provenance and never changes what a card is.
pub fn analyze_workspace_deck(
    db: &CardDatabase,
    request: &DraftWorkspaceDeckRequest,
) -> DraftWorkspaceDeckAnalysis {
    let mut cache: HashMap<&str, Option<ResolvedCard>> = HashMap::new();
    let names = request
        .physical_deck
        .iter()
        .map(|card| card.name.as_str())
        .chain(request.virtual_deck.iter().map(|copy| copy.name.as_str()))
        .chain(request.authorized_addition_names.iter().map(String::as_str));
    for name in names {
        cache.entry(name).or_insert_with(|| resolve_card(db, name));
    }
    let lookup = |name: &str| cache.get(name).and_then(Option::as_ref);

    let additions = request
        .authorized_addition_names
        .iter()
        .map(|name| match lookup(name) {
            Some(card) => DraftWorkspaceAddition {
                name: name.clone(),
                card_type: Some(card.card_type.clone()),
                basic_land: Some(card.is_basic_land()),
                land: Some(card.is_land()),
                spell_stack: card.spell_stack(),
                snow: Some(card.card_type.supertypes.contains(&Supertype::Snow)),
                mana_colors: Some(card.land_mana_colors),
            },
            None => DraftWorkspaceAddition {
                name: name.clone(),
                card_type: None,
                basic_land: None,
                land: None,
                snow: None,
                mana_colors: None,
                spell_stack: None,
            },
        })
        .collect();

    let deck: Vec<(&str, &str)> = request
        .physical_deck
        .iter()
        .map(|card| (card.instance_id.as_str(), card.name.as_str()))
        .chain(
            request
                .virtual_deck
                .iter()
                .map(|copy| (copy.instance_id.as_str(), copy.name.as_str())),
        )
        .collect();

    let mut basic_land_ids = Vec::new();
    let mut unresolved_ids = Vec::new();
    let mut resolved_deck = Vec::new();
    for (instance_id, name) in &deck {
        match lookup(name) {
            Some(card) => {
                if card.is_basic_land() {
                    basic_land_ids.push(instance_id.to_string());
                }
                resolved_deck.push(card);
            }
            None => unresolved_ids.push(instance_id.to_string()),
        }
    }
    let nonbasic_physical_deck_ids = request
        .physical_deck
        .iter()
        .filter(|card| lookup(&card.name).is_some_and(|resolved| !resolved.is_basic_land()))
        .map(|card| card.instance_id.clone())
        .collect();
    let deck_resolved = unresolved_ids.is_empty();
    let removable_virtual_ids = request
        .virtual_deck
        .iter()
        .filter(|copy| lookup(&copy.name).is_some_and(|card| !card.is_basic_land()))
        .map(|copy| copy.instance_id.clone())
        .collect();

    let statistics = deck_resolved.then(|| deck_statistics(&resolved_deck));
    let land_ids = deck
        .iter()
        .filter(|(_, name)| lookup(name).is_some_and(ResolvedCard::is_land))
        .map(|(instance_id, _)| instance_id.to_string())
        .collect();
    let sections = deck_sections(&deck, lookup);
    let mut stack_counts = BTreeMap::new();
    for (id, name) in &deck {
        if !lookup(name).is_some_and(ResolvedCard::is_land) {
            if let Some(&column) = request.deck_columns.get(*id) {
                *stack_counts.entry(column).or_default() += 1;
            }
        }
    }
    let virtual_spells = request
        .virtual_deck
        .iter()
        .filter_map(|copy| {
            let card = lookup(&copy.name).filter(|card| !card.is_land())?;
            Some(DraftCardInstance {
                instance_id: copy.instance_id.clone(),
                name: copy.name.clone(),
                cmc: u8::try_from(card.mana_value).unwrap_or(u8::MAX),
                colors: crate::cube::mana_color_letters(&card.colors),
                type_line: crate::cube::type_line(&card.card_type),
                land_kind: Some(land_kind_for_card_type(&card.card_type)),
                rarity: String::new(),
                set_code: String::new(),
                collector_number: String::new(),
                printing: None,
                draft_effect: None,
            })
        })
        .collect();

    let sample_deck = request
        .physical_deck
        .iter()
        .map(|card| crate::sample_hand::SampleDeckCard {
            instance_id: card.instance_id.clone(),
            name: card.name.clone(),
            set_code: Some(card.set_code.clone()),
            collector_number: Some(card.collector_number.clone()),
            printing: card.printing.clone(),
        })
        .chain(
            request
                .virtual_deck
                .iter()
                .map(|copy| crate::sample_hand::SampleDeckCard {
                    instance_id: copy.instance_id.clone(),
                    name: copy.name.clone(),
                    set_code: None,
                    collector_number: None,
                    printing: None,
                }),
        )
        .collect();

    DraftWorkspaceDeckAnalysis {
        additions,
        total: deck.len(),
        basic_land_count: basic_land_ids.len(),
        stack_counts: stack_counts.into_iter().collect(),
        virtual_spells,
        sample_deck,
        basic_land_ids,
        nonbasic_physical_deck_ids,
        removable_virtual_ids,
        unresolved_ids,
        statistics,
        sections,
        land_ids,
    }
}

/// The section a resolved card lists in.
fn deck_section_kind(card: &ResolvedCard) -> DraftWorkspaceDeckSectionKind {
    // CR 300.2a + CR 305.9: a land of any other type too is played only as a
    // land, so the Land type decides first.
    if card.is_land() {
        DraftWorkspaceDeckSectionKind::Lands
    } else if card.card_type.core_types.contains(&CoreType::Creature) {
        DraftWorkspaceDeckSectionKind::Creatures
    } else {
        DraftWorkspaceDeckSectionKind::NoncreatureSpells
    }
}

/// The Deck's `(instance id, name)` copies, physical then virtual, grouped
/// into sections of one row per name, each section's rows by mana value and
/// then name.
fn deck_sections<'a>(
    deck: &[(&str, &'a str)],
    lookup: impl Fn(&str) -> Option<&'a ResolvedCard>,
) -> Vec<DraftWorkspaceDeckSection> {
    const ORDER: [DraftWorkspaceDeckSectionKind; 4] = [
        DraftWorkspaceDeckSectionKind::Creatures,
        DraftWorkspaceDeckSectionKind::NoncreatureSpells,
        DraftWorkspaceDeckSectionKind::Lands,
        DraftWorkspaceDeckSectionKind::Unresolved,
    ];
    let mut rows: BTreeMap<(usize, &str), DraftWorkspaceDeckRow> = BTreeMap::new();
    for &(instance_id, name) in deck {
        let card = lookup(name);
        let kind = card.map_or(DraftWorkspaceDeckSectionKind::Unresolved, deck_section_kind);
        let section = ORDER
            .iter()
            .position(|candidate| *candidate == kind)
            .expect("the section order lists every kind");
        let row = rows
            .entry((section, name))
            .or_insert_with(|| DraftWorkspaceDeckRow {
                name: name.to_string(),
                instance_ids: Vec::new(),
                count: 0,
                mana_value: card.map(|card| card.mana_value),
                colors: card
                    .map(|card| crate::cube::mana_color_letters(&card.colors))
                    .unwrap_or_default(),
                land_kind: card.map(|card| land_kind_for_card_type(&card.card_type)),
                mana_colors: card.map(|card| card.land_mana_colors),
            });
        row.instance_ids.push(instance_id.to_string());
        row.count += 1;
    }
    ORDER
        .iter()
        .enumerate()
        .filter_map(|(section, &kind)| {
            let mut section_rows: Vec<DraftWorkspaceDeckRow> = rows
                .range((section, "")..(section + 1, ""))
                .map(|(_, row)| row.clone())
                .collect();
            if section_rows.is_empty() {
                return None;
            }
            section_rows.sort_by(|left, right| {
                left.mana_value
                    .cmp(&right.mana_value)
                    .then_with(|| left.name.cmp(&right.name))
            });
            Some(DraftWorkspaceDeckSection {
                kind,
                count: section_rows.iter().map(|row| row.count).sum(),
                rows: section_rows,
            })
        })
        .collect()
}

fn deck_statistics(deck: &[&ResolvedCard]) -> DraftWorkspaceDeckStatistics {
    let mut curve = [0usize; 7];
    let mut mana_value_sum = 0u64;
    let mut spells = 0usize;
    let mut color_pips = [0usize; 5];
    let mut color_sources = [0usize; 5];
    let mut color_counts = DraftPoolColorCounts::default();
    for card in deck {
        for &color in &card.colors {
            match color {
                ManaColor::White => color_counts.white += 1,
                ManaColor::Blue => color_counts.blue += 1,
                ManaColor::Black => color_counts.black += 1,
                ManaColor::Red => color_counts.red += 1,
                ManaColor::Green => color_counts.green += 1,
            }
        }
        // CR 709.4b: a split card's symbols are read from each half's cost.
        // A hybrid symbol shows each of its colors; a Phyrexian or monocolored
        // symbol its one color.
        for cost in &card.mana_costs {
            if let ManaCost::Cost { shards, .. } = cost {
                for shard in shards {
                    for (index, color) in ManaColor::ALL.into_iter().enumerate() {
                        if shard.contributes_to(color) {
                            color_pips[index] += 1;
                        }
                    }
                }
            }
        }
        if card.is_land() {
            for (index, produces) in card.land_mana_colors.into_iter().enumerate() {
                if produces {
                    color_sources[index] += 1;
                }
            }
            continue;
        }
        spells += 1;
        mana_value_sum += u64::from(card.mana_value);
        curve[card.curve_bucket()] += 1;
    }
    let mean_mana_value = if spells == 0 {
        0.0
    } else {
        mana_value_sum as f64 / spells as f64
    };
    DraftWorkspaceDeckStatistics {
        lands: deck.len() - spells,
        spells,
        basic_lands: deck.iter().filter(|card| card.is_basic_land()).count(),
        curve,
        mean_mana_value,
        type_rows: TYPE_ROWS
            .into_iter()
            .map(|core_type| DraftWorkspaceTypeRow {
                core_type,
                count: deck
                    .iter()
                    .filter(|card| card.card_type.core_types.contains(&core_type))
                    .count(),
            })
            .collect(),
        color_pips,
        color_sources,
        color_counts,
    }
}

fn signed_delta(projected: usize, base: usize) -> i32 {
    let projected = i64::try_from(projected).unwrap_or(i64::MAX);
    let base = i64::try_from(base).unwrap_or(i64::MAX);
    i32::try_from(projected - base).unwrap_or(if projected >= base {
        i32::MAX
    } else {
        i32::MIN
    })
}

fn section_count(
    analysis: &DraftWorkspaceDeckAnalysis,
    kind: DraftWorkspaceDeckSectionKind,
) -> usize {
    analysis
        .sections
        .iter()
        .find(|section| section.kind == kind)
        .map_or(0, |section| section.count)
}

/// Project committing `candidate_cards` (and returning any
/// `activated_effect_ids` from `pool` back to the pack) using the same pool-change
/// transition as the pick reducers, returning the projected analysis and signed
/// curve, section, color, and mean-mana-value deltas.
pub fn analyze_pick_preview(
    db: &CardDatabase,
    request: &DraftPickPreviewRequest,
) -> DraftPickPreviewAnalysis {
    let mut projected_pool = request.pool.clone();
    if crate::pick_pass::apply_pool_pick_transition(
        &mut projected_pool,
        request.candidate_cards.clone(),
        &request.activated_effect_ids,
    )
    .is_err()
    {
        return DraftPickPreviewAnalysis {
            projected: None,
            impact: None,
        };
    }

    let base = analyze_workspace_deck(
        db,
        &DraftWorkspaceDeckRequest {
            physical_deck: request.pool.clone(),
            ..Default::default()
        },
    );
    let projected = analyze_workspace_deck(
        db,
        &DraftWorkspaceDeckRequest {
            physical_deck: projected_pool,
            ..Default::default()
        },
    );

    let impact = match (&base.statistics, &projected.statistics) {
        (Some(base_stats), Some(projected_stats)) => {
            let curve_deltas = std::array::from_fn(|index| {
                signed_delta(projected_stats.curve[index], base_stats.curve[index])
            });
            const PREVIEW_SECTIONS: [DraftWorkspaceDeckSectionKind; 3] = [
                DraftWorkspaceDeckSectionKind::Creatures,
                DraftWorkspaceDeckSectionKind::NoncreatureSpells,
                DraftWorkspaceDeckSectionKind::Lands,
            ];
            let section_deltas = PREVIEW_SECTIONS
                .into_iter()
                .map(|kind| DraftWorkspaceSectionDelta {
                    kind,
                    delta: signed_delta(
                        section_count(&projected, kind),
                        section_count(&base, kind),
                    ),
                })
                .collect();
            let color_deltas = DraftPoolColorDeltas {
                white: signed_delta(
                    projected_stats.color_counts.white,
                    base_stats.color_counts.white,
                ),
                blue: signed_delta(
                    projected_stats.color_counts.blue,
                    base_stats.color_counts.blue,
                ),
                black: signed_delta(
                    projected_stats.color_counts.black,
                    base_stats.color_counts.black,
                ),
                red: signed_delta(
                    projected_stats.color_counts.red,
                    base_stats.color_counts.red,
                ),
                green: signed_delta(
                    projected_stats.color_counts.green,
                    base_stats.color_counts.green,
                ),
            };
            Some(DraftPickPreviewImpact {
                curve_deltas,
                section_deltas,
                color_deltas,
                mean_mana_value: projected_stats.mean_mana_value,
                mean_mana_value_delta: projected_stats.mean_mana_value - base_stats.mean_mana_value,
            })
        }
        _ => None,
    };

    DraftPickPreviewAnalysis {
        projected: Some(projected),
        impact,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DeckAddableCards;
    use crate::validation::{validate_limited_deck, LimitedDeckError};
    use engine::parser::oracle::draft_effect_from_oracle_text;
    use serde_json::{json, Value};

    const PIPER: &str = "The Prismatic Piper";
    const FACELESS: &str = "Faceless One";

    fn copy(id: &str, name: &str, zone: DraftWorkspaceZone) -> DraftWorkspaceVirtualCopy {
        DraftWorkspaceVirtualCopy {
            instance_id: id.to_string(),
            name: name.to_string(),
            zone,
        }
    }

    fn grant(name: &str, max_copies: u32) -> GrantableCommanderFiller {
        GrantableCommanderFiller {
            card_name: name.to_string(),
            max_copies,
        }
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn capacity(policy: &DraftWorkspacePolicy, name: &str) -> Option<u32> {
        policy
            .addable
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.remaining)
    }

    /// A peer-sized request: `count` distinct addable names, as many grants
    /// (every other one naming an addable card, the rest new names), and a
    /// full workspace of virtual copies spread over the granted names.
    fn peer_sized_request(count: usize) -> DraftWorkspacePolicyRequest {
        let addable_cards: Vec<String> =
            (0..count).map(|index| format!("Card {index:06}")).collect();
        let grantable_commander_fillers = (0..count)
            .map(|index| {
                let name = if index % 2 == 0 {
                    format!("Card {index:06}")
                } else {
                    format!("Granted {index:06}")
                };
                grant(&name, 2)
            })
            .collect();
        let virtual_copies = (0..MAX_MATERIALIZED_VIRTUAL_ADDITIONS as usize)
            .map(|index| {
                let zone = if index % 10 == 0 {
                    DraftWorkspaceZone::Pool
                } else {
                    DraftWorkspaceZone::Deck
                };
                copy(
                    &format!("v{index}"),
                    &format!("Card {:06}", (index * 2) % count),
                    zone,
                )
            })
            .collect();
        DraftWorkspacePolicyRequest {
            addable_cards,
            grantable_commander_fillers,
            virtual_copies,
            ..Default::default()
        }
    }

    // A P2P host supplies `addable_cards`, the grants and the saved copies, so
    // the policy, the suggestion plan and the analysis' name index must stay
    // near-linear in them: 60,000 distinct names and 60,000 grants would take
    // the old pairwise dedup and per-name grant scans billions of comparisons
    // (minutes); hashing answers in well under a second even unoptimized.
    #[test]
    fn policy_and_suggestion_stay_near_linear_in_peer_supplied_lists() {
        const COUNT: usize = 60_000;
        let request = peer_sized_request(COUNT);
        let started = std::time::Instant::now();

        let policy = resolve_workspace_policy(&request);
        // Every distinct name once: the addable names, then the granted names
        // not among them.
        assert_eq!(policy.addable.len(), COUNT + COUNT / 2);
        assert_eq!(policy.addable[0].name, "Card 000000");
        assert_eq!(policy.addable[COUNT].name, "Granted 000001");
        // CR 903.13e: the Pool copies of granted names are repaired away; the
        // Deck copies stay Deck-only.
        assert_eq!(policy.remove_virtual_ids.len(), 100);
        assert_eq!(policy.virtual_deck_only_ids.len(), 900);
        // "Card 000002" is granted (cap 2) and holds one retained Deck copy.
        assert_eq!(capacity(&policy, "Card 000002"), Some(1));

        let plan = plan_workspace_suggestion(&DraftWorkspaceSuggestionRequest {
            policy: request,
            mode: DraftWorkspaceSuggestionMode::FullDeck,
            requested: (0..COUNT)
                .map(|index| (format!("Card {index:06}"), 1))
                .collect(),
        });
        // Only the ungranted addable names are suggestible.
        assert!(plan
            .additions
            .iter()
            .all(|addition| addition.name.ends_with(['1', '3', '5', '7', '9'])));

        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "peer-sized policy and suggestion took {elapsed:?}"
        );
    }

    fn drafted_copy(instance_id: &str, name: &str) -> DraftRegistrationCopy {
        DraftRegistrationCopy {
            instance_id: instance_id.to_string(),
            name: name.to_string(),
        }
    }

    fn registration(
        route: DeckRegistrationRoute,
        main_deck: Vec<DraftRegistrationSlot>,
    ) -> DraftRegistration {
        resolve_deck_registration(&DraftRegistrationRequest {
            route,
            pool: vec![
                drafted_copy("forest-d", "Forest"),
                drafted_copy("bear-1", "Bear"),
                drafted_copy("bear-2", "Bear"),
            ],
            main_deck,
        })
    }

    fn workspace_deck() -> Vec<DraftRegistrationSlot> {
        vec![
            DraftRegistrationSlot::Drafted {
                instance_id: "bear-1".into(),
            },
            DraftRegistrationSlot::Added {
                instance_id: "added-forest".into(),
                name: "Forest".into(),
            },
            DraftRegistrationSlot::Added {
                instance_id: "added-island".into(),
                name: "Island".into(),
            },
        ]
    }

    // CR 100.4b on the names route: the added Forest registers as the drafted
    // Forest (this application's drafted-copy-first convention), so only the
    // unused Bear is outside the deck.
    #[test]
    fn a_names_registration_counts_an_added_copy_as_its_drafted_twin() {
        let by_name = registration(DeckRegistrationRoute::Names, workspace_deck());
        assert_eq!(by_name.main_deck, names(&["Bear", "Forest", "Island"]));
        assert_eq!(by_name.sideboard, names(&["Bear"]));
        assert_eq!(by_name.sideboard_instance_ids, names(&["bear-2"]));
        assert_eq!(
            by_name.stand_ins,
            vec![DraftRegistrationStandIn {
                added_instance_id: "added-forest".into(),
                drafted_instance_id: "forest-d".into(),
            }]
        );
    }

    // CR 100.4b on the exact-copy route: an added copy is no drafted copy, so
    // the drafted Forest the player left in the Pool is in the sideboard.
    #[test]
    fn an_exact_registration_keeps_every_unused_drafted_copy_outside_the_deck() {
        let exact = registration(DeckRegistrationRoute::ExactCopies, workspace_deck());
        assert_eq!(exact.main_deck, names(&["Bear", "Forest", "Island"]));
        assert_eq!(exact.sideboard, names(&["Forest", "Bear"]));
        assert_eq!(exact.sideboard_instance_ids, names(&["forest-d", "bear-2"]));
        assert!(exact.stand_ins.is_empty());
    }

    // A names-only host knows names alone: each takes a drafted copy of its
    // card first, and the rest is grouped by name in first-pool order.
    #[test]
    fn a_names_only_host_registration_subtracts_the_main_deck_by_name() {
        let host = resolve_deck_registration(&interleaved_host_request());
        assert_eq!(host.main_deck, names(&["Twin", "Forest"]));
        assert_eq!(host.sideboard, names(&["Bear", "Bear", "Twin"]));
        assert_eq!(
            host.sideboard_instance_ids,
            names(&["bear-1", "bear-2", "twin-2"])
        );
        assert!(host.stand_ins.is_empty());
    }

    #[test]
    fn a_names_registration_keeps_a_name_in_place_when_its_first_copy_is_in_the_deck() {
        // The first Forest registers, whether by name or as the drafted copy
        // itself; the remaining Forest still leads the sideboard, as the name
        // first appears in the pool.
        for first_forest in [
            DraftRegistrationSlot::Named {
                name: "Forest".into(),
            },
            DraftRegistrationSlot::Drafted {
                instance_id: "forest-1".into(),
            },
        ] {
            let registration = resolve_deck_registration(&DraftRegistrationRequest {
                route: DeckRegistrationRoute::Names,
                pool: vec![
                    drafted_copy("forest-1", "Forest"),
                    drafted_copy("island-1", "Island"),
                    drafted_copy("forest-2", "Forest"),
                ],
                main_deck: vec![first_forest],
            });
            assert_eq!(registration.main_deck, names(&["Forest"]));
            assert_eq!(registration.sideboard, names(&["Forest", "Island"]));
            assert_eq!(
                registration.sideboard_instance_ids,
                names(&["forest-2", "island-1"])
            );
        }
    }

    /// A names-only host's input: an interleaved pool and a main deck by name.
    fn interleaved_host_request() -> DraftRegistrationRequest {
        DraftRegistrationRequest {
            route: DeckRegistrationRoute::Names,
            pool: vec![
                drafted_copy("bear-1", "Bear"),
                drafted_copy("twin-1", "Twin"),
                drafted_copy("forest-d", "Forest"),
                drafted_copy("bear-2", "Bear"),
                drafted_copy("twin-2", "Twin"),
            ],
            main_deck: vec![
                DraftRegistrationSlot::Named {
                    name: "Twin".into(),
                },
                DraftRegistrationSlot::Named {
                    name: "Forest".into(),
                },
            ],
        }
    }

    /// Mixed-grant fixture: a Commander Draft that contained both granting sets.
    fn mixed_grant_request(copies: Vec<DraftWorkspaceVirtualCopy>) -> DraftWorkspacePolicyRequest {
        DraftWorkspacePolicyRequest {
            addable_cards: names(&["Plains", "Island", "Swamp", "Mountain", "Forest"]),
            grantable_commander_fillers: vec![grant(PIPER, 2), grant(FACELESS, 2)],
            virtual_copies: copies,
            ..Default::default()
        }
    }

    #[test]
    fn a_displaced_grant_is_repaired_before_capacity_is_measured() {
        let policy = resolve_workspace_policy(&mixed_grant_request(vec![
            copy("kept", PIPER, DraftWorkspaceZone::Deck),
            copy("displaced", PIPER, DraftWorkspaceZone::Pool),
            copy("faceless-kept", FACELESS, DraftWorkspaceZone::Deck),
        ]));

        assert_eq!(policy.remove_virtual_ids, names(&["displaced"]));
        assert_eq!(
            policy.virtual_deck_only_ids,
            names(&["kept", "faceless-kept"])
        );
        // CR 903.13e: one retained added Piper of two -- the displaced copy no
        // longer blocks its replacement.
        assert_eq!(capacity(&policy, PIPER), Some(1));
        assert_eq!(capacity(&policy, FACELESS), Some(1));
        assert_eq!(policy.remaining_materialization, 998);
        assert_eq!(capacity(&policy, "Plains"), Some(998));
    }

    #[test]
    fn the_grant_cap_admits_exactly_the_granted_copies() {
        let at_cap = resolve_workspace_policy(&mixed_grant_request(vec![
            copy("one", PIPER, DraftWorkspaceZone::Deck),
            copy("two", PIPER, DraftWorkspaceZone::Unplaced),
        ]));
        assert_eq!(capacity(&at_cap, PIPER), Some(0));
        assert!(at_cap.remove_virtual_ids.is_empty(), "unplaced copies stay");
        assert_eq!(at_cap.virtual_deck_only_ids, names(&["one", "two"]));

        let over_cap = resolve_workspace_policy(&mixed_grant_request(vec![
            copy("one", PIPER, DraftWorkspaceZone::Deck),
            copy("two", PIPER, DraftWorkspaceZone::Deck),
            copy("three", PIPER, DraftWorkspaceZone::Deck),
        ]));
        assert_eq!(capacity(&over_cap, PIPER), Some(0));
    }

    #[test]
    fn a_name_both_addable_and_granted_keeps_its_cap() {
        let mut request = mixed_grant_request(vec![
            copy("one", PIPER, DraftWorkspaceZone::Deck),
            copy("two", PIPER, DraftWorkspaceZone::Deck),
        ]);
        request.addable_cards.push(PIPER.to_string());
        let policy = resolve_workspace_policy(&request);
        assert_eq!(capacity(&policy, PIPER), Some(0));
        assert_eq!(
            policy
                .addable
                .iter()
                .filter(|entry| entry.name == PIPER)
                .count(),
            1,
            "each authorized name is listed once"
        );
        assert_eq!(
            capacity(&policy, "Academy Ruins"),
            None,
            "unlisted names are not addable"
        );
    }

    #[test]
    fn ordinary_virtual_pool_copies_are_kept_and_movable() {
        let policy = resolve_workspace_policy(&mixed_grant_request(vec![
            copy("island-pool", "Island", DraftWorkspaceZone::Pool),
            copy("island-unplaced", "Island", DraftWorkspaceZone::Unplaced),
        ]));
        assert!(policy.remove_virtual_ids.is_empty());
        assert!(policy.virtual_deck_only_ids.is_empty());
    }

    /// A1: at the materialization ceiling, the repair frees exactly the room
    /// the displaced grant held, for its own replacement.
    #[test]
    fn the_shared_ceiling_is_measured_after_repair() {
        let mut copies: Vec<DraftWorkspaceVirtualCopy> = (0..999)
            .map(|index| {
                copy(
                    &format!("plains-{index}"),
                    "Plains",
                    DraftWorkspaceZone::Deck,
                )
            })
            .collect();
        copies.push(copy("displaced", PIPER, DraftWorkspaceZone::Pool));
        let policy = resolve_workspace_policy(&mixed_grant_request(copies));
        assert_eq!(policy.remove_virtual_ids, names(&["displaced"]));
        assert_eq!(policy.remaining_materialization, 1);
        assert_eq!(capacity(&policy, PIPER), Some(1));
        assert_eq!(capacity(&policy, "Plains"), Some(1));

        let full: Vec<DraftWorkspaceVirtualCopy> = (0..1000)
            .map(|index| {
                copy(
                    &format!("plains-{index}"),
                    "Plains",
                    DraftWorkspaceZone::Deck,
                )
            })
            .collect();
        let policy = resolve_workspace_policy(&mixed_grant_request(full));
        assert_eq!(policy.remaining_materialization, 0);
        assert!(policy.addable.iter().all(|entry| entry.remaining == 0));
    }

    /// The workspace's capacity and submission's cap are one rule: for every
    /// added count, the workspace offers another copy exactly when submission
    /// would accept one more, and submission refuses exactly the over-cap deck.
    #[test]
    fn workspace_capacity_and_submission_share_the_grant_cap() {
        let pool = names(&["Drafted Card"]);
        for added in 0..=3u32 {
            let copies = (0..added)
                .map(|index| copy(&format!("piper-{index}"), PIPER, DraftWorkspaceZone::Deck))
                .collect();
            let policy = resolve_workspace_policy(&mixed_grant_request(copies));
            assert_eq!(
                capacity(&policy, PIPER),
                Some(2u32.saturating_sub(added)),
                "{added} added"
            );

            let mut deck = vec!["Drafted Card".to_string(); 1];
            deck.extend((0..added).map(|_| PIPER.to_string()));
            let commanders: Vec<String> = (0..added).map(|_| PIPER.to_string()).collect();
            let result = validate_limited_deck(
                &deck,
                &pool,
                &DeckAddableCards::standard_basics(),
                1,
                &[grant(PIPER, 2)],
                &commanders,
                0,
                None,
            );
            let exceeds = result.err().is_some_and(|errors| {
                errors
                    .iter()
                    .any(|error| matches!(error, LimitedDeckError::FillerExceedsGrant { .. }))
            });
            assert_eq!(exceeds, added > 2, "{added} added");
        }
    }

    fn suggestion(
        addable: &[&str],
        copies: Vec<DraftWorkspaceVirtualCopy>,
        mode: DraftWorkspaceSuggestionMode,
        requested: &[(&str, u32)],
    ) -> DraftWorkspaceSuggestionPlan {
        plan_workspace_suggestion(&DraftWorkspaceSuggestionRequest {
            policy: DraftWorkspacePolicyRequest {
                addable_cards: names(addable),
                grantable_commander_fillers: vec![grant(PIPER, 2)],
                virtual_copies: copies,
                ..Default::default()
            },
            mode,
            requested: requested
                .iter()
                .map(|(name, count)| ((*name).to_string(), *count))
                .collect(),
        })
    }

    fn quantity(name: &str, count: u32) -> DraftWorkspaceAdditionQuantity {
        DraftWorkspaceAdditionQuantity {
            name: name.to_string(),
            count,
        }
    }

    #[test]
    fn auto_lands_replaces_standard_basics_with_an_authorized_suggestion() {
        // A CustomOnly cube authorizing Island and Academy Ruins.
        let plan = suggestion(
            &["Island", "Academy Ruins"],
            vec![
                copy("ruins", "Academy Ruins", DraftWorkspaceZone::Deck),
                copy("piper", PIPER, DraftWorkspaceZone::Deck),
                copy("old-island", "Island", DraftWorkspaceZone::Pool),
                copy("stale-plains", "Plains", DraftWorkspaceZone::Deck),
            ],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Island", 9)],
        );
        assert_eq!(
            plan.remove_virtual_ids,
            names(&["old-island", "stale-plains"])
        );
        assert_eq!(plan.additions, vec![quantity("Island", 9)]);
    }

    // Review F2: a land suggestion naming a basic the event does not authorize
    // (here Plains, for a white deck in a cube without it) has no replacement
    // for that color, so the Deck keeps its lands; only the CR 903.13e repair
    // of a Pool filler still applies.
    #[test]
    fn auto_lands_keeps_the_lands_when_the_event_cannot_honor_the_suggestion() {
        let plan = suggestion(
            &["Island", "Snow-Covered Swamp"],
            vec![
                copy("swamp-1", "Snow-Covered Swamp", DraftWorkspaceZone::Deck),
                copy("island-1", "Island", DraftWorkspaceZone::Deck),
                copy("displaced", PIPER, DraftWorkspaceZone::Pool),
            ],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Plains", 7), ("Island", 9)],
        );
        assert_eq!(plan.remove_virtual_ids, names(&["displaced"]));
        assert!(plan.additions.is_empty());
        // A zero count names nothing to replace.
        let zero = suggestion(
            &["Island"],
            vec![copy("island-1", "Island", DraftWorkspaceZone::Deck)],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Plains", 0), ("Island", 2)],
        );
        assert_eq!(zero.additions, vec![quantity("Island", 1)]);
        // A name outside Auto Lands' scope (no standard basic) replaces no
        // land: it is dropped, and the authorized basics are planned.
        let outside = suggestion(
            &["Island", "Academy Ruins"],
            vec![copy("island-1", "Island", DraftWorkspaceZone::Deck)],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Academy Ruins", 3), ("Island", 2)],
        );
        assert_eq!(outside.additions, vec![quantity("Island", 1)]);
    }

    #[test]
    fn an_unchanged_suggestion_plans_no_edit() {
        let plan = suggestion(
            &["Island"],
            vec![
                copy("island-1", "Island", DraftWorkspaceZone::Deck),
                copy("island-2", "Island", DraftWorkspaceZone::Deck),
            ],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Island", 2)],
        );
        assert_eq!(plan, DraftWorkspaceSuggestionPlan::default());

        let fewer = suggestion(
            &["Island"],
            vec![
                copy("island-1", "Island", DraftWorkspaceZone::Deck),
                copy("island-2", "Island", DraftWorkspaceZone::Deck),
            ],
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Island", 1)],
        );
        assert_eq!(fewer.remove_virtual_ids, names(&["island-2"]));
        assert!(fewer.additions.is_empty());
    }

    #[test]
    fn a_full_deck_suggestion_replaces_every_addition_and_never_suggests_a_grant() {
        let plan = suggestion(
            &["Island", "Academy Ruins", PIPER],
            vec![
                copy("ruins", "Academy Ruins", DraftWorkspaceZone::Deck),
                copy("piper", PIPER, DraftWorkspaceZone::Deck),
                copy("displaced", PIPER, DraftWorkspaceZone::Pool),
            ],
            DraftWorkspaceSuggestionMode::FullDeck,
            &[("Island", 3), (PIPER, 1)],
        );
        assert_eq!(
            plan.remove_virtual_ids,
            names(&["displaced", "ruins", "piper"])
        );
        assert_eq!(plan.additions, vec![quantity("Island", 3)]);
    }

    #[test]
    fn suggested_quantities_share_the_ceiling_in_name_order() {
        let copies = (0..995)
            .map(|index| {
                copy(
                    &format!("ruins-{index}"),
                    "Academy Ruins",
                    DraftWorkspaceZone::Deck,
                )
            })
            .collect();
        let plan = suggestion(
            &["Island", "Forest", "Academy Ruins"],
            copies,
            DraftWorkspaceSuggestionMode::AutoLands,
            &[("Island", 4), ("Forest", 4)],
        );
        assert_eq!(
            plan.additions,
            vec![quantity("Forest", 4), quantity("Island", 1)]
        );
    }

    // ── Deck analysis ───────────────────────────────────────────────────

    fn face(
        name: &str,
        oracle_id: &str,
        cost: Value,
        supertypes: &[&str],
        core_types: &[&str],
        subtypes: &[&str],
    ) -> Value {
        json!({
            "name": name,
            "mana_cost": cost,
            "card_type": { "supertypes": supertypes, "core_types": core_types, "subtypes": subtypes },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "non_ability_text": null, "flavor_name": null,
            "keywords": [], "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
            "color_override": null, "color_identity": [], "scryfall_oracle_id": oracle_id,
            "legalities": {}
        })
    }

    fn cost(shards: &[&str], generic: u32) -> Value {
        json!({ "type": "Cost", "shards": shards, "generic": generic })
    }

    fn split(mut face: Value) -> Value {
        face["layout"] = json!("split");
        face
    }

    /// Typed records for real cards (MTGJSON AtomicCards): Academy Ruins is a
    /// Legendary Land; Walking Corpse a {1}{B} Creature; Llanowar Elves a {G}
    /// Creature; Savannah a Land -- Forest Plains with no Basic supertype;
    /// Wastes a Basic Land; Snow-Covered Wastes a Basic Snow Land; Fire // Ice
    /// and Said // Done split cards (Fire {1}{R} Instant, Ice {1}{U} Instant;
    /// Said {2}{U} Sorcery, Done {3}{U} Instant).
    fn fixture_db(extra: &[(&str, Value)]) -> CardDatabase {
        let no_cost = json!({ "type": "NoCost" });
        let mut map = serde_json::Map::new();
        for (key, value) in [
            (
                "academy ruins",
                face(
                    "Academy Ruins",
                    "o-ruins",
                    no_cost.clone(),
                    &["Legendary"],
                    &["Land"],
                    &[],
                ),
            ),
            (
                "walking corpse",
                face(
                    "Walking Corpse",
                    "o-corpse",
                    cost(&["Black"], 1),
                    &[],
                    &["Creature"],
                    &["Zombie"],
                ),
            ),
            (
                "llanowar elves",
                face(
                    "Llanowar Elves",
                    "o-elves",
                    cost(&["Green"], 0),
                    &[],
                    &["Creature"],
                    &["Elf", "Druid"],
                ),
            ),
            (
                "savannah",
                face(
                    "Savannah",
                    "o-savannah",
                    no_cost.clone(),
                    &[],
                    &["Land"],
                    &["Forest", "Plains"],
                ),
            ),
            (
                "wastes",
                face(
                    "Wastes",
                    "o-wastes",
                    no_cost.clone(),
                    &["Basic"],
                    &["Land"],
                    &[],
                ),
            ),
            (
                "snow-covered wastes",
                face(
                    "Snow-Covered Wastes",
                    "o-snow-wastes",
                    no_cost.clone(),
                    &["Basic", "Snow"],
                    &["Land"],
                    &[],
                ),
            ),
            (
                "fire",
                split(face(
                    "Fire",
                    "o-fire-ice",
                    cost(&["Red"], 1),
                    &[],
                    &["Instant"],
                    &[],
                )),
            ),
            (
                "ice",
                split(face(
                    "Ice",
                    "o-fire-ice",
                    cost(&["Blue"], 1),
                    &[],
                    &["Instant"],
                    &[],
                )),
            ),
            (
                "said",
                split(face(
                    "Said",
                    "o-said-done",
                    cost(&["Blue"], 2),
                    &[],
                    &["Sorcery"],
                    &[],
                )),
            ),
            (
                "done",
                split(face(
                    "Done",
                    "o-said-done",
                    cost(&["Blue"], 3),
                    &[],
                    &["Instant"],
                    &[],
                )),
            ),
        ] {
            map.insert(key.to_string(), value);
        }
        for (key, value) in extra {
            map.insert((*key).to_string(), value.clone());
        }
        CardDatabase::from_json_str(&Value::Object(map).to_string()).unwrap()
    }

    fn physical(id: &str, name: &str, type_line: &str) -> DraftCardInstance {
        DraftCardInstance {
            instance_id: id.to_string(),
            name: name.to_string(),
            set_code: "TST".to_string(),
            collector_number: "1".to_string(),
            rarity: "common".to_string(),
            printing: None,
            colors: Vec::new(),
            cmc: 0,
            type_line: type_line.to_string(),
            land_kind: None,
            draft_effect: None,
        }
    }

    /// Cogwork Librarian's Oracle text (MTGJSON AtomicCards), read by the
    /// production draft-effect classifier.
    const COGWORK_LIBRARIAN_TEXT: &str = "Draft this card face up.\nAs you draft a card, you may draft an additional card from that booster pack. If you do, put this card into that booster pack.";

    /// Cogwork Librarian: a {4} Artifact Creature -- Construct, so colorless.
    fn cogwork_librarian_face() -> Value {
        let mut librarian = face(
            "Cogwork Librarian",
            "o-lib",
            cost(&[], 4),
            &[],
            &["Artifact", "Creature"],
            &["Construct"],
        );
        librarian["oracle_text"] = json!(COGWORK_LIBRARIAN_TEXT);
        librarian
    }

    fn row(statistics: &DraftWorkspaceDeckStatistics, core_type: CoreType) -> usize {
        statistics
            .type_rows
            .iter()
            .find(|row| row.core_type == core_type)
            .map_or(0, |row| row.count)
    }

    #[test]
    fn spell_destination_is_uncapped_while_statistics_bucket_six_and_above() {
        let name = "Sphinx of the Guildpact";
        let db = fixture_db(&[(
            "sphinx of the guildpact",
            face(
                name,
                "o-sphinx",
                cost(&[], 7),
                &[],
                &["Artifact", "Creature"],
                &["Sphinx"],
            ),
        )]);
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                authorized_addition_names: names(&[name]),
                physical_deck: vec![physical("physical", name, "Artifact Creature — Sphinx")],
                virtual_deck: vec![copy("virtual", name, DraftWorkspaceZone::Deck)],
                ..Default::default()
            },
        );
        assert_eq!(
            analysis.additions[0].spell_stack,
            Some(DraftSpellStack { row: 0, column: 7 })
        );
        assert_eq!(analysis.virtual_spells[0].cmc, 7);
        assert_eq!(analysis.statistics.unwrap().curve, [0, 0, 0, 0, 0, 0, 2]);
    }

    #[test]
    fn deck_statistics_counts_cards_per_color_including_multicolor() {
        let db = fixture_db(&[
            (
                "serra angel",
                face(
                    "Serra Angel",
                    "o-serra",
                    cost(&["White", "White"], 3),
                    &[],
                    &["Creature"],
                    &["Angel"],
                ),
            ),
            (
                "lightning helix",
                face(
                    "Lightning Helix",
                    "o-helix",
                    cost(&["Red", "White"], 0),
                    &[],
                    &["Instant"],
                    &[],
                ),
            ),
            (
                "ornithopter",
                face(
                    "Ornithopter",
                    "o-thopter",
                    cost(&[], 0),
                    &[],
                    &["Artifact", "Creature"],
                    &["Thopter"],
                ),
            ),
        ]);
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![
                    physical("a", "Serra Angel", "Creature — Angel"),
                    physical("b", "Lightning Helix", "Instant"),
                    physical("c", "Ornithopter", "Artifact Creature — Thopter"),
                ],
                ..Default::default()
            },
        );
        let stats = analysis.statistics.expect("all cards resolved");
        assert_eq!(
            stats.color_counts,
            DraftPoolColorCounts {
                white: 2,
                blue: 0,
                black: 0,
                red: 1,
                green: 0,
            }
        );
    }

    #[test]
    fn virtual_additions_count_by_their_engine_classification() {
        let analysis = analyze_workspace_deck(
            &fixture_db(&[]),
            &DraftWorkspaceDeckRequest {
                deck_columns: [("elves", 1), ("ruins", 0), ("corpse", 2)]
                    .into_iter()
                    .map(|(id, column)| (id.to_owned(), column))
                    .collect(),
                authorized_addition_names: names(&["Walking Corpse"]),
                physical_deck: vec![physical("elves", "Llanowar Elves", "Creature — Elf Druid")],
                virtual_deck: vec![
                    copy("ruins", "Academy Ruins", DraftWorkspaceZone::Deck),
                    copy("corpse", "Walking Corpse", DraftWorkspaceZone::Deck),
                ],
            },
        );
        let statistics = analysis.statistics.expect("every Deck card resolved");
        assert_eq!(analysis.total, 3);
        assert_eq!(analysis.stack_counts, [(1, 1), (2, 1)]);
        assert_eq!(
            analysis.additions[0].spell_stack,
            Some(DraftSpellStack { row: 0, column: 2 })
        );
        assert_eq!(analysis.virtual_spells.len(), 1);
        assert_eq!(analysis.virtual_spells[0].instance_id, "corpse");
        assert_eq!(analysis.virtual_spells[0].cmc, 2);
        assert_eq!((statistics.lands, statistics.spells), (1, 2));
        assert_eq!(statistics.basic_lands, 0);
        assert_eq!(statistics.curve, [0, 1, 1, 0, 0, 0, 0]);
        assert_eq!(statistics.mean_mana_value, 1.5);
        assert_eq!(row(&statistics, CoreType::Land), 1);
        assert_eq!(row(&statistics, CoreType::Creature), 2);
        assert_eq!(statistics.color_pips, [0, 0, 1, 0, 1]);
        assert_eq!(statistics.color_sources, [0, 0, 0, 0, 0]);
        assert_eq!(analysis.nonbasic_physical_deck_ids, names(&["elves"]));
        assert_eq!(analysis.removable_virtual_ids, names(&["ruins", "corpse"]));
        assert!(analysis.unresolved_ids.is_empty());
    }

    /// CR 205.2b + CR 300.2a + CR 305.9: the Deck lists in the engine's
    /// sections, one row per name with its copies; a multi-type land -- Seat
    /// of the Synod (Artifact Land), Dryad Arbor (Land Creature) -- is a land,
    /// never a spell, and an added basic sits among the lands with the drafted
    /// ones. Real cards, through the engine's off-stack authority.
    #[test]
    fn the_deck_lists_in_sections_with_multi_type_lands_among_the_lands() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![
                    physical("seat", "Seat of the Synod", "Artifact Land"),
                    physical("bears-1", "Grizzly Bears", "Creature — Bear"),
                    physical("arbor", "Dryad Arbor", "Land Creature — Forest Dryad"),
                    physical("bolt", "Lightning Bolt", "Instant"),
                    physical("thopter", "Ornithopter", "Artifact Creature — Thopter"),
                    physical("bears-2", "Grizzly Bears", "Creature — Bear"),
                    physical("island-1", "Island", "Basic Land — Island"),
                    physical("mystery", "Not A Real Card", ""),
                ],
                virtual_deck: vec![
                    copy("island-v", "Island", DraftWorkspaceZone::Deck),
                    copy("fire", "Fire", DraftWorkspaceZone::Deck),
                ],
                ..Default::default()
            },
        );
        // A section's kind, copy count, and each row's name with its copies.
        type Listed<'a> = (
            DraftWorkspaceDeckSectionKind,
            usize,
            Vec<(&'a str, Vec<&'a str>)>,
        );
        let sections: Vec<Listed<'_>> = analysis
            .sections
            .iter()
            .map(|section| {
                (
                    section.kind,
                    section.count,
                    section
                        .rows
                        .iter()
                        .map(|row| {
                            assert_eq!(row.count, row.instance_ids.len());
                            (
                                row.name.as_str(),
                                row.instance_ids.iter().map(String::as_str).collect(),
                            )
                        })
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            sections,
            [
                (
                    DraftWorkspaceDeckSectionKind::Creatures,
                    3,
                    vec![
                        ("Ornithopter", vec!["thopter"]),
                        ("Grizzly Bears", vec!["bears-1", "bears-2"]),
                    ],
                ),
                (
                    DraftWorkspaceDeckSectionKind::NoncreatureSpells,
                    2,
                    // CR 202.3d + CR 709.4b: Fire // Ice by its combined mana value 4.
                    vec![("Lightning Bolt", vec!["bolt"]), ("Fire", vec!["fire"])],
                ),
                (
                    DraftWorkspaceDeckSectionKind::Lands,
                    4,
                    vec![
                        ("Dryad Arbor", vec!["arbor"]),
                        ("Island", vec!["island-1", "island-v"]),
                        ("Seat of the Synod", vec!["seat"]),
                    ],
                ),
                (
                    DraftWorkspaceDeckSectionKind::Unresolved,
                    1,
                    vec![("Not A Real Card", vec!["mystery"])],
                ),
            ]
        );
        let lands = &analysis.sections[2].rows;
        assert_eq!(
            lands
                .iter()
                .map(|row| (row.land_kind, row.mana_value))
                .collect::<Vec<_>>(),
            [
                (Some(DraftWorkspaceLandKind::Nonbasic), Some(0)),
                (Some(DraftWorkspaceLandKind::Basic), Some(0)),
                (Some(DraftWorkspaceLandKind::Nonbasic), Some(0))
            ]
        );
        assert_eq!(
            analysis.sections[1].rows[1].land_kind,
            Some(DraftWorkspaceLandKind::Nonland)
        );
        assert_eq!(analysis.sections[3].rows[0].land_kind, None);
        assert_eq!(analysis.sections[1].rows[1].mana_value, Some(4));
        assert_eq!(analysis.sections[3].rows[0].mana_value, None);
        // The lands any layout shows among its lands, multi-type lands included.
        assert_eq!(
            analysis.land_ids,
            names(&["seat", "arbor", "island-1", "island-v"])
        );
    }

    #[test]
    fn a_split_card_counts_once_with_its_combined_value_and_separate_symbols() {
        let db = fixture_db(&[]);
        let fire_ice = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                virtual_deck: vec![copy("fire-ice", "Fire // Ice", DraftWorkspaceZone::Deck)],
                ..Default::default()
            },
        );
        let statistics = fire_ice.statistics.expect("resolved");
        assert_eq!(statistics.curve, [0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(statistics.mean_mana_value, 4.0);
        assert_eq!(statistics.color_pips, [0, 1, 0, 1, 0]);
        assert_eq!(row(&statistics, CoreType::Instant), 1);
        assert_eq!(statistics.spells, 1);

        // CR 709.4c: Said // Done is a sorcery AND an instant off the stack.
        let said_done = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                virtual_deck: vec![copy("said-done", "Said // Done", DraftWorkspaceZone::Deck)],
                ..Default::default()
            },
        );
        let statistics = said_done.statistics.expect("resolved");
        assert_eq!(statistics.spells, 1);
        assert_eq!(statistics.curve, [0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(row(&statistics, CoreType::Instant), 1);
        assert_eq!(row(&statistics, CoreType::Sorcery), 1);
        assert_eq!(statistics.color_pips, [0, 2, 0, 0, 0]);
    }

    /// One face of a modal double-faced card at its recorded face order.
    fn modal_face(mut face: Value, face_order: usize) -> Value {
        face["layout"] = json!("modal_dfc");
        face["face_index"] = json!(face_order);
        face
    }

    /// CR 712.6a: "While a double-faced card is outside the game or in a zone
    /// other than the battlefield or stack, it has only the characteristics of
    /// its front face." Bala Ged Recovery // Bala Ged Sanctuary (front a {2}{G}
    /// Sorcery, back a Land) imported into a Cube under either face's name
    /// counts in the Deck as one mana-value-3 sorcery with one green symbol.
    #[test]
    fn a_double_faced_card_counts_as_its_front_face_whichever_face_a_cube_named() {
        let db = fixture_db(&[
            (
                "bala ged recovery",
                modal_face(
                    face(
                        "Bala Ged Recovery",
                        "o-bala-ged",
                        cost(&["Green"], 2),
                        &[],
                        &["Sorcery"],
                        &[],
                    ),
                    0,
                ),
            ),
            (
                "bala ged sanctuary",
                modal_face(
                    face(
                        "Bala Ged Sanctuary",
                        "o-bala-ged",
                        json!({ "type": "NoCost" }),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    1,
                ),
            ),
        ]);
        for name in ["Bala Ged Recovery", "Bala Ged Sanctuary"] {
            let entries = crate::cube::parse_cube_list(&format!("1 {name}\n")).unwrap();
            let imported = crate::cube::cube_cards_from_entries(&entries, &db).unwrap();
            let analysis = analyze_workspace_deck(
                &db,
                &DraftWorkspaceDeckRequest {
                    physical_deck: imported.clone(),
                    ..Default::default()
                },
            );
            let statistics = analysis.statistics.expect("resolved");
            assert_eq!((statistics.lands, statistics.spells), (0, 1), "{name}");
            assert_eq!(statistics.curve, [0, 0, 0, 1, 0, 0, 0], "{name}");
            assert_eq!(statistics.mean_mana_value, 3.0, "{name}");
            assert_eq!(statistics.color_pips, [0, 0, 0, 0, 1], "{name}");
            assert_eq!(row(&statistics, CoreType::Sorcery), 1, "{name}");
            assert_eq!(row(&statistics, CoreType::Land), 0, "{name}");
            assert_eq!(
                analysis.nonbasic_physical_deck_ids,
                vec![imported[0].instance_id.clone()],
                "{name}"
            );
        }
    }

    #[test]
    fn an_empty_or_all_land_deck_has_a_zero_mean() {
        let db = fixture_db(&[]);
        let empty = analyze_workspace_deck(&db, &DraftWorkspaceDeckRequest::default());
        assert_eq!(empty.statistics.expect("resolved").mean_mana_value, 0.0);
        let lands = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![physical("wastes", "Wastes", "Basic Land")],
                virtual_deck: vec![copy("ruins", "Academy Ruins", DraftWorkspaceZone::Deck)],
                ..Default::default()
            },
        );
        let statistics = lands.statistics.expect("resolved");
        assert_eq!(statistics.mean_mana_value, 0.0);
        assert_eq!(statistics.curve, [0; 7]);
        assert_eq!(statistics.lands, 2);
    }

    /// A4: an unresolved Deck card withholds the aggregates rather than
    /// guessing, but the known total and the unresolved identity remain.
    #[test]
    fn an_unresolved_deck_card_withholds_the_statistics() {
        let request = DraftWorkspaceDeckRequest {
            physical_deck: vec![physical("mystery", "Mystery Card", "Creature")],
            virtual_deck: vec![copy("corpse", "Walking Corpse", DraftWorkspaceZone::Deck)],
            ..Default::default()
        };
        let unresolved = analyze_workspace_deck(&fixture_db(&[]), &request);
        assert_eq!(unresolved.total, 2);
        assert_eq!(unresolved.unresolved_ids, names(&["mystery"]));
        assert_eq!(unresolved.statistics, None);
        assert!(
            unresolved.nonbasic_physical_deck_ids.is_empty(),
            "Clear never acts on an unclassified card"
        );

        let resolved = analyze_workspace_deck(
            &fixture_db(&[(
                "mystery card",
                face(
                    "Mystery Card",
                    "o-mystery",
                    cost(&["White"], 2),
                    &[],
                    &["Creature"],
                    &[],
                ),
            )]),
            &request,
        );
        let statistics = resolved.statistics.expect("every Deck card now resolves");
        assert!(resolved.unresolved_ids.is_empty());
        assert_eq!(row(&statistics, CoreType::Creature), 2);
        assert_eq!(statistics.curve, [0, 0, 1, 1, 0, 0, 0]);
    }

    /// R10: basic-land identity comes from typed card data (CR 205.4c), never
    /// from a printed type line or a list of names.
    #[test]
    fn basic_land_identity_comes_from_the_card_database() {
        let analysis = analyze_workspace_deck(
            &fixture_db(&[]),
            &DraftWorkspaceDeckRequest {
                // A legacy instance with no type line at all.
                physical_deck: vec![
                    physical("wastes", "Wastes", ""),
                    physical("savannah", "Savannah", "Land — Forest Plains"),
                ],
                virtual_deck: vec![copy(
                    "snow-wastes",
                    "Snow-Covered Wastes",
                    DraftWorkspaceZone::Deck,
                )],
                authorized_addition_names: names(&[
                    "Snow-Covered Wastes",
                    "Academy Ruins",
                    "Walking Corpse",
                    "Unknown Addition",
                ]),
                ..Default::default()
            },
        );
        assert_eq!(analysis.basic_land_ids, names(&["wastes", "snow-wastes"]));
        assert_eq!(analysis.nonbasic_physical_deck_ids, names(&["savannah"]));
        assert!(analysis.removable_virtual_ids.is_empty());
        let statistics = analysis.statistics.expect("resolved");
        assert_eq!(statistics.basic_lands, 2);
        assert_eq!(statistics.lands, 3);

        let flags: Vec<_> = analysis
            .additions
            .iter()
            .map(|addition| {
                (
                    addition.name.as_str(),
                    addition.basic_land,
                    addition.land,
                    addition.snow,
                )
            })
            .collect();
        assert_eq!(
            flags,
            vec![
                ("Snow-Covered Wastes", Some(true), Some(true), Some(true)),
                ("Academy Ruins", Some(false), Some(true), Some(false)),
                ("Walking Corpse", Some(false), Some(false), Some(false)),
                ("Unknown Addition", None, None, None),
            ]
        );
    }

    #[test]
    fn workspace_dtos_round_trip_through_serde() {
        let request: DraftWorkspacePolicyRequest = serde_json::from_value(json!({
            "addable_cards": ["Island"],
            "grantable_commander_fillers": [{ "card_name": PIPER, "max_copies": 2 }],
            "virtual_copies": [
                { "instance_id": "kept", "name": PIPER, "zone": "deck" },
                { "instance_id": "displaced", "name": PIPER, "zone": "pool" },
                { "instance_id": "loose", "name": "Island", "zone": "unplaced" }
            ],
            "drafted_deck": ["Forest", PIPER]
        }))
        .unwrap();
        let policy = serde_json::to_value(resolve_workspace_policy(&request)).unwrap();
        assert_eq!(
            policy,
            json!({
                "addable": [
                    { "name": "Island", "remaining": 998 },
                    { "name": PIPER, "remaining": 1 }
                ],
                "remaining_materialization": 998,
                "virtual_deck_only_ids": ["kept"],
                "remove_virtual_ids": ["displaced"],
                "deck_counts": [
                    { "name": "Forest", "count": 1, "land_kind": "basic" },
                    { "name": "Island", "count": 1, "land_kind": "basic" },
                    { "name": PIPER, "count": 2, "land_kind": null }
                ]
            })
        );

        let suggestion: DraftWorkspaceSuggestionRequest = serde_json::from_value(json!({
            "policy": { "addable_cards": ["Island"] },
            "mode": "AutoLands",
            "requested": { "Island": 2 }
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(plan_workspace_suggestion(&suggestion)).unwrap(),
            json!({
                "remove_virtual_ids": [],
                "additions": [{ "name": "Island", "count": 2 }]
            })
        );
    }

    /// CR 205.4c: `resolve_workspace_policy` recognizes every built-in fallback
    /// name (`BASIC_LAND_NAMES`, including `Snow-Covered Wastes`) before card
    /// details load, independently of what `DeckAddableCards` authorizes. A
    /// basic outside that list (Barry's Land) needs its carried classification.
    #[test]
    fn workspace_policy_classifies_every_fallback_basic_name_including_snow_covered_wastes() {
        let mut drafted_deck: Vec<String> = BASIC_LAND_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        drafted_deck.push("Savannah".to_string());
        let policy = resolve_workspace_policy(&DraftWorkspacePolicyRequest {
            addable_cards: names(&["Island"]),
            grantable_commander_fillers: Vec::new(),
            virtual_copies: Vec::new(),
            drafted_deck,
            deck_basic_lands: Vec::new(),
        });
        let by_name: HashMap<&str, Option<DraftWorkspaceLandKind>> = policy
            .deck_counts
            .iter()
            .map(|entry| (entry.name.as_str(), entry.land_kind))
            .collect();
        for basic in BASIC_LAND_NAMES {
            assert_eq!(
                by_name.get(basic),
                Some(&Some(DraftWorkspaceLandKind::Basic)),
                "expected {basic} to be classified as a basic land without card data",
            );
        }
        assert_eq!(by_name.get("Savannah"), Some(&None));
        // Standard default addables remain separate from the fallback names.
        assert!(!STANDARD_BASIC_LANDS.contains(&"Snow-Covered Wastes"));
        assert!(
            !crate::types::DeckAddableCards::standard_basics().is_addable("Snow-Covered Wastes")
        );
    }

    /// CR 105.1 + CR 305.6 + CR 605.1a: `color_sources` counts lands able to
    /// produce each color of mana (WUBRG), counting multi-color lands once per
    /// producible color, deduplicating basic subtypes against explicit mana
    /// abilities, and ignoring colorless-only lands and nonland mana dorks.
    #[test]
    fn color_sources_counts_land_mana_production_across_subtypes_and_abilities() {
        let no_cost = json!({ "type": "NoCost" });
        let tap_cost = json!({ "type": "Tap" });
        // The printed costs the two filter lands actually carry, so the
        // descriptor fixtures exercise the composite activation the real
        // projection test uses instead of a bare tap.
        let pay_life_cost = json!({
            "type": "Composite",
            "costs": [
                { "type": "Tap" },
                { "type": "PayLife", "amount": { "type": "Fixed", "value": 1 } },
            ],
        });
        let cascade_bluffs_cost = json!({
            "type": "Composite",
            "costs": [
                { "type": "Mana", "cost": { "type": "Cost", "shards": ["BlueRed"], "generic": 0 } },
                { "type": "Tap" },
            ],
        });
        let mana_ability = |cost: Value, produced: Value| {
            json!({
                "kind": "Activated",
                "cost": cost,
                "effect": {
                    "type": "Mana",
                    "produced": produced,
                },
            })
        };
        let tap_mana_ability = |produced: Value| mana_ability(tap_cost.clone(), produced);
        let with_abilities = |mut record: Value, abilities: Vec<Value>| {
            record["abilities"] = Value::Array(abilities);
            record
        };

        let db = fixture_db(&[
            (
                "plains",
                with_abilities(
                    face(
                        "Plains",
                        "o-plains",
                        no_cost.clone(),
                        &["Basic"],
                        &["Land"],
                        &["Plains"],
                    ),
                    vec![tap_mana_ability(
                        json!({ "type": "Fixed", "colors": ["White"] }),
                    )],
                ),
            ),
            (
                "snow-covered island",
                face(
                    "Snow-Covered Island",
                    "o-snow-island",
                    no_cost.clone(),
                    &["Basic", "Snow"],
                    &["Land"],
                    &["Island"],
                ),
            ),
            (
                "dimir guildgate",
                with_abilities(
                    face(
                        "Dimir Guildgate",
                        "o-dimir",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &["Gate"],
                    ),
                    vec![tap_mana_ability(
                        json!({ "type": "AnyOneColor", "color_options": ["Blue", "Black"] }),
                    )],
                ),
            ),
            (
                "mana confluence",
                with_abilities(
                    face(
                        "Mana Confluence",
                        "o-confluence",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    vec![mana_ability(
                        pay_life_cost,
                        json!({ "type": "AnyOneColor" }),
                    )],
                ),
            ),
            (
                "thriving grove",
                with_abilities(
                    face(
                        "Thriving Grove",
                        "o-thriving",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    vec![tap_mana_ability(json!({
                        "type": "ChosenColor",
                        "fixed_alternative": "Green"
                    }))],
                ),
            ),
            (
                "uncharted haven",
                with_abilities(
                    face(
                        "Uncharted Haven",
                        "o-haven",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    vec![tap_mana_ability(json!({ "type": "ChosenColor" }))],
                ),
            ),
            (
                "cascade bluffs",
                with_abilities(
                    face(
                        "Cascade Bluffs",
                        "o-bluffs",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    vec![
                        tap_mana_ability(json!({ "type": "Colorless" })),
                        mana_ability(
                            cascade_bluffs_cost,
                            json!({
                                "type": "ChoiceAmongCombinations",
                                "options": [["Blue", "Blue"], ["Blue", "Red"], ["Red", "Red"]]
                            }),
                        ),
                    ],
                ),
            ),
            (
                "command tower",
                with_abilities(
                    face(
                        "Command Tower",
                        "o-tower",
                        no_cost.clone(),
                        &[],
                        &["Land"],
                        &[],
                    ),
                    vec![tap_mana_ability(
                        json!({ "type": "AnyInCommandersColorIdentity" }),
                    )],
                ),
            ),
            (
                "llanowar elves",
                with_abilities(
                    face(
                        "Llanowar Elves",
                        "o-elves",
                        cost(&["Green"], 0),
                        &[],
                        &["Creature"],
                        &["Elf", "Druid"],
                    ),
                    vec![tap_mana_ability(
                        json!({ "type": "Fixed", "colors": ["Green"] }),
                    )],
                ),
            ),
        ]);

        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                authorized_addition_names: names(&[
                    "Plains",
                    "Snow-Covered Island",
                    "Savannah",
                    "Wastes",
                    "Llanowar Elves",
                    "Unknown Addition",
                ]),
                physical_deck: vec![
                    physical("savannah", "Savannah", "Land — Forest Plains"),
                    physical("dimir", "Dimir Guildgate", "Land — Gate"),
                    physical("confluence", "Mana Confluence", "Land"),
                    physical("thriving", "Thriving Grove", "Land"),
                    physical("haven", "Uncharted Haven", "Land"),
                    physical("bluffs", "Cascade Bluffs", "Land"),
                    physical("tower", "Command Tower", "Land"),
                    physical("wastes", "Wastes", "Basic Land"),
                    physical("elves", "Llanowar Elves", "Creature — Elf Druid"),
                ],
                virtual_deck: vec![
                    copy("plains-1", "Plains", DraftWorkspaceZone::Deck),
                    copy("snow-u", "Snow-Covered Island", DraftWorkspaceZone::Deck),
                ],
                ..Default::default()
            },
        );

        let stats = analysis.statistics.expect("every card resolved");
        // W: Savannah + Confluence + Thriving + Haven + Plains = 5
        // U: Dimir + Confluence + Thriving + Haven + Bluffs + Snow-Covered Island = 6
        // B: Dimir + Confluence + Thriving + Haven = 4
        // R: Confluence + Thriving + Haven + Bluffs = 4
        // G: Savannah + Confluence + Thriving + Haven = 4 (Llanowar Elves excluded as nonland)
        assert_eq!(stats.color_sources, [5, 6, 4, 4, 4]);
        assert_eq!(
            analysis.additions[0].mana_colors,
            Some([true, false, false, false, false])
        );
        assert_eq!(
            analysis.additions[1].mana_colors,
            Some([false, true, false, false, false])
        );
        assert_eq!(
            analysis.additions[2].mana_colors,
            Some([true, false, false, false, true])
        );
        assert_eq!(
            analysis.additions[3].mana_colors,
            Some([false, false, false, false, false])
        );
        assert_eq!(
            analysis.additions[4].mana_colors,
            Some([false, false, false, false, false])
        );
        assert_eq!(analysis.additions[5].mana_colors, None);
    }

    #[test]
    fn real_fixture_lands_report_their_produced_mana_sources() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![
                    physical("seat", "Seat of the Synod", "Artifact Land"),
                    physical("arbor", "Dryad Arbor", "Land Creature — Forest Dryad"),
                    physical("island", "Island", "Basic Land — Island"),
                    physical("elves", "Llanowar Elves", "Creature — Elf Druid"),
                    physical("bolt", "Lightning Bolt", "Instant"),
                ],
                ..Default::default()
            },
        );
        let stats = analysis.statistics.expect("every fixture card resolved");
        assert_eq!(stats.color_pips, [0, 0, 0, 1, 1]);
        assert_eq!(stats.color_sources, [0, 2, 0, 0, 1]);
    }

    /// The Deck's counts need no card database and no add permission: a
    /// Custom-only cube that authorizes only Island still reports the drafted
    /// Forest it holds, with nothing left to add.
    #[test]
    fn deck_counts_include_a_drafted_basic_the_event_does_not_authorize() {
        let policy = resolve_workspace_policy(&DraftWorkspacePolicyRequest {
            addable_cards: names(&["Island"]),
            virtual_copies: vec![
                copy("added", "Island", DraftWorkspaceZone::Deck),
                copy("staged", "Island", DraftWorkspaceZone::Pool),
            ],
            drafted_deck: names(&["Forest", "Grizzly Bears", "Island"]),
            ..Default::default()
        });
        let count = |name: &str, count, land_kind| DraftWorkspaceDeckCount {
            name: name.to_string(),
            count,
            land_kind,
        };
        assert_eq!(
            policy.deck_counts,
            [
                count("Forest", 1, Some(DraftWorkspaceLandKind::Basic)),
                count("Grizzly Bears", 1, None),
                count("Island", 2, Some(DraftWorkspaceLandKind::Basic)),
            ]
        );
        assert_eq!(capacity(&policy, "Forest"), None);
    }

    /// The production projection of a real filter land: Cascade Bluffs' parsed
    /// `{U/R}, {T}` ability offers {U}{U}, {U}{R} or {R}{R}, so it contributes
    /// blue and red even though its other ability makes only colorless mana. A
    /// classifier that rejected composite activation costs would drop both.
    #[test]
    fn real_cascade_bluffs_projection_counts_its_filter_colors() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![physical("bluffs", "Cascade Bluffs", "Land")],
                ..Default::default()
            },
        );
        let stats = analysis.statistics.expect("Cascade Bluffs resolves");
        assert_eq!(stats.color_sources, [0, 1, 0, 1, 0]);
        let bluffs = analysis
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .find(|row| row.name == "Cascade Bluffs")
            .expect("Cascade Bluffs row");
        assert_eq!(bluffs.mana_colors, Some([false, true, false, true, false]));
    }

    /// The scope of `color_sources`: colors the card alone gives. River of Tears
    /// ("Add {U}. If you played a land this turn, add {B} instead.") counts for
    /// both, a chosen color (Thriving Grove) for all five, and lands whose colors
    /// depend on other cards or a commander for none, even beside a Forest that
    /// would let Reflecting Pool make {G} (CR 106.7). `phase_ai::mana_colors`
    /// reads the same cards for fixing lands and counts neither the chosen color
    /// nor the continuation.
    #[test]
    fn color_sources_count_what_each_card_alone_gives() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("integration fixture loads");
        let row = |name: &str| {
            let analysis = analyze_workspace_deck(
                &db,
                &DraftWorkspaceDeckRequest {
                    physical_deck: vec![physical("land", name, "Land")],
                    ..Default::default()
                },
            );
            analysis.sections[0].rows[0].mana_colors.unwrap()
        };
        assert_eq!(row("Forest"), [false, false, false, false, true]);
        assert_eq!(row("Mana Confluence"), [true; 5]);
        assert_eq!(row("River of Tears"), [false, true, true, false, false]);
        assert_eq!(row("Thriving Grove"), [true; 5]);
        for name in ["Reflecting Pool", "Exotic Orchard", "Command Tower"] {
            assert_eq!(row(name), [false; 5], "{name}");
        }

        let statistics = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: vec![
                    physical("forest", "Forest", "Basic Land — Forest"),
                    physical("pool", "Reflecting Pool", "Land"),
                ],
                ..Default::default()
            },
        )
        .statistics
        .expect("both lands resolved");
        assert_eq!(statistics.lands, 2);
        assert_eq!(statistics.color_sources, [0, 0, 0, 0, 1]);
    }

    /// CR 205.4c + CR 712.6a: policy (`resolve_workspace_policy_with_db`), deck
    /// analysis (`analyze_workspace_deck`), and cube import (`cube::import_cube`)
    /// all share the off-stack `land_kind_for_card_type` rule, agreeing on
    /// Barry's Land, Snow-Covered Wastes, and Savannah. A P2P guest with no
    /// local card database classifies drafted basics from the copies' carried
    /// `land_kind` forwarded into `deck_basic_lands`.
    #[test]
    fn policy_analysis_and_cube_import_share_off_stack_basic_land_rule() {
        use serde_json::json;

        let card_json =
            |name: &str, supertypes: &[&str], core_types: &[&str], subtypes: &[&str]| {
                json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": supertypes,
                        "core_types": core_types,
                        "subtypes": subtypes,
                    },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "non_ability_text": null,
                    "flavor_name": null,
                    "keywords": [],
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "color_override": null,
                    "legalities": {}
                })
            };
        let cards = json!({
            "barry's land": card_json("Barry's Land", &["Basic"], &["Land"], &["Cloud"]),
            "snow-covered wastes": card_json("Snow-Covered Wastes", &["Basic", "Snow"], &["Land"], &[]),
            "savannah": card_json("Savannah", &[], &["Land"], &["Forest", "Plains"]),
            "grizzly bears": card_json("Grizzly Bears", &[], &["Creature"], &["Bear"]),
        });
        let db = CardDatabase::from_json_str(&cards.to_string()).expect("fixture db loads");

        // 1. Cube import classifies each drafted copy via off-stack `land_kind_for_card_type`.
        let list = "1 Barry's Land
1 Snow-Covered Wastes
1 Savannah
1 Grizzly Bears";
        let entries = crate::cube::parse_cube_list(list).expect("cube list parses");
        let imported = crate::cube::cube_cards_from_entries(&entries, &db).expect("cube imports");
        let imported_kind = |name: &str| {
            imported
                .iter()
                .find(|card| card.name == name)
                .expect(name)
                .land_kind
        };
        assert_eq!(
            imported_kind("Barry's Land"),
            Some(DraftWorkspaceLandKind::Basic)
        );
        assert_eq!(
            imported_kind("Snow-Covered Wastes"),
            Some(DraftWorkspaceLandKind::Basic)
        );
        assert_eq!(
            imported_kind("Savannah"),
            Some(DraftWorkspaceLandKind::Nonbasic)
        );
        assert_eq!(
            imported_kind("Grizzly Bears"),
            Some(DraftWorkspaceLandKind::Nonland)
        );

        // 2. Policy with DB and deck analysis agree on every card.
        let names = ["Barry's Land", "Snow-Covered Wastes", "Savannah"];
        let policy_with_db = resolve_workspace_policy_with_db(
            &DraftWorkspacePolicyRequest {
                addable_cards: vec!["Island".into()],
                drafted_deck: names.iter().map(|n| (*n).to_string()).collect(),
                ..Default::default()
            },
            Some(&db),
        );
        let analysis = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| physical(&format!("c-{i}"), n, ""))
                    .collect(),
                ..Default::default()
            },
        );
        let policy_is_basic = |name: &str| {
            policy_with_db
                .deck_counts
                .iter()
                .find(|entry| entry.name == name)
                .expect(name)
                .land_kind
                == Some(DraftWorkspaceLandKind::Basic)
        };
        let analysis_is_basic = |name: &str| {
            analysis
                .sections
                .iter()
                .flat_map(|section| section.rows.iter())
                .find(|row| row.name == name)
                .expect(name)
                .land_kind
                == Some(DraftWorkspaceLandKind::Basic)
        };
        for name in names {
            assert_eq!(
                policy_is_basic(name),
                analysis_is_basic(name),
                "policy and analysis must agree on {name}"
            );
        }
        assert!(policy_is_basic("Barry's Land"));
        assert!(policy_is_basic("Snow-Covered Wastes"));
        assert!(!policy_is_basic("Savannah"));

        // 3. Guest with NO local card database (`db = None`) classifies drafted basics
        // solely from the copies' carried `land_kind` forwarded into `deck_basic_lands`.
        let deck_basic_lands: Vec<String> = imported
            .iter()
            .filter(|card| card.land_kind == Some(DraftWorkspaceLandKind::Basic))
            .map(|card| card.name.clone())
            .collect();
        let guest_policy = resolve_workspace_policy(&DraftWorkspacePolicyRequest {
            addable_cards: vec!["Island".into()],
            drafted_deck: imported.iter().map(|card| card.name.clone()).collect(),
            deck_basic_lands,
            ..Default::default()
        });
        let guest_kind = |name: &str| {
            guest_policy
                .deck_counts
                .iter()
                .find(|entry| entry.name == name)
                .expect(name)
                .land_kind
        };
        assert_eq!(
            guest_kind("Barry's Land"),
            Some(DraftWorkspaceLandKind::Basic)
        );
        assert_eq!(
            guest_kind("Snow-Covered Wastes"),
            Some(DraftWorkspaceLandKind::Basic)
        );
        assert_eq!(guest_kind("Savannah"), None);
    }

    /// CR 205.1 + CR 205.4a + CR 205.4c: only a land with the Basic supertype is
    /// a basic land. A basic land type (Savannah) or the supertype on another
    /// card type (Omnipresent Impostor) does not make one, and a line that names
    /// no card type classifies nothing.
    #[test]
    fn land_kind_reads_printed_type_lines() {
        for (type_line, expected) in [
            ("Basic Land — Forest", Some(DraftWorkspaceLandKind::Basic)),
            ("Basic Land — Cloud", Some(DraftWorkspaceLandKind::Basic)),
            ("Basic Snow Land", Some(DraftWorkspaceLandKind::Basic)),
            ("Land — Gate", Some(DraftWorkspaceLandKind::Nonbasic)),
            (
                "Land — Forest Plains",
                Some(DraftWorkspaceLandKind::Nonbasic),
            ),
            ("Legendary Land", Some(DraftWorkspaceLandKind::Nonbasic)),
            ("Artifact Land", Some(DraftWorkspaceLandKind::Nonbasic)),
            (
                "Basic Creature — Shapeshifter",
                Some(DraftWorkspaceLandKind::Nonland),
            ),
            ("Instant", Some(DraftWorkspaceLandKind::Nonland)),
            ("", None),
            ("Summon Licid", None),
        ] {
            assert_eq!(land_kind_for_type_line(type_line), expected, "{type_line}");
        }
    }

    #[test]
    fn workspace_policy_uses_card_database_over_carried_basic_lands() {
        // CR 205.4c: the installed card database is authoritative, so a carried
        // `deck_basic_lands` that wrongly lists a nonbasic land (a Dragon's Maze
        // Guildgate) is overridden, and a genuine basic land is still recognized.
        use serde_json::json;

        let card_json =
            |name: &str, supertypes: &[&str], core_types: &[&str], subtypes: &[&str]| {
                json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": supertypes,
                        "core_types": core_types,
                        "subtypes": subtypes,
                    },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "non_ability_text": null,
                    "flavor_name": null,
                    "keywords": [],
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "color_override": null,
                    "legalities": {}
                })
            };
        let cards = json!({
            "dimir guildgate": card_json("Dimir Guildgate", &[], &["Land"], &["Gate"]),
            "plains": card_json("Plains", &["Basic"], &["Land"], &[]),
        });
        let db = CardDatabase::from_json_str(&cards.to_string()).expect("fixture db loads");

        let policy = resolve_workspace_policy_with_db(
            &DraftWorkspacePolicyRequest {
                addable_cards: vec!["Island".into()],
                drafted_deck: vec!["Dimir Guildgate".into(), "Plains".into()],
                deck_basic_lands: vec!["Dimir Guildgate".into(), "Plains".into()],
                ..Default::default()
            },
            Some(&db),
        );
        let kind = |name: &str| {
            policy
                .deck_counts
                .iter()
                .find(|entry| entry.name == name)
                .expect(name)
                .land_kind
        };
        assert_eq!(
            kind("Dimir Guildgate"),
            None,
            "Guildgate is nonbasic per the card database even though carried as basic"
        );
        assert_eq!(
            kind("Plains"),
            Some(DraftWorkspaceLandKind::Basic),
            "Plains is basic per the card database"
        );
    }

    #[test]
    fn pick_preview_matches_committed_legacy_draft_effect_pick_and_reports_signed_deltas() {
        use crate::pack_source::PackSource;
        use crate::session;
        use crate::types::{
            DraftAction, DraftClockPolicy, DraftConfig, DraftFlow, DraftKind, DraftPack, DraftSeat,
            DraftSelectionPolicy, DraftSession, DraftSource, PodPolicy, SpectatorVisibility,
            TournamentFormat,
        };
        use crate::view::filter_for_player;
        use engine::types::card::DraftEffect;
        use engine::types::player::PlayerId;

        struct EffectCubeSource;
        impl PackSource for EffectCubeSource {
            fn generate_pack(&self, _: &mut dyn rand::RngCore, seat: u8, round: u8) -> DraftPack {
                let make =
                    |id: &str,
                     name: &str,
                     cmc: u8,
                     colors: &[&str],
                     type_line: &str,
                     effect: Option<DraftEffect>| DraftCardInstance {
                        instance_id: format!("s{seat}-r{round}-{id}"),
                        name: name.to_string(),
                        set_code: "CUB".to_string(),
                        collector_number: "1".to_string(),
                        printing: None,
                        rarity: "common".to_string(),
                        colors: colors.iter().map(|c| (*c).to_string()).collect(),
                        cmc,
                        type_line: type_line.to_string(),
                        land_kind: None,
                        draft_effect: effect,
                    };
                DraftPack(vec![
                    make(
                        "lib",
                        "Cogwork Librarian",
                        4,
                        &[],
                        "Artifact Creature — Construct",
                        draft_effect_from_oracle_text(COGWORK_LIBRARIAN_TEXT),
                    ),
                    make("shock", "Shock", 1, &["R"], "Instant", None),
                    make("serra", "Serra Angel", 5, &["W"], "Creature — Angel", None),
                    make("bolt", "Lightning Bolt", 1, &["R"], "Instant", None),
                ])
            }
        }

        let db = fixture_db(&[
            ("cogwork librarian", cogwork_librarian_face()),
            (
                "shock",
                face(
                    "Shock",
                    "o-shock",
                    cost(&["Red"], 0),
                    &[],
                    &["Instant"],
                    &[],
                ),
            ),
            (
                "serra angel",
                face(
                    "Serra Angel",
                    "o-serra",
                    cost(&["White", "White"], 3),
                    &[],
                    &["Creature"],
                    &["Angel"],
                ),
            ),
            (
                "lightning bolt",
                face(
                    "Lightning Bolt",
                    "o-bolt",
                    cost(&["Red"], 0),
                    &[],
                    &["Instant"],
                    &[],
                ),
            ),
        ]);

        let pod_size = 8u8;
        let config = DraftConfig {
            flow: DraftFlow::LegacyBarrier,
            selection_policy: DraftSelectionPolicy::default(),
            clock_policy: DraftClockPolicy::default(),
            source: DraftSource::single_set("CUB".to_string()),
            set_code: "CUB".to_string(),
            kind: DraftKind::Premier,
            pod_size,
            cards_per_pack: 4,
            pack_count: 1,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 7,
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
        let mut session = DraftSession::new(config, seats, "EFFECT-PREVIEW-1".to_string());
        session::apply(
            &mut session,
            DraftAction::StartDraft,
            Some(&EffectCubeSource),
        )
        .unwrap();

        // Pick 1: seat 0 drafts Cogwork Librarian; all other seats pick their first card so packs pass.
        for seat in 0..pod_size {
            let pick_id = session.current_pack[usize::from(seat)].as_ref().unwrap().0[0]
                .instance_id
                .clone();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids: vec![pick_id],
                },
                None,
            )
            .unwrap();
        }

        // Pick 2: seat 0 activates Cogwork Librarian and selects Shock + Serra Angel.
        let view_before = filter_for_player(&session, 0);
        let librarian_id = view_before
            .draft_effects
            .iter()
            .find(|card| card.name == "Cogwork Librarian")
            .expect("Cogwork Librarian is offered as a draft effect")
            .instance_id
            .clone();
        let pack = view_before
            .current_pack
            .as_ref()
            .expect("seat 0 has a pack");
        let shock = pack.iter().find(|c| c.name == "Shock").unwrap().clone();
        let serra = pack
            .iter()
            .find(|c| c.name == "Serra Angel")
            .unwrap()
            .clone();

        let preview = analyze_pick_preview(
            &db,
            &DraftPickPreviewRequest {
                pool: view_before.pool.clone(),
                candidate_cards: vec![shock.clone(), serra.clone()],
                activated_effect_ids: vec![librarian_id.clone()],
            },
        );

        // Commit through the public PickWithDraftEffect path and compare.
        session::apply(
            &mut session,
            DraftAction::PickWithDraftEffect {
                seat: 0,
                effect_card_instance_id: librarian_id,
                card_instance_ids: vec![shock.instance_id.clone(), serra.instance_id.clone()],
            },
            None,
        )
        .unwrap();
        let view_after = filter_for_player(&session, 0);
        let committed = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: view_after.pool.clone(),
                ..Default::default()
            },
        );

        assert_eq!(
            preview.projected.as_ref(),
            Some(&committed),
            "preview immediately before committing must agree with committed pool and statistics"
        );
        let impact = preview.impact.expect("all cards resolved");
        assert_eq!(impact.curve_deltas, [0, 1, 0, 0, -1, 1, 0]);
        assert_eq!(
            impact.section_deltas,
            vec![
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::Creatures,
                    delta: 0,
                },
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::NoncreatureSpells,
                    delta: 1,
                },
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::Lands,
                    delta: 0,
                },
            ]
        );
        assert_eq!(
            impact.color_deltas,
            DraftPoolColorDeltas {
                white: 1,
                blue: 0,
                black: 0,
                red: 1,
                green: 0,
            }
        );
        assert!((impact.mean_mana_value - 3.0).abs() < f64::EPSILON);
        assert!((impact.mean_mana_value_delta - (-1.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn pick_preview_matches_committed_fifo_effect_pick_and_reports_negative_section_and_curve_deltas(
    ) {
        use crate::pack_source::PackSource;
        use crate::session;
        use crate::types::{
            DraftAction, DraftClockPolicy, DraftConfig, DraftFlow, DraftKind, DraftPack, DraftSeat,
            DraftSelectionPolicy, DraftSession, DraftSessionId, DraftSource, PodPolicy,
            SpectatorVisibility, TournamentFormat,
        };
        use crate::view::filter_for_player;
        use engine::types::card::DraftEffect;
        use engine::types::player::PlayerId;

        struct FifoEffectSource;
        impl PackSource for FifoEffectSource {
            fn generate_pack(&self, _: &mut dyn rand::RngCore, seat: u8, round: u8) -> DraftPack {
                let make =
                    |id: &str,
                     name: &str,
                     cmc: u8,
                     colors: &[&str],
                     type_line: &str,
                     effect: Option<DraftEffect>| DraftCardInstance {
                        instance_id: format!("s{seat}-r{round}-{id}"),
                        name: name.to_string(),
                        set_code: "CUB".to_string(),
                        collector_number: "1".to_string(),
                        printing: None,
                        rarity: "common".to_string(),
                        colors: colors.iter().map(|c| (*c).to_string()).collect(),
                        cmc,
                        type_line: type_line.to_string(),
                        land_kind: None,
                        draft_effect: effect,
                    };
                DraftPack(vec![
                    make(
                        "lib",
                        "Cogwork Librarian",
                        4,
                        &[],
                        "Artifact Creature — Construct",
                        draft_effect_from_oracle_text(COGWORK_LIBRARIAN_TEXT),
                    ),
                    make("shock", "Shock", 1, &["R"], "Instant", None),
                    make("bolt", "Lightning Bolt", 1, &["R"], "Instant", None),
                    make("serra", "Serra Angel", 5, &["W"], "Creature — Angel", None),
                ])
            }
        }

        let db = fixture_db(&[
            ("cogwork librarian", cogwork_librarian_face()),
            (
                "shock",
                face(
                    "Shock",
                    "o-shock",
                    cost(&["Red"], 0),
                    &[],
                    &["Instant"],
                    &[],
                ),
            ),
            (
                "lightning bolt",
                face(
                    "Lightning Bolt",
                    "o-bolt",
                    cost(&["Red"], 0),
                    &[],
                    &["Instant"],
                    &[],
                ),
            ),
            (
                "serra angel",
                face(
                    "Serra Angel",
                    "o-serra",
                    cost(&["White", "White"], 3),
                    &[],
                    &["Creature"],
                    &["Angel"],
                ),
            ),
        ]);

        let pod_size = 2u8;
        let config = DraftConfig {
            flow: DraftFlow::FifoAsync,
            selection_policy: DraftSelectionPolicy::default(),
            clock_policy: DraftClockPolicy::default(),
            source: DraftSource::single_set("CUB".to_string()),
            set_code: "CUB".to_string(),
            kind: DraftKind::Premier,
            pod_size,
            cards_per_pack: 4,
            pack_count: 1,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 11,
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
        let mut session = DraftSession::new_fifo(
            config,
            seats,
            "FIFO-EFFECT-PREVIEW".to_string(),
            DraftSessionId("fifo-effect-preview".to_string()),
        )
        .unwrap();
        session::apply_at(
            &mut session,
            DraftAction::StartDraft,
            Some(&FifoEffectSource),
            1_000,
        )
        .unwrap();

        // Both seats pick card 0 (Cogwork Librarian) via FIFO Select so packs advance.
        for seat in 0..pod_size {
            let view = filter_for_player(&session, seat);
            let prompt_id = session.fifo.as_ref().unwrap().seats[usize::from(seat)]
                .prompt
                .as_ref()
                .unwrap()
                .id
                .clone();
            let pick_id = view.current_pack.as_ref().unwrap()[0].instance_id.clone();
            session::apply_at(
                &mut session,
                DraftAction::Select {
                    seat,
                    prompt_id,
                    picked_card_instance_ids: vec![pick_id],
                    burned_card_instance_ids: vec![],
                    effect_card_instance_ids: vec![],
                },
                None,
                2_000 + u64::from(seat),
            )
            .unwrap();
        }

        // Seat 0 activates Cogwork Librarian to take two Instants (Shock + Lightning Bolt),
        // reducing creatures by 1 and 4-drops by 1.
        let view_before = filter_for_player(&session, 0);
        let prompt_id = session.fifo.as_ref().unwrap().seats[0]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let librarian_id = view_before.pool[0].instance_id.clone();
        let pack = view_before.current_pack.as_ref().unwrap();
        let shock = pack.iter().find(|c| c.name == "Shock").unwrap().clone();
        let bolt = pack
            .iter()
            .find(|c| c.name == "Lightning Bolt")
            .unwrap()
            .clone();

        let preview = analyze_pick_preview(
            &db,
            &DraftPickPreviewRequest {
                pool: view_before.pool.clone(),
                candidate_cards: vec![shock.clone(), bolt.clone()],
                activated_effect_ids: vec![librarian_id.clone()],
            },
        );

        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 0,
                prompt_id,
                picked_card_instance_ids: vec![shock.instance_id.clone(), bolt.instance_id.clone()],
                burned_card_instance_ids: vec![],
                effect_card_instance_ids: vec![librarian_id],
            },
            None,
            3_000,
        )
        .unwrap();
        let view_after = filter_for_player(&session, 0);
        let committed = analyze_workspace_deck(
            &db,
            &DraftWorkspaceDeckRequest {
                physical_deck: view_after.pool.clone(),
                ..Default::default()
            },
        );

        assert_eq!(preview.projected.as_ref(), Some(&committed));
        let impact = preview.impact.expect("all cards resolved");
        assert_eq!(impact.curve_deltas, [0, 2, 0, 0, -1, 0, 0]);
        assert_eq!(
            impact.section_deltas,
            vec![
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::Creatures,
                    delta: -1,
                },
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::NoncreatureSpells,
                    delta: 2,
                },
                DraftWorkspaceSectionDelta {
                    kind: DraftWorkspaceDeckSectionKind::Lands,
                    delta: 0,
                },
            ]
        );
        // CR 105.2: with no colored mana symbol the returned Librarian has no
        // color to lose, so the only color change is the two red picks.
        assert_eq!(
            impact.color_deltas,
            DraftPoolColorDeltas {
                red: 2,
                ..Default::default()
            }
        );

        // Invalid effect ID suppresses projected analysis and impact entirely.
        let invalid = analyze_pick_preview(
            &db,
            &DraftPickPreviewRequest {
                pool: view_before.pool.clone(),
                candidate_cards: vec![shock],
                activated_effect_ids: vec!["not-in-pool".to_string()],
            },
        );
        assert!(invalid.projected.is_none());
        assert!(invalid.impact.is_none());
    }
}
