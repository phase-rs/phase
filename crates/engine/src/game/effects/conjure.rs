use crate::game::game_object::{GameObject, LinkedColor};
use crate::game::layers::compute_current_copiable_values;
use crate::game::printed_cards::{apply_card_face_to_object, install_copiable_values_as_base};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::zones;
use crate::types::ability::{
    ConjureSource, CopiableValues, Effect, EffectError, EffectKind, LibraryPosition,
    ResolvedAbility, TargetFilter,
};
use crate::types::card::CardFace;
use crate::types::events::{ConjuredCardAudience, ConjuredCardName, GameEvent};
use crate::types::game_state::RandomDraw;
use crate::types::game_state::{CopiedCardData, GameState};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// The fully-resolved identity of a conjured card for one `ConjureCard` entry.
enum ConjuredIdentity {
    /// A specific named card; `face` is its printed `CardFace` from the registry
    /// or the card database (`None` when neither has the card). Boxed to keep the enum
    /// small (clippy::large_enum_variant).
    Named {
        name: String,
        face: Option<Box<CardFace>>,
    },
    /// CR 707.2: a duplicate of a referenced card — the referenced card's current
    /// copiable values, applied to the conjured card so it has real
    /// characteristics. Boxed to keep the enum small (clippy::large_enum_variant).
    Duplicate(Box<CopiableValues>),
}

impl ConjuredIdentity {
    fn named(state: &GameState, name: &str) -> Self {
        // The registry holds what the cards of the game can reach when it starts or loads. A card
        // from outside them, such as a Momir token, can name others.
        let from_database = || {
            let db = state.card_db.as_deref()?;
            let digital = state.format_config.format.admits_digital_only_cards();
            let current = state.copied_card_data == CopiedCardData::BroughtByAbility;
            db.get_face_by_name(name).filter(|_| digital && current)
        };
        Self::Named {
            name: name.to_owned(),
            face: state
                .card_face_registry
                .get(&name.to_lowercase())
                .or_else(from_database)
                .cloned()
                .map(Box::new),
        }
    }

    fn install(&self, object: &mut GameObject) {
        object.is_token = false;
        match self {
            Self::Named {
                face: Some(face), ..
            } => apply_card_face_to_object(object, face),
            Self::Named { face: None, .. } => {}
            Self::Duplicate(values) => install_copiable_values_as_base(object, values),
        }
    }
}

pub(crate) fn named_battlefield_entrant(
    state: &mut GameState,
    owner: PlayerId,
    name: &str,
) -> GameObject {
    let mut card =
        zones::new_detached_object(state, CardId(0), owner, name.to_owned(), Zone::Battlefield);
    ConjuredIdentity::named(state, name).install(&mut card);
    card
}

/// Digital-only keyword action (no CR entry): Conjure creates a card from outside
/// the game and places it into a specified zone. Unlike tokens, conjured cards are
/// "real" cards with full card characteristics (mana value, types, abilities, etc.).
///
/// For a `Named` source the handler looks up the card from
/// `state.card_face_registry` (populated at game init by
/// `rehydrate_game_from_card_db`) and applies its printed face via
/// `apply_card_face_to_object`. For a `Duplicate` source (CR 707.2) it resolves
/// the referenced card and applies that card's current copiable values via
/// `apply_copiable_values`, so the conjured card has full characteristics
/// regardless of whether its name is in the (scoped) registry.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_with_named_card(state, ability, ConjuredCardName::Announced, events)
}

/// [`resolve`], told whether the names in the instruction are its public text or
/// the outcome of a secret choice (a spellbook draft).
pub(super) fn resolve_with_named_card(
    state: &mut GameState,
    ability: &ResolvedAbility,
    named_card: ConjuredCardName,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (cards, destination, tapped, library_position, library_players) = match &ability.effect {
        Effect::Conjure {
            cards,
            destination,
            tapped,
            library_position,
            library_players,
        } => (
            cards,
            *destination,
            *tapped,
            library_position.clone(),
            library_players.clone(),
        ),
        _ => return Ok(()),
    };

    // Which players' libraries receive the conjured cards. `None` (every conjure
    // except the Alchemy "each player's library" fan-out) is the controller only,
    // preserving the historical single-recipient behavior. `Some(PlayerFilter)`
    // expands to each affected player, so a card conjured "into … each player's
    // library" lands one independent copy in every player's own library, owned by
    // that player (Sandcloud Harbinger). Non-eliminated players only (CR 104.3a).
    let recipients: Vec<PlayerId> = match &library_players {
        None => vec![ability.controller],
        Some(scope) => state
            .players
            .iter()
            .map(|p| p.id)
            .filter(|&pid| {
                crate::game::effects::matches_player_scope(
                    state,
                    pid,
                    scope,
                    ability.controller,
                    ability.source_id,
                )
            })
            .collect(),
    };

    // Positional library conjures are placed only after every copy for a recipient
    // exists, so the final top-N window is computed atomically. Placing copies one at
    // a time lets a later insertion shove an earlier copy out of the window (a copy at
    // index N-1 pushed to N by a sibling inserted above it). Keyed by recipient and
    // populated only for the positional-library arm; each entry lists that recipient's
    // just-conjured copies in creation order (they sit at the bottom of the library).
    let mut library_placements: Vec<(PlayerId, Vec<ObjectId>)> = Vec::new();

    // CR 608.2c (chain-created referent, digital-only mechanic): every object
    // conjured by this resolution, in creation order. Published as
    // `state.last_created_token_ids` below so a same-chain "it" that follows a
    // conjure (Agent of Raffine's "... into your hand. It perpetually gains
    // ...") resolves to the card just conjured via `TargetFilter::LastCreated`,
    // mirroring the token/copy-token producers (`game/effects/token.rs`).
    let mut created_ids: Vec<ObjectId> = Vec::new();

    for conjure_card in cards {
        let count =
            resolve_quantity_with_targets(state, &conjure_card.count, ability).max(0) as u32;

        // Resolve the conjured card's full identity (CR 707.2):
        // - `Named`: look up the printed face from the registry by name.
        // - `Duplicate`: resolve the referenced card (it is in play with a full
        //   CardFace) and snapshot its *current copiable values* directly, so the
        //   conjured card carries real characteristics (types, mana cost, P/T,
        //   abilities) — not just a name. A name->registry round-trip would miss
        //   here because the registry only preloads statically-named conjures.
        // An unresolved reference conjures nothing.
        let (identity, name_disclosure) = match &conjure_card.source {
            ConjureSource::Named { name } => (ConjuredIdentity::named(state, name), named_card),
            ConjureSource::Duplicate { duplicate_of } => {
                let Some(original) = resolve_duplicate_reference(state, ability, duplicate_of)
                else {
                    continue;
                };
                let Some(values) = compute_current_copiable_values(state, original) else {
                    continue;
                };
                // CR 400.2 + CR 708.5: only a face-up original in a public zone
                // tells every player which card the duplicate is.
                let name_disclosure = match state.objects.get(&original) {
                    Some(object) if object.zone.is_public() && !object.face_down => {
                        ConjuredCardName::Announced
                    }
                    _ => ConjuredCardName::Secret,
                };
                (
                    ConjuredIdentity::Duplicate(Box::new(values)),
                    name_disclosure,
                )
            }
        };
        let card_name = match &identity {
            ConjuredIdentity::Named { name, .. } => name.clone(),
            ConjuredIdentity::Duplicate(values) => values.name.clone(),
        };

        // One independent copy per affected player, each in that player's own
        // library. For the single-recipient default (`recipients == [controller]`)
        // this is exactly the historical behavior.
        for &recipient in &recipients {
            for _ in 0..count {
                let obj_id = zones::create_object(
                    state,
                    CardId(0),
                    recipient,
                    card_name.clone(),
                    destination,
                );
                created_ids.push(obj_id);

                // CR 613.7d: an object receives a timestamp when it enters a zone.
                // Stage 2 stamps battlefield entries only, so only draw one when the
                // conjured card lands on the battlefield. Drawn before the `get_mut`
                // borrow (`next_timestamp` takes `&mut self`).
                let entry_timestamp =
                    (destination == Zone::Battlefield).then(|| state.next_timestamp());

                if let Some(obj) = state.objects.get_mut(&obj_id) {
                    identity.install(obj);

                    if destination == Zone::Battlefield {
                        // CR 302.6: A creature entering the battlefield has summoning
                        // sickness unless its controller has controlled it continuously
                        // since their most recent turn began. A conjured permanent is a
                        // brand-new object, so it must run the same entry reset (summoning
                        // sickness, marked damage, per-turn activation flags) as any other
                        // battlefield entry — otherwise a conjured creature could attack or
                        // tap for {T} costs the turn it appears. Delegate to the single
                        // authority rather than setting flags ad hoc.
                        obj.reset_for_battlefield_entry(
                            state.turn_number,
                            entry_timestamp.expect("battlefield entry draws a timestamp"),
                        );

                        // Apply tapped state for "onto the battlefield tapped" patterns.
                        if tapped {
                            obj.tapped = true;
                        }
                    }
                }

                if destination == Zone::Battlefield {
                    // Battlefield entry: incremental re-derive candidate for this
                    // conjured object (escalates to Full if it sources effects/etc.).
                    crate::game::layers::mark_layers_entered(state, obj_id);

                    // CR 607.2d: this loop cannot pause for "as this enters, choose
                    // a color", so a permanent that owed the choice is marked apart
                    // from one that made none (CR 607.5a).
                    if owes_entry_color_choice(state, obj_id) {
                        if let Some(obj) = state.objects.get_mut(&obj_id) {
                            obj.linked_color = LinkedColor::Legacy;
                        }
                    }

                    // CR 603.6a: Conjuring places a card from outside the game
                    // directly onto the battlefield — a zone change from `None`.
                    // Emit `ZoneChanged { from: None, to: Battlefield }` (in addition to
                    // `ObjectConjured`, which animation/logging consumers still read) so
                    // every enters-the-battlefield triggered ability fires through the
                    // same matcher path used for normal entries and token creation
                    // (e.g. Verdant Dread's "another Verdant Dread enters" manifest-dread
                    // trigger, Soul Warden, Panharmonicon). Without this the conjured
                    // permanent enters silently and no ETB ability ever triggers.
                    //
                    // Conjuring is an Alchemy/Arena digital-only mechanic with NO
                    // Comprehensive Rules entry — the string "conjure" does not occur in the
                    // CR. The rules cited here are the ones the operation borrows: CR 400.7
                    // (the zone change), CR 608.2i (the battlefield-entry bookkeeping),
                    // CR 603.2c + CR 603.6a (why the index is load-bearing for batched ETB
                    // triggers).
                    //
                    // CR 400.7 + CR 608.2i + CR 603.2c: route the record and the emit through
                    // the single `from: None → Battlefield` authority so the emitted record
                    // carries this turn's real zone-change index instead of the `0`
                    // placeholder, and so the CR 608.2i battlefield-entry row is written
                    // exactly once (the authority calls `record_battlefield_entry` itself —
                    // a co-located second call here would double-count it).
                    crate::game::zones::record_and_emit_entry_from_no_zone(state, obj_id, events)
                        .expect("conjured object was just created");
                }

                events.push(GameEvent::ObjectConjured {
                    object_id: obj_id,
                    name: card_name.clone(),
                    audience: ConjuredCardAudience::for_arrival(
                        recipient,
                        destination,
                        name_disclosure,
                    ),
                });

                // `create_object` appended this copy to the bottom of the recipient's
                // library. Defer positional placement until every copy exists so the
                // whole group is slotted into the final top-N window atomically.
                if destination == Zone::Library && library_position.is_some() {
                    match library_placements
                        .iter_mut()
                        .find(|(pid, _)| *pid == recipient)
                    {
                        Some((_, ids)) => ids.push(obj_id),
                        None => library_placements.push((recipient, vec![obj_id])),
                    }
                }
            }
        }
    }

    // Positional library placement, once per recipient across the whole instruction
    // (see `library_placements` above): the recipient's just-conjured copies are
    // slotted together so every copy honors `position` against the final library.
    if let Some(position) = &library_position {
        if destination == Zone::Library {
            for (recipient, obj_ids) in &library_placements {
                place_conjured_in_library(state, ability, *recipient, obj_ids, position);
            }
        }
    }

    // A library reorder can change which card is on top of a library. If any
    // active continuous static is gated on the top card of a library (CR 611.3a:
    // a `TopOfLibraryMatches` ability such as Vampire Nocturnus, "as long as the
    // top card of your library is black …"), invalidate the cached layer
    // derivation so it re-evaluates against the new top — the same invalidation
    // seam every other top-of-library mutation (draw, mill, shuffle, put-on-top)
    // routes through. Only the positional-library conjure reorders; other
    // destinations append and never disturb an existing top card.
    if destination == Zone::Library && library_position.is_some() {
        crate::game::layers::mark_layers_full_if_dimension_read_live(
            state,
            crate::game::layers::LayerInvalidationDimension::TopOfLibrary,
        );
    }

    // ASSIGNS `state.last_created_token_ids` (never appended), matching every
    // other token/copy producer's convention — a pre-existing publication from
    // an earlier clause in this same resolution must not leak into a later,
    // unrelated "it" (see `game/effects/token.rs`'s equivalent assignment).
    state.last_created_token_ids = created_ids;

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Conjure,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 614.12 + CR 614.12a: whether the permanent `id`, just placed on the
/// battlefield, has "as this enters, choose a color" once the continuous effects
/// that apply to it do (Dress Down removes it). Read on a copy of the state, so
/// the entry itself sees the same layers as before.
fn owes_entry_color_choice(state: &GameState, id: ObjectId) -> bool {
    use crate::game::replacement::current_self_enter_color_choice;

    if current_self_enter_color_choice(state, id).is_none() {
        return false;
    }
    let mut board = state.clone();
    crate::game::layers::flush_layers(&mut board);
    current_self_enter_color_choice(&board, id).is_some()
}

/// CR 707.2: Resolve a duplicate-conjure reference to the name of the card being
/// copied. The reference is either the inherited parent target ("it" / "that
/// card") or an explicit target ("target … card exiled with ~"); either way it
/// resolves to a single object whose name identifies the card to conjure.
fn resolve_duplicate_reference(
    state: &GameState,
    ability: &ResolvedAbility,
    reference: &TargetFilter,
) -> Option<ObjectId> {
    // CR 608.2h: only the referent's name is read.
    crate::game::effects::resolved_effect_object_ids_with(
        state,
        ability,
        reference,
        crate::game::targeting::ReferentRead::Inform,
    )
    .into_iter()
    .next()
}

/// Place every just-conjured copy for one recipient into `owner`'s library at the
/// slots named by `position`, atomically across the whole group. `create_object`
/// appended each copy to the bottom of `owner`'s library in creation order; this
/// removes them and re-inserts the group so the final ordering honors `position`.
///
/// Atomicity is required for the parser-reachable `RandomWithinTop` arm (Alchemy
/// "into the top N cards … at random"): each copy must remain inside the *final*
/// top-N window after the entire instruction resolves. Placing copies one at a time
/// — as an earlier design did — lets a later insertion shove an earlier copy past
/// slot N (a copy at index N-1 pushed to N by a sibling inserted above it). Reserving
/// the whole window and interleaving the copies among the top existing cards once
/// guarantees every copy lands inside the window regardless of insertion order.
///
/// `owner` is the recipient (the controller for "your library", or each affected
/// player for the "each player's library" fan-out), not necessarily the ability's
/// controller. Only `RandomWithinTop` is produced by the parser today; the other
/// positions are honored for completeness so the field composes with any future
/// positional conjure.
fn place_conjured_in_library(
    state: &mut GameState,
    ability: &ResolvedAbility,
    owner: PlayerId,
    conjured: &[ObjectId],
    position: &LibraryPosition,
) {
    if conjured.is_empty() {
        return;
    }
    if !state.players.iter().any(|p| p.id == owner) {
        return;
    }
    // The recipient's existing library, with the just-conjured copies (currently at
    // the bottom in creation order) removed, so index math and the random window
    // treat the copies as being *inserted* among the existing cards.
    let mut rest: Vec<ObjectId> = state
        .library_of(owner)
        .iter()
        .copied()
        .filter(|id| !conjured.contains(id))
        .collect();
    let k = conjured.len();

    let final_library: Vec<ObjectId> = match position {
        LibraryPosition::Top => {
            rest.splice(0..0, conjured.iter().copied());
            rest
        }
        LibraryPosition::Bottom => {
            rest.extend(conjured.iter().copied());
            rest
        }
        // 1-based ("second from the top" => n=2, index 1); clamped to the bottom.
        LibraryPosition::NthFromTop { n } => {
            let at = (*n as usize).saturating_sub(1).min(rest.len());
            rest.splice(at..at, conjured.iter().copied());
            rest
        }
        LibraryPosition::BeneathTop { depth } => {
            let at = (resolve_quantity_with_targets(state, depth, ability).max(0) as usize)
                .min(rest.len());
            rest.splice(at..at, conjured.iter().copied());
            rest
        }
        // Digital-only Alchemy (no CR entry): the final top-`window` slots hold all
        // `k` copies plus the top `window - k` existing cards; the remaining existing
        // cards follow. Interleaving each copy at a uniformly random slot inside that
        // window keeps every copy within the top N of the *final* library, whatever
        // the order — a copy can never be displaced past N by a sibling.
        LibraryPosition::RandomWithinTop { n } => {
            let n = resolve_quantity_with_targets(state, n, ability).max(1) as usize;
            let window = n.min(rest.len() + k);
            let existing_in_window = window.saturating_sub(k);
            let tail = rest.split_off(existing_in_window.min(rest.len()));
            let mut head = rest; // the top `existing_in_window` existing cards
            for &id in conjured {
                // `window` is the final top-N size; `head.len() + 1` is the
                // slots available after this insert. Delegates to the single
                // authority so zone-pipeline exhaustiveness arms stay identical.
                let slot = zones::random_top_slot_index(
                    &mut state.rng.draw(RandomDraw::Placement),
                    window,
                    head.len() + 1,
                );
                head.insert(slot, id);
            }
            head.extend(tail);
            head
        }
    };

    // allow-raw-zone: in-library reorder of just-conjured cards, not a zone event.
    *state.library_of_mut(owner) = final_library.into_iter().collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::synthesis::KeywordTriggerInstaller;
    use crate::game::object_reads::Reader;
    use crate::game::triggers::process_triggers;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ConjureCard, Effect, LibraryPosition, QuantityExpr,
        TargetFilter, TargetRef, TriggerDefinition, TriggerDefinitionOccurrenceRef,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;
    use crate::types::triggers::TriggerMode;

    /// Issue #5614: "conjure a duplicate … into the top five cards of your library
    /// at random" must land the conjured card in a random slot AMONG the top five —
    /// not push it to the bottom (the collapsed `Zone::Library` behavior). Runs many
    /// conjures against a large library and asserts every one lands within the top
    /// five and that the slot actually varies (proving it is random, not a fixed
    /// top/bottom placement). Reverting `place_conjured_in_library` — which leaves
    /// the card at the bottom `create_object` places it — fails this test.
    #[test]
    fn conjure_random_within_top_lands_among_top_n_and_varies() {
        use crate::types::ability::LibraryPosition;
        use std::collections::HashSet;

        let mut state = GameState::new_two_player(42);

        // A library far larger than N, so "top five" is a genuine constraint.
        for i in 0..20 {
            crate::game::zones::create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                format!("Filler {i}"),
                Zone::Library,
            );
        }

        let mut indices = HashSet::new();
        for iter in 0..40 {
            let name = format!("Conjured {iter}");
            let ability = ResolvedAbility::new(
                Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named { name: name.clone() },
                        count: QuantityExpr::Fixed { value: 1 },
                    }],
                    destination: Zone::Library,
                    tapped: false,
                    library_position: Some(LibraryPosition::RandomWithinTop {
                        n: QuantityExpr::Fixed { value: 5 },
                    }),
                    library_players: None,
                },
                vec![],
                ObjectId(99),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();

            let library = &state.players[0].library;
            let index = library
                .iter()
                .position(|id| state.objects[id].name == name)
                .expect("conjured card is in the library");
            assert!(
                index < 5,
                "conjured card must land among the top five, got index {index}"
            );
            indices.insert(index);
        }

        // The slot is drawn from the RNG, so across 40 conjures more than one
        // distinct position must appear — a fixed top (always 0) or bottom
        // placement would collapse this set to a single value.
        assert!(
            indices.len() > 1,
            "random-within-top slot should vary across draws, saw {indices:?}"
        );
    }

    /// Issue #5614 (re-review blocker): a MULTI-card positional conjure must keep
    /// EVERY copy within the final top-N window, and that must be proven against the
    /// ADVERSE insertion order. The replaced per-copy design inserted each copy into
    /// the *current* library and mutated it between insertions, so a copy placed near
    /// slot n-1 could be shoved PAST slot n by a later sibling inserted above it —
    /// landing outside the top n (exactly the "one of the three ends up outside its
    /// top ten" flaw for Sandcloud Harbinger). Conjuring three copies into the top
    /// FIVE of a ten-card library leaves that room (n > count), so a per-copy order
    /// can displace a copy; the atomic placement reserves the whole window up front
    /// and keeps every copy in-window regardless of insertion order.
    ///
    /// Deterministic witness: a single seed could sample a benign order (e.g.
    /// successive slots 0, 1, 2 keep all copies in-window even per-copy), so the
    /// resolver is swept over a FIXED seed range instead. The atomic placement holds
    /// the invariant for EVERY seed, so reverting to the per-copy algorithm fails this
    /// test on the adverse seeds in the range. Verified against the reverted per-copy
    /// arm: it displaces a copy to index >= 5 for seeds in `0..64` (first at seed 3),
    /// so this sweep deterministically fails when the atomic block is undone.
    #[test]
    fn conjure_multiple_into_top_n_keeps_every_copy_in_final_window() {
        use crate::types::ability::LibraryPosition;

        for seed in 0..64 {
            let mut state = GameState::new_two_player(seed);

            // Ten existing cards, so "top five" is tighter than the library and a
            // displaced copy is genuinely pushed outside the window.
            for i in 0..10 {
                crate::game::zones::create_object(
                    &mut state,
                    CardId(0),
                    PlayerId(0),
                    format!("Filler {i}"),
                    Zone::Library,
                );
            }

            // Three copies into the top five: n > count leaves room for the per-copy
            // order to shove an earlier copy past slot 5, which the atomic placement
            // must prevent for every sampled slot sequence.
            let ability = ResolvedAbility::new(
                Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named {
                            name: "Conjured".to_string(),
                        },
                        count: QuantityExpr::Fixed { value: 3 },
                    }],
                    destination: Zone::Library,
                    tapped: false,
                    library_position: Some(LibraryPosition::RandomWithinTop {
                        n: QuantityExpr::Fixed { value: 5 },
                    }),
                    library_players: None,
                },
                vec![],
                ObjectId(99),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();

            let library = &state.players[0].library;
            let conjured: Vec<ObjectId> = library
                .iter()
                .copied()
                .filter(|id| state.objects[id].name == "Conjured")
                .collect();
            assert_eq!(
                conjured.len(),
                3,
                "all three copies must be conjured into the library (seed {seed})"
            );

            // Every copy stays within the final top five. The old per-copy design
            // cannot guarantee this: a later sibling can shove an earlier copy past
            // slot 5, the exact displacement the atomic reservation eliminates.
            for id in &conjured {
                let index = library.iter().position(|x| x == id).unwrap();
                assert!(
                    index < 5,
                    "conjured copy must stay within the final top five, got index {index} (seed {seed})"
                );
            }
        }
    }

    #[test]
    fn battlefield_conjure_records_zone_change_for_turn_history() {
        let mut state = GameState::new_two_player(7);
        let ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: "Verdant Dread".to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination: Zone::Battlefield,
                tapped: false,
                library_position: None,
                library_players: None,
            },
            vec![],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let zone_change = events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from,
                    to,
                    ..
                } => Some((*object_id, *from, *to)),
                _ => None,
            })
            .expect("conjuring onto the battlefield emits ZoneChanged");

        assert_eq!(zone_change.1, None);
        assert_eq!(zone_change.2, Zone::Battlefield);
        assert_eq!(state.zone_changes_this_turn.len(), 1);
        assert_eq!(state.zone_changes_this_turn[0].object_id, zone_change.0);
        assert_eq!(state.zone_changes_this_turn[0].from_zone, None);
        assert_eq!(state.zone_changes_this_turn[0].to_zone, Zone::Battlefield);
    }

    /// CR 707.2: "conjure a duplicate of <reference>" copies the referenced
    /// card by name into the destination — a new, distinct real card object.
    #[test]
    fn duplicate_conjure_copies_referenced_card_characteristics() {
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(7);
        // A referenced creature card (in exile) with real characteristics — these
        // must flow into the conjured duplicate (CR 707.2), not just the name.
        let referenced = crate::game::zones::create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&referenced).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_copiable_base_power(Some(2));
            obj.set_copiable_base_toughness(Some(2));
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            std::sync::Arc::make_mut(&mut obj.base_trigger_definitions).push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::Attacks),
            );
            obj.materialize_base_trigger_definitions();
        }
        // The conjure ability inherits the referenced card as its target, so the
        // anaphoric `ParentTarget` reference resolves to it.
        let ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Duplicate {
                        duplicate_of: TargetFilter::ParentTarget,
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination: Zone::Hand,
                tapped: false,
                library_position: None,
                library_players: None,
            },
            vec![TargetRef::Object(referenced)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // A new card (distinct from the referenced one) is conjured into hand.
        let conjured_id = *state.players[0]
            .hand
            .iter()
            .find(|id| **id != referenced)
            .expect("duplicate-conjure should create a card in hand");
        let conjured = &state.objects[&conjured_id];

        // CR 707.2: the conjured card carries the referenced card's copiable
        // characteristics — name, types, and P/T — not merely its name.
        assert_eq!(conjured.name, "Grizzly Bears");
        assert!(
            conjured.card_types.core_types.contains(&CoreType::Creature),
            "conjured duplicate must copy the creature type, got {:?}",
            conjured.card_types.core_types
        );
        assert_eq!(
            conjured.power(Reader::Outside),
            Some(2),
            "conjured duplicate must copy the referenced card's power"
        );
        assert_eq!(conjured.toughness(Reader::Outside), Some(2));
        assert!(
            !conjured.is_token,
            "conjured cards are real cards, not tokens"
        );
        assert!(matches!(
            conjured
                .trigger_definitions
                .iter_all()
                .next()
                .map(|entry| &entry.occurrence),
            Some(crate::types::ability::TriggerDefinitionOccurrenceRef::Printed { .. })
        ));
        assert!(
            !matches!(
                conjured
                    .trigger_definitions
                    .iter_all()
                    .next()
                    .map(|entry| &entry.occurrence),
                Some(crate::types::ability::TriggerDefinitionOccurrenceRef::CopiedValue { .. })
            ),
            "duplicate conjure installs a new base set, never a copy-effect occurrence"
        );
    }

    #[test]
    fn duplicate_conjure_two_objects_keep_distinct_base_sets_and_fire_independently() {
        let mut state = GameState::new_two_player(7);
        let explicit = TriggerDefinition::new(TriggerMode::ChangesZone)
            .destination(Zone::Battlefield)
            .valid_card(TargetFilter::SelfRef)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
            ));
        let referenced = crate::game::zones::create_object(
            &mut state,
            CardId(6),
            PlayerId(0),
            "Fabricating Duplicate".to_string(),
            Zone::Exile,
        );
        {
            let object = state.objects.get_mut(&referenced).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.keywords = vec![Keyword::Fabricate(1)];
            object.base_keywords = object.keywords.clone();
            object.base_trigger_definitions = std::sync::Arc::new(vec![explicit.clone()]);
            object.materialize_base_trigger_definitions();
        }
        let ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Duplicate {
                        duplicate_of: TargetFilter::ParentTarget,
                    },
                    count: QuantityExpr::Fixed { value: 2 },
                }],
                destination: Zone::Battlefield,
                tapped: false,
                library_position: None,
                library_players: None,
            },
            vec![TargetRef::Object(referenced)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("duplicate conjure resolves");

        let duplicated = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ObjectConjured { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            duplicated.len(),
            2,
            "the production resolver creates two objects"
        );

        let trigger_surface = |state: &GameState, object_id: ObjectId| {
            let object = &state.objects[&object_id];
            object
                .trigger_definitions
                .iter_all()
                .map(|entry| {
                    (
                        object.trigger_definition_ref(entry),
                        entry.definition.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let first_surface = trigger_surface(&state, duplicated[0]);
        let second_surface = trigger_surface(&state, duplicated[1]);
        assert_eq!(
            first_surface.len(),
            2,
            "explicit plus Fabricate companion slots"
        );
        assert_eq!(
            second_surface.len(),
            2,
            "explicit plus Fabricate companion slots"
        );
        assert_eq!(first_surface[0].1, explicit);
        assert!(KeywordTriggerInstaller::trigger_matches_keyword_kind(
            &first_surface[1].1,
            &Keyword::Fabricate(1),
        ));
        for surface in [&first_surface, &second_surface] {
            assert!(surface.iter().all(|(reference, _)| matches!(
                reference.occurrence,
                TriggerDefinitionOccurrenceRef::Printed { .. }
            )));
            assert!(surface.iter().all(|(reference, _)| !matches!(
                reference.occurrence,
                TriggerDefinitionOccurrenceRef::CopiedValue { .. }
            )));
        }
        assert_ne!(
            first_surface[0].0, second_surface[0].0,
            "each duplicate owns a distinct explicit-trigger base-set generation"
        );
        assert_ne!(
            first_surface[1].0, second_surface[1].0,
            "each duplicate owns a distinct keyword-companion base-set generation"
        );

        state.capture_rng_word_pos();
        let uninterrupted = state.clone();
        let serialized = serde_json::to_string(&state).expect("serialize duplicate state");
        let mut restored: GameState = serde_json::from_str(&serialized).expect("round-trip state");
        restored.rehydrate_rng();
        assert_eq!(
            uninterrupted.loop_fingerprint(),
            restored.loop_fingerprint(),
            "round-trip duplicate state has the uninterrupted control fingerprint"
        );
        assert_eq!(
            trigger_surface(&uninterrupted, duplicated[0]),
            trigger_surface(&restored, duplicated[0]),
            "round-trip preserves the first duplicate's trigger refs and payloads"
        );
        assert_eq!(
            trigger_surface(&uninterrupted, duplicated[1]),
            trigger_surface(&restored, duplicated[1]),
            "round-trip preserves the second duplicate's trigger refs and payloads"
        );

        {
            let first_duplicate = state.objects.get_mut(&duplicated[0]).unwrap();
            first_duplicate.base_controller = Some(PlayerId(1));
            first_duplicate.controller = PlayerId(1);
        }
        assert_eq!(
            state.objects[&duplicated[1]].controller,
            PlayerId(0),
            "changing one duplicate's controller cannot affect its sibling"
        );
        process_triggers(&mut state, &events);
        let pending = state
            .pending_trigger_order
            .as_ref()
            .expect("two independently controlled duplicate trigger pairs require ordering");
        assert_eq!(pending.groups.len(), 2);
        assert!(pending.groups.iter().all(|group| group.triggers.len() == 2));
        assert_eq!(
            pending
                .groups
                .iter()
                .map(|group| group.triggers.len())
                .sum::<usize>(),
            4,
            "both explicit and Fabricate triggers fire for both duplicates"
        );
    }

    /// Issue #5614 (re-review blocker): "conjure N cards … into the top ten cards
    /// of EACH player's library at random" (Sandcloud Harbinger) must fan out — one
    /// independent copy in EVERY player's own library, owned by that player — not
    /// pile all copies into the controller's library. Asserts each of the two
    /// players' libraries gains all three copies, owned by and placed among the top
    /// of that player's own library. Collapsing the scope to the controller (the
    /// pre-fix behavior) leaves player 1's library empty and fails this test.
    #[test]
    fn conjure_each_players_library_fans_out_to_every_player() {
        use crate::types::ability::{LibraryPosition, PlayerFilter};

        let mut state = GameState::new_two_player(7);

        // Give each player a sizable library so "top ten" is a genuine constraint.
        for pid in [PlayerId(0), PlayerId(1)] {
            for i in 0..15 {
                crate::game::zones::create_object(
                    &mut state,
                    CardId(0),
                    pid,
                    format!("Filler {i}"),
                    Zone::Library,
                );
            }
        }

        let ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: "Sunscorched Desert".to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 3 },
                }],
                destination: Zone::Library,
                tapped: false,
                library_position: Some(LibraryPosition::RandomWithinTop {
                    n: QuantityExpr::Fixed { value: 10 },
                }),
                library_players: Some(PlayerFilter::All),
            },
            vec![],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        for pid in [PlayerId(0), PlayerId(1)] {
            let player = state.players.iter().find(|p| p.id == pid).unwrap();
            let conjured: Vec<ObjectId> = player
                .library
                .iter()
                .copied()
                .filter(|id| state.objects[id].name == "Sunscorched Desert")
                .collect();
            assert_eq!(
                conjured.len(),
                3,
                "each player's library must receive all three conjured copies (player {pid:?})"
            );
            for id in &conjured {
                assert_eq!(
                    state.objects[id].owner, pid,
                    "conjured copy must be owned by the recipient player, not the controller"
                );
                let index = player.library.iter().position(|x| x == id).unwrap();
                assert!(
                    index < 10,
                    "conjured copy must land among the recipient's top ten, got index {index}"
                );
            }
        }
    }

    /// Issue #5614 (re-review blocker): repositioning a just-conjured card to the
    /// top of a library (RandomWithinTop with n=1 forces index 0) must route through
    /// the shared top-of-library invalidation seam
    /// (`mark_layers_full_if_dimension_read_live` with `TopOfLibrary`) so a live
    /// `TopOfLibraryMatches` static (Vampire Nocturnus class) re-evaluates against
    /// the new top card. Without the seam a cached layer derivation retains the stale
    /// former top. PRODUCTION PATH: runs the real conjure resolver with NO manual
    /// `mark_full`, then asserts the conjured card is on top AND layers were dirtied.
    /// Removing the invalidation call leaves `layers_dirty` clean and fails here.
    #[test]
    fn conjure_to_top_of_library_reevaluates_top_of_library_static() {
        use crate::types::ability::{
            ContinuousModification, StaticCondition, StaticDefinition, TypeFilter, TypedFilter,
        };
        use crate::types::keywords::Keyword;
        use crate::types::statics::StaticMode;
        use std::sync::Arc;

        let mut state = GameState::new_two_player(1);

        // A battlefield source carrying a continuous static gated on the top card of
        // a library (the `TopOfLibraryMatches` class the seam protects).
        let top_static = StaticDefinition::new(StaticMode::Continuous)
            .affected(TargetFilter::SelfRef)
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Flying,
            }])
            .condition(StaticCondition::TopOfLibraryMatches {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
            });
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Nocturnus".to_string(),
            Zone::Battlefield,
        );
        {
            let o = state.objects.get_mut(&source).unwrap();
            o.static_definitions.push(top_static.clone());
            o.base_static_definitions = Arc::new(vec![top_static]);
        }

        // Existing library cards, so conjuring to index 0 is a genuine reorder to the
        // top over a non-empty library.
        for i in 0..5 {
            crate::game::zones::create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                format!("Filler {i}"),
                Zone::Library,
            );
        }

        // Clean the layer cache so ONLY the conjure's invalidation can re-dirty it.
        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;

        // n=1 clamps the random range to `0..1`, so the conjured card is placed at
        // the top deterministically — the case that changes the library-top card.
        let ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: "Conjured Top".to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination: Zone::Library,
                tapped: false,
                library_position: Some(LibraryPosition::RandomWithinTop {
                    n: QuantityExpr::Fixed { value: 1 },
                }),
                library_players: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0]
                .library
                .front()
                .and_then(|id| state.objects.get(id))
                .map(|o| o.name.as_str()),
            Some("Conjured Top"),
            "n=1 must place the conjured card on top of the library"
        );
        assert!(
            state.layers_dirty.is_dirty(),
            "a live TopOfLibraryMatches static must re-evaluate after a conjure reorders the library top"
        );
    }
}
