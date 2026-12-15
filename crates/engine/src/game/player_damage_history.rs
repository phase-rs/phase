//! CR 608.2i: discover the lifetime look-backs this game can execute.
use std::cell::RefCell;
use std::ops::ControlFlow;

use crate::database::CardDatabase;
use crate::types::ability::{
    filter_grammar_any, lifetime_damage_source_name, player_filter_grammar_any,
    quantity_expr_grammar_any, AbilityCondition, AbilityDefinition, DamageKindFilter, Effect,
    FilterGrammarNode, HistoryWindow, PlayerFilter, ReplacementDefinition, ResolvedAbility,
    StaticDefinition, TriggerDefinition,
};
use crate::types::ability_visit::{nodes, DefinitionNode};
use crate::types::card::{CardFace, PrintedCardRef};
use crate::types::game_state::GameState;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LifetimeDamagePredicate {
    pub kind: DamageKindFilter,
    pub source_name: String,
}

/// CR 608.2i + CR 400.11b: only follow cards in this game, including its
/// current outside cards. A database is a lookup service, never a root.
pub(crate) fn lifetime_damage_predicates(state: &GameState) -> Vec<LifetimeDamagePredicate> {
    let scan = ReaderScan::default();
    scan.board(state, state.card_db.as_deref());
    if let Some(checkpoint) = state
        .payment_transaction
        .as_deref()
        .and_then(|tx| tx.recovered.as_deref())
    {
        // The recovery board uses the live database and outside registry.
        scan.board(&checkpoint.state, state.card_db.as_deref());
    }
    for face in state.card_face_registry.values() {
        scan.outside(face, state.card_db.as_deref());
    }
    scan.predicates.into_inner()
}

#[derive(Default)]
struct ReaderScan {
    // Grammar predicates take Fn. Always return false so the walk collects
    // every admitted alternative, even when a prior branch matched.
    predicates: RefCell<Vec<LifetimeDamagePredicate>>,
}

impl ReaderScan {
    fn collect(&self, node: FilterGrammarNode<'_>) -> bool {
        if let FilterGrammarNode::Player(PlayerFilter::OpponentDealtDamage {
            window: HistoryWindow::ThisGame,
            kind,
            source,
            min_sources,
            ..
        }) = node
        {
            if let Some(name) = lifetime_damage_source_name(source.as_deref(), *min_sources) {
                let mut predicates = self.predicates.borrow_mut();
                if !predicates
                    .iter()
                    .any(|p| p.kind == *kind && p.source_name == name)
                {
                    predicates.push(LifetimeDamagePredicate {
                        kind: *kind,
                        source_name: name.to_owned(),
                    });
                }
            }
        }
        false
    }

    // The Oracle producer emits player_scope. Also descend the filter grammar
    // of conditions, target filters and effect quantities (including PlayerCount).
    fn instruction(
        &self,
        scope: Option<&PlayerFilter>,
        condition: Option<&AbilityCondition>,
        effect: &Effect,
    ) {
        let visit = |node: FilterGrammarNode<'_>| self.collect(node);
        if let Some(scope) = scope {
            player_filter_grammar_any(scope, &visit);
        }
        if let Some(condition) = condition {
            condition.any_filter_grammar(&visit);
        }
        if let Some(filter) = effect.target_filter() {
            filter_grammar_any(filter, &visit);
        }
        effect.for_each_quantity_expr(&mut |expr| {
            quantity_expr_grammar_any(expr, &visit);
        });
    }

    fn node(&self, node: DefinitionNode<'_>) -> ControlFlow<()> {
        if let DefinitionNode::Ability(def) = node {
            self.instruction(
                def.player_scope.as_ref(),
                def.condition.as_ref(),
                &def.effect,
            );
        }
        ControlFlow::Continue(())
    }

    fn definitions<'a>(
        &self,
        abilities: impl Iterator<Item = &'a AbilityDefinition>,
        triggers: impl Iterator<Item = &'a TriggerDefinition>,
        statics: impl Iterator<Item = &'a StaticDefinition>,
        replacements: impl Iterator<Item = &'a ReplacementDefinition>,
    ) {
        for def in abilities {
            let _ = nodes::visit_ability_def(def, &mut |node| self.node(node));
        }
        for def in triggers {
            let _ = nodes::visit_trigger(def, &mut |node| self.node(node));
        }
        for def in statics {
            let _ = nodes::visit_static(def, &mut |node| self.node(node));
        }
        for def in replacements {
            let _ = nodes::visit_replacement(def, &mut |node| self.node(node));
        }
    }

    fn resolved(&self, ability: &ResolvedAbility) {
        self.instruction(
            ability.player_scope.as_ref(),
            ability.condition.as_ref(),
            &ability.effect,
        );
        let _ = nodes::visit_effect(&ability.effect, &mut |node| self.node(node));
        for mode in &ability.mode_abilities {
            let _ = nodes::visit_ability_def(mode, &mut |node| self.node(node));
        }
        for (_, child) in ability.child_links() {
            self.resolved(child);
        }
    }

    fn face(&self, face: &CardFace) {
        self.definitions(
            face.abilities.iter(),
            face.triggers.iter(),
            face.static_abilities.iter(),
            face.replacements.iter(),
        );
    }

    fn printed(&self, db: &CardDatabase, identity: &PrintedCardRef) {
        if let Some(face) = db.get_face_by_printed_ref(identity) {
            self.face(face);
        }
        if let Some(other) = db.get_other_face_by_printed_ref(identity) {
            self.face(other);
        }
    }

    fn outside(&self, face: &CardFace, db: Option<&CardDatabase>) {
        self.face(face);
        if let Some(db) = db {
            if let Some(identity) = super::printed_cards::printed_ref_from_face(face) {
                self.printed(db, &identity);
            } else if let Some(rules) = db.get_by_name(&face.name) {
                for current in crate::database::synthesis::layout_faces(&rules.layout) {
                    self.face(current);
                }
            }
        }
    }

    fn board(&self, state: &GameState, db: Option<&CardDatabase>) {
        for obj in state.objects.values() {
            self.definitions(
                obj.abilities.iter().chain(obj.base_abilities.iter()),
                obj.trigger_definitions
                    .iter_all()
                    .map(|entry| &entry.definition)
                    .chain(obj.base_trigger_definitions.iter()),
                obj.static_definitions
                    .iter_all()
                    .chain(obj.base_static_definitions.iter()),
                obj.replacement_definitions
                    .iter_all()
                    .chain(obj.base_replacement_definitions.iter()),
            );
            if let Some(db) = db {
                for identity in obj.printed_ref.iter().chain(obj.base_printed_ref.iter()) {
                    self.printed(db, identity);
                }
            }
            for back in obj
                .back_face
                .iter()
                .chain(obj.double_faced_token_alternative.iter())
                .chain(obj.copied_prepare_face.as_deref())
                .chain(obj.specialize_faces.iter().flat_map(|faces| faces.values()))
            {
                self.definitions(
                    back.abilities.iter(),
                    back.trigger_definitions.iter_all(),
                    back.static_definitions.iter_all(),
                    back.replacement_definitions.iter_all(),
                );
                if let (Some(db), Some(identity)) = (db, &back.printed_ref) {
                    self.printed(db, identity);
                }
            }
        }
        for grant in &state.transient_continuous_effects {
            for modification in &grant.modifications {
                let _ = nodes::visit_continuous_mod(modification, &mut |node| self.node(node));
            }
        }
        for pool in &state.deck_pools {
            for entry in pool
                .current_sideboard
                .iter()
                .chain(pool.current_companion.iter())
            {
                self.outside(&entry.card, db);
            }
        }
        // CR 113.7a: pending and stacked abilities outlive their sources.
        state.for_each_loop_ability_carrier(&mut |_, ability| self.resolved(ability));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::deck_loading::DeckEntry;
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::game_state::{PersistedGameState, PersistedRestoreError, PlayerDeckPool};
    use crate::types::phase::Phase;
    use crate::types::zones::Zone;
    use std::sync::Arc;

    const NAME: &str = "Gollum, Obsessed Stalker";

    fn database() -> Arc<CardDatabase> {
        Arc::new(
            CardDatabase::from_mtgjson(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/player_damage/gollum.json"),
            )
            .unwrap(),
        )
    }

    fn assert_reader(state: &GameState) {
        assert_eq!(
            lifetime_damage_predicates(state),
            [LifetimeDamagePredicate {
                kind: DamageKindFilter::CombatOnly,
                source_name: NAME.to_owned(),
            }]
        );
    }

    #[test]
    fn reachable_faces_include_stale_current_pool_but_not_registered_lists_or_database() {
        let db = database();
        let mut state = GameState::new_two_player(1);
        crate::game::install_card_db(&mut state, db.clone());
        let mut stale = DeckEntry::from_resolved_face(&db, db.get_face_by_name(NAME).unwrap(), 1);
        stale.card.triggers.clear();
        state.deck_pools.push(PlayerDeckPool {
            registered_sideboard: Arc::new(vec![DeckEntry::from_resolved_face(
                &db,
                db.get_face_by_name(NAME).unwrap(),
                1,
            )]),
            ..Default::default()
        });
        assert!(lifetime_damage_predicates(&state).is_empty());
        state.deck_pools[0].current_sideboard = Arc::new(vec![stale]);
        assert_reader(&state);
    }

    #[test]
    fn raw_restore_distinguishes_missing_malformed_and_empty_with_a_hidden_reader() {
        let db = database();
        let mut scenario = GameScenario::new();
        scenario.add_real_card(P0, NAME, Zone::Library, &db);
        let runner = scenario.build();
        assert_reader(runner.state());
        let mut value = serde_json::to_value(runner.state()).unwrap();
        assert_eq!(value["player_damage_history"], serde_json::json!([]));
        let known: PersistedGameState = serde_json::from_value(value.clone()).unwrap();
        assert_reader(&known.into_game_state().unwrap());
        value["player_damage_history"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<PersistedGameState>(value.clone()).is_err());
        value
            .as_object_mut()
            .unwrap()
            .remove("player_damage_history");
        let missing: PersistedGameState = serde_json::from_value(value).unwrap();
        assert_eq!(
            missing.into_game_state().unwrap_err(),
            PersistedRestoreError::MissingPlayerDamageHistory
        );
    }

    #[test]
    fn stacked_reader_survives_removing_its_definition_source() {
        let db = database();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let source = scenario.add_real_card(P0, NAME, Zone::Battlefield, &db);
        let mut runner = scenario.build();
        runner.advance_to_end_step();
        assert!(runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == source));
        // Isolate the stacked carrier from every other discovery root.
        let mut isolated = GameState::new_two_player(1);
        isolated.stack = runner.state().stack.clone();
        assert_reader(&isolated);
    }
}
