use super::*;
use crate::types::ability::BidOpening;
use nom::combinator::{map_res, recognize};

pub(super) fn parse(text: &str, kind: AbilityKind, ctx: &ParseContext) -> Option<EffectChainIr> {
    // Keep the procedure together before ordinary sentence and subject splitting.
    alt((
        tag_no_case::<_, _, OracleError<'_>>("each player may bid "),
        tag_no_case("you and "),
    ))
    .parse(text)
    .ok()?;
    let lower = text.to_lowercase();
    let (_, clause) = all_consuming(|i| procedure(i, &mut ctx.clone()))
        .parse(lower.trim())
        .ok()?;
    Some(EffectChainIr::single_clause(
        text,
        kind,
        clause,
        None,
        ctx.actor.clone(),
        ctx.in_trigger,
    ))
}

pub(in crate::parser) fn bidding_end(input: &str) -> OracleResult<'_, &str> {
    recognize((
        tag("the bidding ends "),
        tag("if "),
        tag("the high bid stands."),
    ))
    .parse(input)
}

// CR 115.1 + CR 608.2c: declare the object once. Only this procedure binds
// "the high bidder" and "the high bid" in its following instructions.
fn procedure<'a>(input: &'a str, ctx: &mut ParseContext) -> OracleResult<'a, ParsedEffectClause> {
    let (i, second) = alt((
        value(None, tag("each player may ")),
        map(
            preceded(
                tag("you and "),
                terminated(take_until(" bid life"), tag(" ")),
            ),
            Some,
        ),
    ))
    .parse(input)?;
    let (i, _) = tag("bid life").parse(i)?;
    let (i, control) = opt(preceded(
        tag(" for control of "),
        recognize((tag("target "), tag("creature"))),
    ))
    .parse(i)?;
    let (i, _) = tag(". you start the bidding with a bid of ").parse(i)?;
    let (i, opening) = alt((
        value(BidOpening::ControllerChooses, tag("any number")),
        map(nom_primitives::parse_number, BidOpening::Fixed),
    ))
    .parse(i)?;
    let (i, _) = (
        tag(". in turn order, "),
        tag("each player may "),
        tag("top the high bid"),
        tag(". "),
        bidding_end,
    )
        .parse(i)?;
    let (i, _) = (
        tag(" the high bidder "),
        tag("loses life equal to "),
        tag("the high bid"),
    )
        .parse(i)?;
    let (i, bidders, target, prize) = match (second, control) {
        (None, None) => {
            let (i, count) = preceded(
                tag(" and draws "),
                map_res(nom_primitives::parse_number, i32::try_from),
            )
            .parse(i)?;
            let (i, _) = (tag(" card"), opt(tag("s"))).parse(i)?;
            (
                i,
                PlayerFilter::All,
                None,
                parsed_clause(Effect::Draw {
                    count: QuantityExpr::Fixed { value: count },
                    target: TargetFilter::ScopedPlayer,
                }),
            )
        }
        (None, Some(object)) => {
            let (i, _) = (tag(" and gains control of "), tag("the creature")).parse(i)?;
            let (target, rest) = parse_target_with_ctx(object, ctx);
            eof.parse(rest)?;
            (
                i,
                PlayerFilter::All,
                Some(target),
                parsed_clause(Effect::GiveControl {
                    target: TargetFilter::ParentTarget,
                    recipient: TargetFilter::ScopedPlayer,
                }),
            )
        }
        (Some(subject), None) => {
            let (i, _) = (
                tag(". if you win "),
                tag("the bidding, "),
                tag("counter "),
                tag("that spell"),
            )
                .parse(i)?;
            let application = subject::parse_subject_application(subject, ctx)
                .ok_or_else(|| oracle_err(subject))?;
            let target = application.target.ok_or_else(|| oracle_err(subject))?;
            if application.affected != TargetFilter::ParentTargetController
                || application.multi_target.is_some()
                || target != TargetFilter::StackSpell
            {
                return Err(oracle_err(subject));
            }
            let mut counter = parsed_clause(Effect::Counter {
                target: TargetFilter::ParentTarget,
                source_rider: None,
                countered_spell_zone: None,
            });
            counter.condition = Some(AbilityCondition::ScopedPlayerMatches {
                filter: PlayerFilter::Controller,
            });
            (
                i,
                PlayerFilter::AnyOf {
                    filters: vec![
                        PlayerFilter::Controller,
                        PlayerFilter::ParentObjectTargetController,
                    ],
                },
                Some(target),
                counter,
            )
        }
        (Some(_), Some(_)) => return Err(oracle_err(input)),
    };
    let (i, _) = opt(tag(".")).parse(i)?;
    let loss = Effect::LoseLife {
        target: Some(TargetFilter::ScopedPlayer),
        amount: QuantityExpr::Ref {
            qty: QuantityRef::PlayerChosenNumber {
                player: PlayerScope::ScopedPlayer,
            },
        },
    };
    let mut head = prize;
    for effect in [
        Some(loss),
        Some(Effect::BidLife { bidders, opening }),
        target.map(|target| Effect::TargetOnly { target }),
    ]
    .into_iter()
    .flatten()
    {
        let (child, history) = ability_definition_from_clause(AbilityKind::Spell, head);
        head = parsed_clause(effect);
        head.sub_ability = Some(Box::new(child));
        carry_nested_clause_history(
            &mut head.history,
            history,
            crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility,
        );
    }
    Ok((i, head))
}
