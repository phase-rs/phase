// CR 613.3 — mana transformation static abilities.

#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;

/// CR 109.5: The bare player subject of a mana static. "You " is the source's
/// controller; "players " is every player.
pub(super) fn parse_mana_static_subject(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        value(TargetFilter::Controller, tag("you ")),
        value(TargetFilter::Player, tag("players ")),
    ))
    .parse(input)
}

/// CR 106.4 + CR 119.3: Parse the Yurlok-class rule modification that turns
/// mana lost at a step or phase boundary into an equal life loss.
fn parse_unspent_mana_loss_causes_life_loss(input: &str) -> OracleResult<'_, TargetFilter> {
    let (input, affected) = alt((
        value(TargetFilter::Player, tag("a player")),
        value(TargetFilter::Player, tag("each player")),
    ))
    .parse(input)?;
    let (input, _) = tag(" losing ").parse(input)?;
    let (input, _) = tag("unspent mana").parse(input)?;
    let (input, _) = tag(" causes ").parse(input)?;
    let (input, _) = tag("that player").parse(input)?;
    let (input, _) = tag(" to lose ").parse(input)?;
    let (input, _) = tag("that much").parse(input)?;
    let (input, _) = tag(" life").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    eof(input)?;
    Ok((input, affected))
}

pub(crate) fn is_unspent_mana_loss_causes_life_loss_static(lower: &str) -> bool {
    parse_unspent_mana_loss_causes_life_loss(lower).is_ok()
}

pub(crate) fn try_parse_unspent_mana_loss_causes_life_loss_static(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    nom_on_lower(text, lower, parse_unspent_mana_loss_causes_life_loss).map(|(affected, _)| {
        StaticDefinition::new(StaticMode::UnspentManaLossCausesLifeLoss)
            .affected(affected)
            .description(text.to_string())
    })
}

/// CR 614.1a + CR 703.4q: Parse "If you would lose unspent mana, that mana
/// becomes [type] instead." — Horizon Stone / Kruphix / Omnath / Ozai class.
/// Emits the unified `StepEndUnspentMana { filter: None, action: Transform(to) }`
/// bound to the source's controller.
pub(crate) fn try_parse_transform_unspent_mana_static(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    use crate::types::mana::StepEndManaAction;

    nom_on_lower(text, lower, |input| {
        let (input, _) =
            tag::<_, _, OracleError<'_>>("if you would lose unspent mana, that mana becomes ")
                .parse(input)?;
        let (input, to) = alt((
            value(ManaType::Colorless, tag("colorless")),
            map(nom_primitives::parse_color, ManaType::from),
        ))
        .parse(input)?;
        let (input, _) = tag(" instead").parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        eof(input)?;
        Ok((input, to))
    })
    .map(|(to, _)| {
        let mode = StaticMode::StepEndUnspentMana {
            filter: None,
            action: StepEndManaAction::Transform(to),
        };
        StaticDefinition::new(mode.clone())
            .affected(TargetFilter::Controller)
            .modifications(vec![ContinuousModification::AddStaticMode { mode }])
            .description(text.to_string())
    })
}

pub(crate) fn try_parse_retain_unspent_mana_static(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    use crate::types::mana::StepEndManaAction;

    nom_on_lower(text, lower, |input| {
        // CR 703.4q: Subject parameterizes the affected scope.
        // "You" → controller (Electro); "Players" → every player (Upwelling).
        let (input, affected) = parse_mana_static_subject(input)?;
        let (input, _) = alt((tag("don't lose "), tag("don\u{2019}t lose "))).parse(input)?;
        let (input, color) = alt((
            value(None, tag("unspent mana")),
            map(
                preceded(
                    tag("unspent "),
                    terminated(nom_primitives::parse_color, tag(" mana")),
                ),
                Some,
            ),
        ))
        .parse(input)?;
        let (input, _) = tag(" as steps and phases end").parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        eof(input)?;
        Ok((input, (affected, color)))
    })
    .map(|((affected, color), _)| {
        // CR 611.2b: `modifications` carries the same mode so transient-effect
        // installation (spells like The Last Agni Kai that emit this via
        // `Effect::GenericEffect`) propagates the retention rule through
        // `register_transient_effect` → `add_transient_continuous_effect`.
        // Printed-static callers (Upwelling, Electro) reach this via the
        // source's `static_definitions` scan and ignore `modifications`.
        let mode = StaticMode::StepEndUnspentMana {
            filter: color,
            action: StepEndManaAction::Retain,
        };
        StaticDefinition::new(mode.clone())
            .affected(affected)
            .modifications(vec![ContinuousModification::AddStaticMode { mode }])
            .description(text.to_string())
    })
}
