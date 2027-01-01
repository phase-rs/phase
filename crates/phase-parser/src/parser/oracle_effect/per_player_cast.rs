//! CR 109.5 + CR 108.3 + CR 400.1 + CR 400.2 + CR 400.3 + CR 404.1 + CR 608.2c
//! + CR 608.2d + CR 608.2f + CR 608.2g + CR 118.9 + CR 614.1a + CR 709.3a
//! + CR 701.17c: per-player free-cast clauses.
//!
//! - Shape A: per-player milled-batch free cast ("For each player, you may
//!   cast a card that player milled this way without paying its mana cost." —
//!   The Ur-Sphinx).
//! - Shape B: per-player graveyard free cast ("Each opponent mills three
//!   cards, then you may cast a spell from each opponent's graveyard without
//!   paying its mana cost. If a spell cast this way would be put into a
//!   graveyard, exile it instead." — Jetsam face of Flotsam // Jetsam; the
//!   cast-this-way rider is attached by the existing conditional-guard
//!   ownership, not here).

use nom::branch::alt;
use nom::bytes::complete::{tag, take_until};
use nom::character::complete::multispace0;
use nom::combinator::{all_consuming, eof, opt, value};
use nom::sequence::preceded;
use nom::Parser;

use crate::parser::oracle_nom::error::OracleError;
use crate::types::ability::{
    CardPlayMode, CastFromZoneDriver, CastMechanism, ControllerRef, Effect, FilterProp,
    PlayerFilter, ResolutionCastPool, ResolutionCastWindow, TargetFilter, ThisWayCause,
    TypedFilter,
};
use crate::types::zones::Zone;

pub(super) struct PerPlayerCastClause {
    pub scope: PlayerFilter,
    pub effect: Effect,
}

/// CR 601.3 + CR 109.2b + CR 608.2c: the object phrase of a per-player cast
/// clause must be the unrestricted singular card/spell ("a card"/"a spell").
/// Typed, plural, quantified, and qualifier-bearing phrases fail closed to the
/// existing fallback rather than silently narrowing the hard-coded
/// one-cast-per-seat driver (`max_casts: Some(1)`) or over-promising the
/// per-seat graveyard pick. The printed cards are The Ur-Sphinx ("a card") and
/// Jetsam ("a spell").
fn parse_per_player_cast_object(object_phrase: &str) -> bool {
    type E<'a> = OracleError<'a>;
    all_consuming(alt((
        value((), tag::<_, _, E>("a card")),
        value((), tag::<_, _, E>("a spell")),
    )))
    .parse(object_phrase)
    .is_ok()
}

pub(super) fn parse_per_player_cast_clause(text: &str) -> Option<PerPlayerCastClause> {
    let lower = text.trim().to_ascii_lowercase();
    parse_shape_a_clause(&lower).or_else(|| parse_shape_b_clause(&lower))
}

fn parse_shape_a_clause(lower: &str) -> Option<PerPlayerCastClause> {
    type E<'a> = OracleError<'a>;
    let (after_head, (scope, object_phrase)) = (
        alt((
            value(
                PlayerFilter::All,
                tag::<_, _, E>("for each player, you may cast "),
            ),
            value(
                PlayerFilter::Opponent,
                tag::<_, _, E>("for each opponent, you may cast "),
            ),
        )),
        take_until::<_, _, E>(" that player "),
    )
        .parse(lower)
        .ok()?;
    let (after_cause, ()) = preceded(
        tag::<_, _, E>(" that player "),
        value((), tag::<_, _, E>("milled this way")),
    )
    .parse(after_head)
    .ok()?;
    let (after_free, _) = tag::<_, _, E>(" without paying its mana cost")
        .parse(after_cause)
        .ok()?;
    all_consuming((opt(tag::<_, _, E>(".")), multispace0, eof))
        .parse(after_free)
        .ok()?;

    if !parse_per_player_cast_object(object_phrase) {
        return None;
    }
    // CR 108.3 + CR 400.3 + CR 701.17c: a card milled from a player's library is
    // owned by that player; the per-seat read binds ownership to the iterated player.
    let filter = TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::Owned {
        controller: ControllerRef::ScopedPlayer,
    }]));
    // CR 608.2c + CR 608.2f + CR 608.2g + CR 118.9: bounded per-seat
    // resolution-window free cast; the printed controller casts as "you".
    let driver = CastFromZoneDriver::for_batch_bounds(
        CastMechanism::ResolutionWindow,
        ResolutionCastWindow {
            pool: ResolutionCastPool::CurrentResolution,
            max_casts: Some(1),
            max_total_mv: None,
        },
    )?;
    Some(PerPlayerCastClause {
        scope,
        effect: Effect::CastFromZone {
            target: super::produced_cast_target(ThisWayCause::Milled, filter),
            without_paying_mana_cost: true,
            mode: CardPlayMode::Cast,
            cast_transformed: false,
            alt_ability_cost: None,
            constraint: None,
            duration: None,
            driver,
            mana_spend_permission: None,
            cast_cost_modifier: None,
            additional_cost: None,
            caster: TargetFilter::OriginalController,
        },
    })
}

fn parse_shape_b_clause(lower: &str) -> Option<PerPlayerCastClause> {
    type E<'a> = OracleError<'a>;
    let (after_head, _) = tag::<_, _, E>("you may cast ").parse(lower).ok()?;
    let (after_object, object_phrase) = take_until::<_, _, E>(" from each ")
        .parse(after_head)
        .ok()?;
    let (after_origin, scope) = preceded(
        tag::<_, _, E>(" from each "),
        alt((
            value(
                PlayerFilter::Opponent,
                tag::<_, _, E>("opponent's graveyard"),
            ),
            value(PlayerFilter::All, tag::<_, _, E>("player's graveyard")),
            value(PlayerFilter::All, tag::<_, _, E>("graveyard")),
        )),
    )
    .parse(after_object)
    .ok()?;
    let (after_free, _) = tag::<_, _, E>(" without paying its mana cost")
        .parse(after_origin)
        .ok()?;
    all_consuming((opt(tag::<_, _, E>(".")), multispace0, eof))
        .parse(after_free)
        .ok()?;

    if !parse_per_player_cast_object(object_phrase) {
        return None;
    }
    // CR 108.3 + CR 400.1 + CR 400.3 + CR 404.1: a card in a player's
    // graveyard is owned by that player; the per-seat read binds ownership
    // and the graveyard zone to the iterated player.
    let filter = TargetFilter::Typed(TypedFilter::card().properties(vec![
        FilterProp::Owned {
            controller: ControllerRef::ScopedPlayer,
        },
        FilterProp::InZone {
            zone: Zone::Graveyard,
        },
    ]));
    // CR 109.5 + CR 608.2c + CR 608.2d + CR 608.2f + CR 608.2g + CR 118.9:
    // the printed controller casts ("you"); each opponent's seat is a
    // resolution-scoped free pick, not a lingering permission; the caster
    // binding is applied in cast_from_zone::resolve.
    Some(PerPlayerCastClause {
        scope,
        effect: Effect::CastFromZone {
            target: filter,
            without_paying_mana_cost: true,
            mode: CardPlayMode::Cast,
            cast_transformed: false,
            alt_ability_cost: None,
            constraint: None,
            duration: None,
            driver: CastFromZoneDriver::DuringResolution,
            mana_spend_permission: None,
            cast_cost_modifier: None,
            additional_cost: None,
            caster: TargetFilter::OriginalController,
        },
    })
}
