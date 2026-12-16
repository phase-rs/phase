//! CR 608.2i: discover the lifetime look-backs this game can execute.
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::database::CardDatabase;
use crate::game::effects::{create_token_copy_from_pool, open_booster_pack};
use crate::game::game_object::BackFaceData;
use crate::game::printed_cards::printed_prepare_face;
use crate::types::ability::{
    filter_grammar_any, lifetime_damage_source_name, player_filter_grammar_any,
    quantity_expr_grammar_any, AbilityCondition, AbilityDefinition, CardSelectionMode,
    DamageKindFilter, Effect, FilterGrammarNode, HistoryWindow, PlayerFilter, QuantityExpr,
    ReplacementDefinition, ResolvedAbility, StaticDefinition, TriggerDefinition,
};
use crate::types::ability_visit::{nodes, DefinitionNode};
use crate::types::card::{CardFace, PrintedCardRef};
use crate::types::game_state::{BoosterShelf, GameState, OutsideGameChoiceSource, WaitingFor};

#[derive(Clone, Debug, PartialEq, Eq)]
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
    // Recovery uses the live database and booster shelf too.
    scan.expand_producers(state);
    scan.predicates.into_inner()
}

/// Immutable database facts only. An entry can lead to a reader through
/// another producer even when it has no direct predicate of its own.
struct Findings {
    predicates: Vec<LifetimeDamagePredicate>,
    producers: Vec<Effect>,
}

struct ShelfReaders {
    shelf: Weak<BoosterShelf>,
    entries: Arc<[(CardFace, Findings)]>,
}

#[derive(Default)]
pub(crate) struct ReaderIndex {
    pool: OnceLock<Vec<(String, Findings)>>,
    shelves: Mutex<Vec<ShelfReaders>>,
}

pub(crate) fn has_reader_or_producer(face: &CardFace) -> bool {
    let scan = ReaderScan::default();
    scan.face(face);
    scan.finish().is_some()
}

fn pool_readers(db: &CardDatabase) -> &[(String, Findings)] {
    db.damage_readers.pool.get_or_init(|| {
        db.potential_damage_readers()
            .filter_map(|(key, face)| {
                let scan = ReaderScan::default();
                scan.face(face);
                // CR 707.2 + CR 722.2b: the copy carries a prepare spell,
                // but it does not acquire an arbitrary second face.
                if let Some(prepare) = printed_prepare_face(db, face) {
                    scan.back(&prepare);
                }
                scan.finish().map(|facts| (key.to_owned(), facts))
            })
            .collect()
    })
}

// Membership is specific to the actual stocked shelf, including duplicates,
// custom faces and their printed siblings. Never retain a game's full shelf.
fn shelf_readers(state: &GameState) -> Arc<[(CardFace, Findings)]> {
    let shelf = &state.booster_shelf;
    let db = state.card_db.as_deref();
    let identity = Arc::downgrade(shelf);
    let mut cache = db.map(|db| db.damage_readers.shelves.lock().expect("reader index lock"));
    if let Some(shelves) = cache.as_mut() {
        shelves.retain(|entry| entry.shelf.strong_count() != 0);
        if let Some(entry) = shelves.iter().find(|entry| entry.shelf.ptr_eq(&identity)) {
            return Arc::clone(&entry.entries);
        }
    }
    let mut entries = Vec::new();
    let mut visit = |face: &CardFace| {
        let scan = ReaderScan::default();
        scan.outside(face, db);
        if let Some(facts) = scan.finish() {
            entries.push((face.clone(), facts));
        }
    };
    match shelf.as_ref() {
        BoosterShelf::Cube(cards) => cards.iter().for_each(visit),
        BoosterShelf::Products(products) => {
            for product in products {
                product
                    .commons
                    .iter()
                    .chain(&product.uncommons)
                    .chain(&product.rares)
                    .chain(&product.mythics)
                    .for_each(&mut visit);
            }
        }
    }
    let entries = Arc::from(entries);
    if let Some(mut shelves) = cache {
        shelves.push(ShelfReaders {
            shelf: identity,
            entries: Arc::clone(&entries),
        });
    }
    entries
}

#[derive(Default)]
struct ReaderScan {
    // Grammar predicates take Fn. Always return false so the walk collects
    // every admitted alternative, even when a prior branch matched.
    predicates: RefCell<Vec<LifetimeDamagePredicate>>,
    // A card in one pool can itself produce cards. Keep the visited prefix
    // so equivalent emblems and cycles never start another scan.
    producers: RefCell<Vec<Effect>>,
}

impl ReaderScan {
    fn finish(self) -> Option<Findings> {
        let predicates = self.predicates.into_inner();
        let producers = self.producers.into_inner();
        (!predicates.is_empty() || !producers.is_empty()).then_some(Findings {
            predicates,
            producers,
        })
    }

    fn include(&self, facts: &Findings) {
        let mut predicates = self.predicates.borrow_mut();
        for predicate in &facts.predicates {
            if !predicates.contains(predicate) {
                predicates.push(predicate.clone());
            }
        }
        let mut producers = self.producers.borrow_mut();
        for producer in &facts.producers {
            if !producers.contains(producer) {
                producers.push(producer.clone());
            }
        }
    }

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
        if matches!(
            effect,
            Effect::CreateTokenCopyFromPool {
                selection: CardSelectionMode::Random,
                ..
            } | Effect::OpenBoosterPack { .. }
        ) {
            let mut producers = self.producers.borrow_mut();
            if !producers.contains(effect) {
                producers.push(effect.clone());
            }
        }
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

    fn expand_producers(&self, state: &GameState) {
        let db = state.card_db.as_deref();
        for index in 0.. {
            // Release the borrow before scanning a candidate's definitions.
            let Some(producer) = self.producers.borrow().get(index).cloned() else {
                break;
            };
            match producer {
                Effect::CreateTokenCopyFromPool {
                    type_filter,
                    mv,
                    mv_bound,
                    count,
                    ..
                } => {
                    let Some(db) = db else { continue };
                    if matches!(count, QuantityExpr::Fixed { value } if value <= 0) {
                        continue;
                    }
                    // CR 107.3 + CR 202.3: the next activation's X is unknown.
                    // A printed constant still constrains every future draw.
                    let constraint = match mv_bound {
                        QuantityExpr::Fixed { value } => Some((mv, value)),
                        _ => None,
                    };
                    let admits =
                        create_token_copy_from_pool::candidate_filter(db, &type_filter, constraint);
                    for (key, facts) in pool_readers(db) {
                        let header = db
                            .face_index
                            .header(key)
                            .expect("indexed face belongs to this database");
                        if admits(key, header) {
                            self.include(facts);
                        }
                    }
                }
                Effect::OpenBoosterPack { filter, count, .. } => {
                    if matches!(count.peel_up_to().0, QuantityExpr::Fixed { value } if *value <= 0)
                    {
                        continue;
                    }
                    for (face, facts) in shelf_readers(state).iter() {
                        if open_booster_pack::can_take(state, face, &filter) {
                            self.include(facts);
                        }
                    }
                }
                _ => unreachable!("only pool and booster producers are queued"),
            }
        }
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

    fn back(&self, back: &BackFaceData) {
        self.definitions(
            back.abilities.iter(),
            back.trigger_definitions.iter_all(),
            back.static_definitions.iter_all(),
            back.replacement_definitions.iter_all(),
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
                self.back(back);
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
        // CR 400.11b: an opened pack remains selectable even if the opener
        // has left the game or the rehydrated shelf has changed.
        if let WaitingFor::OutsideGameChoice { choices, .. } = &state.waiting_for {
            for choice in choices {
                if let OutsideGameChoiceSource::BoosterPack { card, .. } = &choice.source {
                    self.outside(card, db);
                }
            }
        }
        // CR 113.7a: pending and stacked abilities outlive their sources.
        state.for_each_loop_ability_carrier(&mut |_, ability| self.resolved(ability));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::deck_loading::{momir_emblem_ability, DeckEntry};
    use crate::game::effects::create_emblem::grant_emblem;
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::test_support::gollum_db;
    use crate::types::ability::{AbilityKind, TargetFilter, TypedFilter};
    use crate::types::game_state::BoosterProduct;
    use crate::types::game_state::{PersistedGameState, PersistedRestoreError, PlayerDeckPool};
    use crate::types::phase::Phase;
    use crate::types::zones::Zone;
    use std::sync::Arc;

    const NAME: &str = "Gollum, Obsessed Stalker";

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
        let db = gollum_db();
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

    fn lazy_pool(size: usize, second_reader: bool) -> Arc<CardDatabase> {
        let source = gollum_db();
        let mut face = source.get_face_by_name(NAME).unwrap().clone();
        let mut records = serde_json::Map::new();
        records.insert(NAME.to_owned(), serde_json::to_value(&face).unwrap());
        face.scryfall_oracle_id = None;
        if second_reader {
            face.name = "Second reader".into();
            let Some(PlayerFilter::OpponentDealtDamage { kind, .. }) = face.triggers[0]
                .execute
                .as_mut()
                .unwrap()
                .player_scope
                .as_mut()
            else {
                panic!("expected a damage reader")
            };
            *kind = DamageKindFilter::NoncombatOnly;
            records.insert(face.name.clone(), serde_json::to_value(&face).unwrap());
        }
        face.triggers.clear();
        for n in 0..size {
            face.name = format!("Other creature {n}");
            records.insert(face.name.clone(), serde_json::to_value(&face).unwrap());
        }
        Arc::new(CardDatabase::from_export_bytes(serde_json::to_vec(&records).unwrap()).unwrap())
    }

    #[test]
    fn momir_discovery_only_reads_the_indexed_face() {
        let db = lazy_pool(512, false);
        let mut state = GameState::new_two_player(1);
        crate::game::install_card_db(&mut state, db.clone());
        grant_emblem(&mut state, P0, vec![], vec![], vec![momir_emblem_ability()]);
        assert_eq!(db.typed_face_count(), 0);
        assert_reader(&state);
        assert_eq!(pool_readers(&db).len(), 1);
        assert_reader(&state.clone());
        assert_eq!(db.typed_face_count(), 1);
        assert_eq!(
            create_token_copy_from_pool::candidate_keys(&db, &TargetFilter::Any, None).count(),
            513
        );
    }

    #[test]
    fn indexed_momir_matches_exhaustive_pool_walk_for_all_readers() {
        use crate::types::ability::Comparator;
        let db = lazy_pool(16, true);
        for (filter, bound, expected) in [
            (TargetFilter::Any, None, 2),
            (TargetFilter::Typed(TypedFilter::creature()), Some(2), 2),
            (TargetFilter::Any, Some(1), 0),
            (TargetFilter::Typed(TypedFilter::land()), None, 0),
        ] {
            let exhaustive = ReaderScan::default();
            for key in create_token_copy_from_pool::candidate_keys(
                &db,
                &filter,
                bound.map(|n| (Comparator::EQ, n)),
            ) {
                let face = db.face_for_key(key).unwrap();
                exhaustive.face(face);
                if let Some(prepare) = printed_prepare_face(&db, face) {
                    exhaustive.back(&prepare);
                }
            }
            let mut state = GameState::new_two_player(1);
            crate::game::install_card_db(&mut state, db.clone());
            let mut ability = momir_emblem_ability();
            let Effect::CreateTokenCopyFromPool {
                mv_bound,
                type_filter,
                ..
            } = ability.effect.as_mut()
            else {
                panic!("expected a pool ability")
            };
            *type_filter = filter;
            if let Some(value) = bound {
                *mv_bound = QuantityExpr::Fixed { value };
            }
            grant_emblem(&mut state, P0, vec![], vec![], vec![ability]);
            let brute_force = exhaustive.predicates.into_inner();
            assert_eq!(brute_force.len(), expected);
            assert_eq!(lifetime_damage_predicates(&state), brute_force);
        }
    }

    #[test]
    fn pool_readers_respect_mana_value_and_type_filter() {
        let db = gollum_db();
        let pool = |bound, filter| {
            let mut state = GameState::new_two_player(1);
            crate::game::install_card_db(&mut state, db.clone());
            let mut ability = momir_emblem_ability();
            let Effect::CreateTokenCopyFromPool {
                mv_bound,
                type_filter,
                ..
            } = ability.effect.as_mut()
            else {
                panic!("expected a pool ability")
            };
            *mv_bound = QuantityExpr::Fixed { value: bound };
            *type_filter = TargetFilter::Typed(filter);
            grant_emblem(&mut state, P0, vec![], vec![], vec![ability]);
            state
        };
        // CR 202.3: the reader costs {1}{B}.
        assert!(lifetime_damage_predicates(&pool(1, TypedFilter::creature())).is_empty());
        assert!(lifetime_damage_predicates(&pool(2, TypedFilter::land())).is_empty());
        assert_reader(&pool(2, TypedFilter::creature()));
    }

    #[test]
    fn only_an_admitting_opener_reaches_the_booster_shelf() {
        let db = gollum_db();
        let face = db.get_face_by_name(NAME).unwrap();
        let mut state = GameState::new_two_player(1);
        state.booster_shelf = Arc::new(BoosterShelf::Products(vec![BoosterProduct {
            mythics: vec![face.clone()],
            ..Default::default()
        }]));
        assert!(lifetime_damage_predicates(&state).is_empty());
        // Exercise the filter axis independently of printed opener wordings.
        let opener = |filter| {
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::OpenBoosterPack {
                    filter: TargetFilter::Typed(filter),
                    count: QuantityExpr::Fixed { value: 1 },
                    destination: Zone::Hand,
                    reveal: true,
                },
            )
        };
        grant_emblem(
            &mut state,
            P0,
            vec![],
            vec![],
            vec![opener(TypedFilter::land())],
        );
        assert!(lifetime_damage_predicates(&state).is_empty());
        grant_emblem(
            &mut state,
            P0,
            vec![],
            vec![],
            vec![opener(TypedFilter::creature())],
        );
        assert_reader(&state);
    }

    #[test]
    fn shelf_membership_and_transitive_producers_follow_the_live_handles() {
        let db = lazy_pool(1, false);
        let mut state = GameState::new_two_player(1);
        crate::game::install_card_db(&mut state, db.clone());
        let opener = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::OpenBoosterPack {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                destination: Zone::Hand,
                reveal: true,
            },
        );
        grant_emblem(&mut state, P0, vec![], vec![], vec![opener]);
        let mut other = db.get_face_by_name("Other creature 0").unwrap().clone();
        state.booster_shelf = Arc::new(BoosterShelf::Cube(vec![other.clone()]));
        assert!(lifetime_damage_predicates(&state).is_empty());
        let original = state.clone();
        other.abilities.push(momir_emblem_ability());
        state.booster_shelf = Arc::new(BoosterShelf::Products(vec![BoosterProduct {
            commons: vec![other],
            ..Default::default()
        }]));
        assert_reader(&state);
        assert_reader(&state);
        assert!(lifetime_damage_predicates(&original).is_empty());
        crate::game::install_card_db(&mut state, Arc::new(CardDatabase::default()));
        assert!(lifetime_damage_predicates(&state).is_empty());
    }

    #[test]
    fn an_opened_pack_remains_a_reader_without_the_shelf_or_opener() {
        use crate::types::mana::{parse_mtgjson_mana_cost, ManaColor};
        let db = gollum_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Black);
        let tutor = scenario.add_spell_to_hand_from_oracle(P0, "Booster Tutor", true,
            "Open a sealed Magic booster pack, reveal the cards, and put one of them into your hand. (Remove that card from your deck before beginning a new game.)").with_mana_cost(parse_mtgjson_mana_cost("{B}")).id();
        let mut runner = scenario.build();
        runner.state_mut().booster_shelf = Arc::new(crate::game::boosters::build_pool_shelf(
            &db,
            &[NAME.to_owned()],
        ));
        assert_reader(runner.state());
        let outcome = runner.cast(tutor).resolve();
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::OutsideGameChoice { .. }
        ));
        let mut isolated = GameState::new_two_player(1);
        isolated.set_waiting_for(outcome.final_waiting_for().clone());
        assert_reader(&isolated);
    }

    #[test]
    fn raw_restore_distinguishes_missing_malformed_and_empty_with_a_hidden_reader() {
        let db = gollum_db();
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
        let db = gollum_db();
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
