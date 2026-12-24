//! Sparse, display-only provenance. Only the document owns printed roots.
//! A chain parsed inside a grant or another effect cannot mint a producer.
use super::{
    AbilityDefinition, Effect, OracleDocIr, OracleItemId, OracleItemIr, OracleNodeIr,
    ParsedAbilities, QuantityExpr, TriggerDefinition, TriggerNodeIr,
};
use crate::parser::oracle_ir::{
    effect_chain::ClauseIr, history_provenance::PrintedHistoryIdentity,
};
use crate::types::ability::{PrintedClause, PrintedProducer};

pub(super) struct Candidate {
    owner: OracleItemId,
    binding: PrintedClause,
    original: AbilityDefinition,
}

// The pre-peel witness can omit the terminal period, but normalized
// self-references and reminder delimiters are never printed instructions.
pub(super) fn valid_fragment(fragment: &str, witness_len: usize) -> bool {
    (witness_len == fragment.len() || witness_len + 1 == fragment.len())
        && !fragment.chars().any(|c| matches!(c, '~' | '(' | ')'))
}

impl Candidate {
    pub(super) fn capture(
        doc: &OracleDocIr,
        item: &OracleItemIr,
        producer: PrintedProducer,
        clauses: &[ClauseIr],
        root: &AbilityDefinition,
        trigger: Option<&TriggerDefinition>,
    ) -> Option<Self> {
        let (depth, clause) = Self::shuffle(clauses, root)
            .or_else(|| Self::draw(clauses, root, producer, trigger))?;
        let span = clause.source.span();
        let raw = clause.source.fragment()?;
        if raw.is_empty() || span.end_byte.checked_sub(span.start_byte)? != raw.len() {
            return None;
        }
        // Document byte offsets name the normalized buffer. Even an Exact
        // trigger item can start with a shorter self-reference ("~"). Verify
        // its original line using the same normalizer, then relocate only
        // the unchanged sentence within that line, never by normalized offset.
        let owner = item.source.span();
        if owner.first_line != owner.last_line {
            return None;
        }
        let enclosing = doc.source_text.lines().nth(owner.first_line)?;
        let normalized = item.source.fragment()?;
        if enclosing != normalized
            && super::normalize_card_name_refs_reporting(enclosing, &doc.card_name).0 != normalized
        {
            return None;
        }
        let identity = PrintedHistoryIdentity {
            owner_text: raw.to_owned(),
            start: 0,
            end: raw.len(),
        };
        let (start, end) = identity.offsets_in(enclosing)?;
        let (normalized_start, _) = identity.offsets_in(normalized)?;
        identity.offsets_in(&doc.source_text)?;
        use crate::parser::oracle_nom::primitives::{
            parse_period_sentence, parse_period_sentences,
        };
        use nom::{
            character::complete::multispace0, combinator::all_consuming, sequence::terminated,
            Parser,
        };
        if enclosing[start..] != normalized[normalized_start..] {
            return None;
        }
        let suffix = &enclosing[start..];
        let fragment = match (&clause.parsed.effect, producer) {
            (Effect::Draw { .. }, PrintedProducer::Trigger(_)) => {
                let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(parsed)) = &item.node else {
                    return None;
                };
                // Distinct trigger items may expand one printed instruction.
                if doc.items.iter().any(|other| {
                    other.id != item.id
                        && other.source.span().first_line == owner.first_line
                        && matches!(other.node, OracleNodeIr::Trigger(_))
                }) {
                    return None;
                }
                let body = crate::parser::oracle_trigger::printed_trigger_body(
                    normalized,
                    &doc.card_name,
                    parsed,
                )?;
                let sentence = all_consuming(parse_period_sentence).parse(suffix).ok()?.1;
                // allow-noncombinator: compare punctuation after sentence parsing. Intervening-if extraction can remove the stop.
                if body != sentence && Some(body.as_str()) != sentence.strip_suffix('.') {
                    return None;
                }
                sentence
            }
            (Effect::Draw { .. }, PrintedProducer::Spell(_)) => {
                // Only bind a spell draw on the last line of the printed face.
                if doc.source_text.lines().nth(owner.last_line + 1).is_some() {
                    return None;
                }
                // The text before the draw must consist of complete sentences.
                all_consuming(terminated(parse_period_sentences, multispace0))
                    .parse(&enclosing[..start])
                    .ok()?;
                // The draw must consume the entire remaining sentence.
                all_consuming(parse_period_sentence).parse(suffix).ok()?.1
            }
            (Effect::Shuffle { .. }, _) => {
                all_consuming(terminated(parse_period_sentences, multispace0))
                    .parse(&enclosing[..start])
                    .ok()?;
                parse_period_sentence(suffix).ok()?.1
            }
            _ => return None,
        };
        if !valid_fragment(fragment, end - start) {
            return None;
        }
        Some(Self {
            owner: item.id,
            binding: PrintedClause {
                face_name: doc.card_name.clone(),
                producer,
                depth,
                fragment: fragment.to_owned(),
            },
            original: root.clone(),
        })
    }

    fn shuffle<'a>(
        clauses: &'a [ClauseIr],
        root: &AbilityDefinition,
    ) -> Option<(usize, &'a ClauseIr)> {
        // Both optionality channels (and any subsequent reset) have settled.
        // Admit only an ordinary, one-to-one emitted instruction. No guessing
        // between identical siblings or reaching through a nested payload.
        let mut shuffles = clauses
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.parsed.effect, Effect::Shuffle { .. }));
        let (depth, clause) = shuffles.next()?;
        if shuffles.next().is_some()
            || !(clause.is_optional || clause.parsed.optional)
            || clause.condition.is_some()
            || clause.parsed.sub_ability.is_some()
            || !clause.disposition.is_plain_emit()
        {
            return None;
        }
        // The reorder clause patches Dig in place. Count only the
        // independently emitted instructions, never the raw clause ordinal.
        let depth = clauses[..depth]
            .iter()
            .filter(|c| c.disposition.is_plain_emit())
            .count();
        if depth != 1 || !matches!(*root.effect, Effect::Dig { .. }) {
            return None;
        }
        let node = root.sub_ability.as_deref()?;
        if !node.optional || node.condition.is_some() || *node.effect != clause.parsed.effect {
            return None;
        }
        Some((depth, clause))
    }

    fn draw<'a>(
        clauses: &'a [ClauseIr],
        root: &AbilityDefinition,
        producer: PrintedProducer,
        trigger: Option<&TriggerDefinition>,
    ) -> Option<(usize, &'a ClauseIr)> {
        // CR 603.5: the permission may be stamped during trigger lowering.
        let (depth, clause, node) = match (producer, clauses) {
            (PrintedProducer::Trigger(_), [only]) if trigger?.unless_pay.is_none() => {
                (0, only, root)
            }
            (PrintedProducer::Spell(_), [first, last])
                if first.disposition.is_plain_emit()
                    && !root.optional
                    && root.condition.is_none()
                    && root.unless_pay.is_none()
                    && root.player_scope.is_none()
                    && root.else_ability.is_none()
                    && *root.effect == first.parsed.effect
                    && (last.is_optional || last.parsed.optional) =>
            {
                (1, last, root.sub_ability.as_deref()?)
            }
            _ => return None,
        };
        if !matches!(
            *node.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { .. },
                ..
            }
        ) || !node.optional
            || node.sub_ability.is_some()
            || node.else_ability.is_some()
            || node.condition.is_some()
            || node.unless_pay.is_some()
            || node.player_scope.is_some()
            || !clause.disposition.is_plain_emit()
            || clause.condition.is_some()
            || clause.parsed.sub_ability.is_some()
            || clause.parsed.effect != *node.effect
        {
            return None;
        }
        Some((depth, clause))
    }

    pub(super) fn publish(
        self,
        result: &mut ParsedAbilities,
        abilities: &[OracleItemId],
        triggers: &[OracleItemId],
    ) {
        let (ids, slot, root) = match self.binding.producer {
            PrintedProducer::Spell(i) => (abilities, i, result.abilities.get_mut(i)),
            PrintedProducer::Trigger(i) => (
                triggers,
                i,
                result
                    .triggers
                    .get_mut(i)
                    .and_then(|t| t.execute.as_deref_mut()),
            ),
        };
        // Composition can replace or move the owner. Fail closed if its
        // printed slot no longer names this exact, unchanged root.
        let Some(mut node) = root else { return };
        if ids.get(slot) != Some(&self.owner)
            || ids.iter().filter(|id| **id == self.owner).count() != 1
            || *node != self.original
        {
            return;
        }
        for _ in 0..self.binding.depth {
            let Some(child) = node.sub_ability.as_deref_mut() else {
                return;
            };
            node = child;
        }
        node.printed_clause =
            crate::types::display_only::DisplayOnly::new(Some(Box::new(self.binding)));
    }
}
