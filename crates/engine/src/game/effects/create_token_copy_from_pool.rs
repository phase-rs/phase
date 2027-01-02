//! CR 707.2 + CR 111.1 + CR 701.9a (analogous): `Effect::CreateTokenCopyFromPool`
//! resolver. Creates a token that's a copy of a creature card drawn from the
//! loaded card database (`GameState::card_db`) whose mana value satisfies the
//! effect's comparator against `mv_bound`. The canonical card is the Momir Basic
//! emblem; the comparator makes the same primitive express "copy a creature card
//! with mana value N or less" (Oko-style) via `LE`.
//!
//! The draw happens HERE, at resolution, rather than from a pool materialized
//! into `GameState` up front: the candidate set is the entire creature corpus
//! (~19,500 faces), which the card database already owns, and the ability needs
//! exactly one face per activation. Selection walks
//! `CardDatabase::face_headers_in_scan_order` — a fixed order for any two loads of
//! the same card data — answers eligibility from face headers, types only the
//! picked face (and, for a type filter that needs the face, the header-eligible
//! candidates), and consumes exactly one RNG word, so every peer and every replay
//! of a given seed draws the same creature.
//!
//! The copy source exists only as a `CardFace` (no battlefield object), so the
//! resolver builds `CopiableValues` directly from the face via
//! `copiable_values_from_face`, then routes the result through the SHARED copy-
//! token apply path (`token_copy::drive_copy_token_batches`) so the replacement
//! pipeline and token construction are never duplicated.

use crate::database::card_db::FaceHeaderView;
use crate::database::CardDatabase;
use crate::game::effects::token::{no_token, resolve_token_owner};
use crate::game::effects::token_copy::drive_copy_token_batches;
use crate::game::filter::{face_filter_read, matches_target_filter_against_face, FaceFilterRead};
use crate::game::game_object::{DisplayIdentity, DisplaySource};
use crate::game::printed_cards::{
    copiable_values_from_face, printed_alternative_face, printed_ref_from_face,
};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::types::ability::{Comparator, EffectError, EffectKind, ResolvedAbility, TargetFilter};
use crate::types::card::CardFace;
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::game_state::PendingCopyTokenBatch;
use crate::types::game_state::RandomDraw;
use crate::types::mana::ManaCost;
use crate::types::proposed_event::{CopyTokenSpec, TokenAttackRequest};
use rand::Rng;
use std::collections::VecDeque;

pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // 1. Destructure the typed fields from the effect.
    let crate::types::ability::Effect::CreateTokenCopyFromPool {
        owner,
        type_filter,
        mv,
        mv_bound,
        selection,
        count,
        tapped,
        enters_attacking,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam(
            "CreateTokenCopyFromPool".to_string(),
        ));
    };
    let (mv, selection, tapped, enters_attacking) = (*mv, *selection, *tapped, *enters_attacking);
    let owner_filter = owner.clone();

    // 2. CR 202.3: Resolve the mana-value bound. `resolve_quantity_with_targets`
    // threads `ability.chosen_x`, so the Momir `Variable { "X" }` bound reads the
    // X the activator paid.
    let bound = resolve_quantity_with_targets(state, mv_bound, ability);

    // 3. CR 707.2 + CR 202.3: the draw source. Cloning the handle is an `Arc`
    // bump; it also releases the borrow on `state` so `state.rng` is free below.
    let Some(db) = state.card_db.clone() else {
        // A missing handle is an installation bug, not a game situation:
        // `install_card_db` runs on every path that builds or restores a game.
        // Resolve as CR 609.3 "do as much as possible" rather than aborting a
        // live game, but say so loudly — silently making no token is exactly
        // the failure mode that would otherwise go unnoticed.
        tracing::error!(
            "CreateTokenCopyFromPool resolved with no card database installed on GameState; \
             no token created. Every path that builds or restores a game must call \
             game::install_card_db."
        );
        return no_token(state, ability, events);
    };

    // 4. CR 205 + CR 111.5 + CR 202.3: one predicate decides eligibility, used
    // by BOTH the count and the pick below so they can never disagree. Header
    // conjuncts first; the type filter types a candidate only when it needs the face.
    let candidates = || candidate_keys(&db, type_filter, Some((mv, bound)));

    // 5. CR 608.2d: "chosen at random" has no dedicated CR, so the selection
    // rule CR 608.2d governs. Count first, draw one index, then walk to it —
    // this allocates nothing and consumes exactly one RNG word regardless of
    // how large the candidate set is.
    let face = match selection {
        crate::types::ability::CardSelectionMode::Random => {
            let size = candidates().count();
            // CR 609.3: a mana value with no qualifying creatures creates no
            // token. Not an error.
            if size == 0 {
                return no_token(state, ability, events);
            }
            let index = state.rng.draw(RandomDraw::Outcome).random_range(0..size);
            let key = candidates()
                .nth(index)
                .expect("index drawn from the counted candidate set");
            db.face_for_key(key)
                .expect("a candidate's key is stored in the same face index")
                .clone()
        }
        crate::types::ability::CardSelectionMode::Chosen => {
            // RUNTIME: Momir Basic never uses `Chosen` selection. Interactive
            // "choose a creature card from the pool" is not built; this typed-but-
            // unhandled arm is a benign no-op so the primitive stays total.
            return no_token(state, ability, events);
        }
    };

    // 6. CR 707.2 + CR 723.2b: Build copiable values directly from the face (no
    // battlefield source object exists for a pool pick); a preparation creature's
    // prepare spell comes from the database's sibling face.
    let values = copiable_values_from_face(&face, printed_alternative_face(&db, &face));
    let printed_ref = printed_ref_from_face(&face);

    // 7. CR 109.4 + CR 111.2: Resolve the token's creator/owner and
    // the token count. NOTE: `count > 1` replicates the SINGLE random pick above
    // `count` times (all N tokens copy the same chosen face), NOT N independent
    // random picks. Momir Basic uses `count = 1`, so this is inert today.
    // Independent per-token picks ("create N random creature tokens") are a future
    // change: loop the step-5 draw `count` times, consuming `state.rng` in
    // order for determinism, and enqueue one `PendingCopyTokenBatch { count: 1 }`
    // per pick.
    let Some(token_owner) = resolve_token_owner(state, ability, &owner_filter) else {
        return no_token(state, ability, events);
    };
    let count = resolve_quantity_with_targets(state, count, ability).max(0) as u32;

    // 8. Emit the copy through the SHARED replacement + apply path. The drain
    // (`drive_copy_token_batches` -> `drain_copy_token_resolution`) rebuilds the
    // probe `TokenSpec` from `copy.values` via `copy_probe_spec_for` internally,
    // so we only assemble the `PendingCopyTokenBatch` here.
    let mut remaining = VecDeque::with_capacity(1);
    remaining.push_back(PendingCopyTokenBatch {
        owner: token_owner,
        count,
        copy: Box::new(CopyTokenSpec {
            required_attack: None,
            blocking_attacker: None,
            blocking_choice: Default::default(),
            values: Box::new(values),
            display: DisplayIdentity {
                display_source: DisplaySource::Card,
                printed_ref,
                token_image_ref: None,
                token_art: None,
            },
            extra_keywords: Vec::new(),
            additional_modifications: Vec::new(),
            tapped,
            enters_attacking,
            attack_request: TokenAttackRequest::Unspecified,
            sacrifice_at: ability.duration.clone(),
            source_id: ability.source_id,
            controller: ability.controller,
            // Pool-drawn values name no donor object; empty mods are stamp-proof.
            donor: None,
            // CR 707.8a: a format-pool copy is built from one card face, so it carries no
            // other face; a double-faced pool card (Momir) is not modeled as double-faced.
            double_faced: None,
        }),
    });

    drive_copy_token_batches(
        state,
        remaining,
        EffectKind::from(&ability.effect),
        ability.source_id,
        events,
    );

    Ok(())
}

/// CR 202.3: resolution supplies the actual mana-value constraint.
/// Discovery can leave it open when the bound depends on a future choice.
pub(crate) fn candidate_keys<'a>(
    db: &'a CardDatabase,
    type_filter: &'a TargetFilter,
    constraint: Option<(Comparator, i32)>,
) -> impl Iterator<Item = &'a str> + 'a {
    let admits = candidate_filter(db, type_filter, constraint);
    db.face_headers_in_scan_order()
        .filter_map(move |(key, header)| admits(key, header).then_some(key))
}

/// Apply the same header-first admission to a full draw or a sparse reader index.
pub(crate) fn candidate_filter<'a>(
    db: &'a CardDatabase,
    type_filter: &'a TargetFilter,
    constraint: Option<(Comparator, i32)>,
) -> impl Fn(&str, FaceHeaderView<'_>) -> bool + 'a {
    let read = face_filter_read(type_filter);
    move |key, header| {
        header_is_eligible(header, constraint)
            && match read {
                FaceFilterRead::AdmitsEveryFace => true,
                FaceFilterRead::ReadsFace => db
                    .face_for_key(key)
                    .is_some_and(|face| matches_target_filter_against_face(face, type_filter)),
            }
    }
}

/// Whether a typed `face` may be copied by this effect: `header_is_eligible` on the face's
/// header, then the type filter through the face-filter authority. Public so tests can assert
/// the class-general property ("no costless back face is ever pickable") directly. The random
/// draw applies the same two predicates to face headers, typing a candidate only when the type
/// filter reads the face, so its count and its pick can never disagree with this function.
pub fn face_is_eligible(
    face: &CardFace,
    mv: Comparator,
    bound: i32,
    type_filter: &TargetFilter,
) -> bool {
    header_is_eligible(FaceHeaderView::of_face(face), Some((mv, bound)))
        && matches_target_filter_against_face(face, type_filter)
}

/// The header conjuncts of [`face_is_eligible`]: everything but the type filter, read without
/// typing a face.
///
/// - CR 111.5: a token copy of a non-creature card makes no creature, and the
///   caller's pool is creature-only; instants/sorceries are excluded explicitly
///   so a future caller's `type_filter` cannot admit them.
/// - CR 202.1b + CR 202.3b + CR 712.6a + CR 713.5a: `face_headers_in_scan_order` yields BOTH faces
///   of every multi-face card, so a transform/flip/meld BACK face (no printed
///   mana cost -> `ManaCost::NoCost`, mana value 0) would otherwise be drawable
///   at mana value 0. Outside the battlefield a DFC has only its front face's
///   characteristics, so a back face is never a valid pick. Excluded by its data
///   signal: only an ABSENT manaCost maps to `NoCost`, so modal-DFC creature
///   backs (explicit cost -> `Cost{..}`) and genuine `{0}` creatures
///   (`Cost{generic:0}`) are preserved.
/// - CR 202.3: the effect's comparator against the resolved mana-value bound.
fn header_is_eligible(header: FaceHeaderView<'_>, constraint: Option<(Comparator, i32)>) -> bool {
    if !header.card_type.core_types.contains(&CoreType::Creature) {
        return false;
    }
    if header
        .card_type
        .core_types
        .iter()
        .any(|t| matches!(t, CoreType::Instant | CoreType::Sorcery))
    {
        return false;
    }
    if matches!(header.mana_cost, ManaCost::NoCost) {
        return false;
    }
    let Some((mv, bound)) = constraint else {
        return true;
    };
    let mana_value = header.mana_cost.mana_value() as i32;
    match mv {
        Comparator::EQ => mana_value == bound,
        Comparator::NE => mana_value != bound,
        Comparator::LE => mana_value <= bound,
        Comparator::LT => mana_value < bound,
        Comparator::GE => mana_value >= bound,
        Comparator::GT => mana_value > bound,
    }
}
