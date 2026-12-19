//! Sparse, display-only provenance. Only the document owns printed roots.
//! A chain parsed inside a grant or another effect cannot mint a producer.
use super::{AbilityDefinition, Effect, OracleDocIr, OracleItemId, OracleItemIr, ParsedAbilities};
use crate::parser::oracle_ir::{
    effect_chain::ClauseIr, history_provenance::PrintedHistoryIdentity,
};
use crate::types::ability::{PrintedClause, PrintedProducer};

pub(super) struct Candidate {
    owner: OracleItemId,
    binding: PrintedClause,
    original: AbilityDefinition,
}

impl Candidate {
    pub(super) fn capture(
        doc: &OracleDocIr,
        item: &OracleItemIr,
        producer: PrintedProducer,
        clauses: &[ClauseIr],
        root: &AbilityDefinition,
    ) -> Option<Self> {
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
        // The supported family has a preceding complete look sentence. The
        // candidate must itself fill the next sentence, up to its final stop.
        all_consuming(terminated(parse_period_sentences, multispace0))
            .parse(&enclosing[..start])
            .ok()?;
        let (_, fragment) = parse_period_sentence(&enclosing[start..]).ok()?;
        if !(end == start + fragment.len() || end + 1 == start + fragment.len())
            || fragment.chars().any(|c| matches!(c, '~' | '(' | ')'))
        {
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
