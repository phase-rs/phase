//! Momir's Madness format integration tests.
//!
//! These drive the REAL activation + resolution pipeline (`GameAction::
//! ActivateAbility` -> `ChooseX` -> discard cost -> mana payment -> resolve)
//! through `GameRunner`, asserting on state deltas. The primary test
//! (`momir_emblem_creates_creature_token_with_matching_mv`) would fail if the
//! `CreateTokenCopyFromPool` resolver or the emblem grant were reverted.

use engine::game::deck_loading::{
    load_and_hydrate_decks, momir_emblem_ability, DeckPayload, MOMIR_SNOW_BASICS,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::GameRunner;
use engine::types::ability::{
    CardSelectionMode, Comparator, Effect, PtValue, QuantityExpr, ResolvedAbility, TargetFilter,
    TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::events::GameEvent;
use engine::types::format::{DeckSizeRule, FormatConfig};
use engine::types::game_state::{GameState, PayCostKind, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::log::LogSegment;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::match_config::{DeckCardCount, MatchType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);

/// A synthetic creature face with the given name and mana value (paid as
/// generic mana for simplicity).
fn creature_face(name: &str, mana_value: u32) -> CardFace {
    CardFace {
        name: name.to_string(),
        mana_cost: ManaCost::Cost {
            shards: vec![],
            generic: mana_value,
        },
        card_type: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        },
        power: Some(PtValue::Fixed(mana_value as i32)),
        toughness: Some(PtValue::Fixed(mana_value as i32)),
        ..Default::default()
    }
}

/// Build a Momir's Madness game state at precombat main with P0 holding priority.
/// The pool is populated directly (mirroring `rehydrate_card_db_metadata`) so
/// the test does not depend on the full card database.
fn momir_state(pool: &[(u32, &str)]) -> (GameState, ObjectId) {
    let mut state = GameState::new(FormatConfig::momir(), 2, 42);
    state.phase = Phase::PreCombatMain;
    state.turn_number = 2;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };

    // Install a card database holding exactly the declared creatures: the
    // emblem draws from `GameState::card_db` at resolution, so this IS the
    // candidate set.
    let faces: Vec<CardFace> = pool
        .iter()
        .map(|(mv, name)| creature_face(name, *mv))
        .collect();
    crate::support::install_synthetic_card_db(&mut state, &faces);

    // Grant the Momir emblem to P0.
    let emblem_id = engine::game::effects::create_emblem::grant_emblem(
        &mut state,
        P0,
        Vec::new(),
        Vec::new(),
        vec![momir_emblem_ability()],
    );

    (state, emblem_id)
}

/// Give P0 `amount` colorless mana in their pool (pays generic costs) and one
/// disposable card in hand.
fn fund_and_card(state: &mut GameState, amount: u32) -> ObjectId {
    for _ in 0..amount {
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    // A disposable card to discard for the cost.
    engine::game::zones::create_object(state, CardId(999), P0, "Plains".to_string(), Zone::Hand)
}

/// Drive `GameAction::ActivateAbility` on the emblem with X = `x`, paying the
/// discard with `discard_card` and the mana from the pool. Returns the runner
/// after resolution.
fn activate_emblem(
    state: GameState,
    emblem_id: ObjectId,
    x: u32,
    discard_card: ObjectId,
) -> GameRunner {
    let mut runner = GameRunner::from_state(state);
    runner
        .act(GameAction::ActivateAbility {
            source_id: emblem_id,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activating the Momir emblem must be accepted");

    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: x })
                    .expect("ChooseX must be accepted");
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![discard_card],
                    })
                    .expect("discarding to pay the cost must be accepted");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("finalizing mana payment must be accepted");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected WaitingFor during activation: {other:?}"),
        }
    }

    // Resolve the ability off the stack.
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority to resolve the emblem ability must be accepted");
    }
    runner
}

/// PRIMARY DISCRIMINATING TEST. Reverting either the emblem grant or the
/// `CreateTokenCopyFromPool` resolver makes the asserted token absent and this
/// fails. The flipping assertion is `token_count == 1` with mana value 3.
#[test]
fn momir_emblem_creates_creature_token_with_matching_mv() {
    let (mut state, emblem_id) =
        momir_state(&[(3, "Hill Giant"), (2, "Gray Ogre"), (5, "Air Elemental")]);
    let card = fund_and_card(&mut state, 3);

    let runner = activate_emblem(state, emblem_id, 3, card);

    // A creature token with mana value 3 exists on the battlefield.
    let tokens: Vec<&engine::game::game_object::GameObject> = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|o| o.is_token)
        .collect();
    assert_eq!(
        tokens.len(),
        1,
        "exactly one creature token must be created, got {}",
        tokens.len()
    );
    let token = tokens[0];
    assert!(
        token.card_types.core_types.contains(&CoreType::Creature),
        "the token must be a creature"
    );
    assert_eq!(
        token.mana_cost.mana_value(),
        3,
        "the token's mana value must equal the X paid (3), got {}",
        token.mana_cost.mana_value()
    );
    assert_eq!(
        token.name, "Hill Giant",
        "with only one MV-3 creature in the pool, that creature must be copied"
    );

    // The discarded card moved hand -> graveyard.
    assert_eq!(
        runner.state().objects[&card].zone,
        Zone::Graveyard,
        "the cost card must be discarded to the graveyard"
    );
}

/// Determinism: identical seed + setup yields the same chosen creature name.
#[test]
fn momir_selection_is_deterministic_under_seed() {
    let pool = &[(4, "Air Elemental"), (4, "Wind Drake"), (4, "Cloud Sprite")];

    let run_once = || {
        let (mut state, emblem_id) = momir_state(pool);
        let card = fund_and_card(&mut state, 4);
        let runner = activate_emblem(state, emblem_id, 4, card);
        runner
            .state()
            .battlefield
            .iter()
            .filter_map(|id| runner.state().objects.get(id))
            .find(|o| o.is_token)
            .map(|o| o.name.clone())
            .expect("a token must be created")
    };

    assert_eq!(
        run_once(),
        run_once(),
        "same seed + setup must select the same creature"
    );
}

/// Once-per-turn: a second activation in the same turn is rejected.
#[test]
fn momir_emblem_only_once_each_turn() {
    let (mut state, emblem_id) = momir_state(&[(3, "Hill Giant")]);
    let _card = fund_and_card(&mut state, 6);
    // A second discard fodder card for the (rejected) second attempt.
    let card2 = engine::game::zones::create_object(
        &mut state,
        CardId(998),
        P0,
        "Island".to_string(),
        Zone::Hand,
    );

    let mut runner = activate_emblem(state, emblem_id, 3, card2);

    // After one activation this turn, the ability is no longer activatable.
    let legal = engine::game::casting::can_activate_ability_now(runner.state(), P0, emblem_id, 0);
    assert!(
        !legal,
        "CR 602.5b: the once-each-turn emblem ability must be unavailable after one use"
    );

    // Direct re-activation is rejected by the engine.
    let err = runner.act(GameAction::ActivateAbility {
        source_id: emblem_id,
        ability_index: 0,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        err.is_err(),
        "re-activating the once-each-turn emblem ability in the same turn must be rejected"
    );
}

/// Sorcery-speed: the ability is not activatable outside the controller's main
/// phase (CR 307.5 requires main phase + empty stack + priority).
#[test]
fn momir_emblem_is_sorcery_speed() {
    let (mut state, emblem_id) = momir_state(&[(3, "Hill Giant")]);
    // Move to the upkeep step (not a main phase) — sorcery-speed timing fails.
    state.phase = Phase::Upkeep;
    state.waiting_for = WaitingFor::Priority { player: P0 };

    let legal = engine::game::casting::can_activate_ability_now(&state, P0, emblem_id, 0);
    assert!(
        !legal,
        "CR 307.5: a sorcery-speed ability must not be activatable outside the main phase"
    );
}

/// Building-block test: the `CreateTokenCopyFromPool` primitive with
/// `Comparator::LE` exercises the inequality arm of `face_is_eligible`
/// (distinct from Momir's own `EQ`) and creates a creature token of MV <= bound.
#[test]
fn create_token_copy_from_pool_le_bound_oko_style() {
    let (mut state, emblem_id) =
        momir_state(&[(2, "Gray Ogre"), (4, "Air Elemental"), (9, "Big Thing")]);
    // Set chosen_x irrelevant; we drive the resolver directly with a Fixed bound.
    let _ = emblem_id;
    let card = fund_and_card(&mut state, 0);
    let _ = card;

    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Any,
        mv: Comparator::LE,
        mv_bound: QuantityExpr::Fixed { value: 8 },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("LE-bound pool copy must resolve");

    let token = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .find(|o| o.is_token)
        .expect("a token must be created for an MV<=8 pool with eligible creatures");
    assert!(
        token.mana_cost.mana_value() <= 8,
        "LE bound must only copy creatures with mana value <= 8, got {}",
        token.mana_cost.mana_value()
    );
    assert_ne!(
        token.name, "Big Thing",
        "the MV-9 creature must be excluded by the LE-8 bound"
    );
}

/// LOW-1 regression: the effect's `type_filter` ("additional filter applied to
/// the hydrated face") MUST exclude non-matching candidates from the random pool.
/// Pool has three MV-3 creatures sharing one mana value: two `Goblin`s and one
/// `Wizard`. With `type_filter = Subtype(Wizard)` and `selection = Random`, the
/// ONLY eligible candidate is the Wizard, so the created token must be the Wizard
/// regardless of RNG. Before the fix, `type_filter` was only checked for `== None`
/// (never applied to the face), so the random pick ranged over all three and
/// could produce a Goblin.
///
/// Positive correctness check: `token.name == "Pool Wizard"`. The fully
/// deterministic discriminator for LOW-1 is
/// `create_token_copy_from_pool_type_filter_no_match_is_noop` below (this one's
/// revert-detection depends on the RNG happening to pick a Goblin).
#[test]
fn create_token_copy_from_pool_applies_type_filter() {
    let (mut state, emblem_id) = momir_state(&[]);
    // Seed a custom MV-3 pool: two Goblins and one Wizard, all at the same mana
    // value so the comparator alone cannot disambiguate them.
    let mut faces: Vec<CardFace> = ["Pool Goblin A", "Pool Goblin B"]
        .into_iter()
        .map(|name| {
            let mut face = creature_face(name, 3);
            face.card_type.subtypes = vec!["Goblin".to_string()];
            face
        })
        .collect();
    let mut wizard = creature_face("Pool Wizard", 3);
    wizard.card_type.subtypes = vec!["Wizard".to_string()];
    faces.push(wizard);
    crate::support::install_synthetic_card_db(&mut state, &faces);

    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype(
            "Wizard".to_string(),
        ))),
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: 3 },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("type-filtered pool copy must resolve");

    let token = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .find(|o| o.is_token)
        .expect("a token must be created when an eligible Wizard exists");
    assert_eq!(
        token.name, "Pool Wizard",
        "type_filter = Subtype(Wizard) must exclude the Goblins from the pool"
    );
}

/// LOW-1 corollary: when NO candidate satisfies `type_filter`, the random pool is
/// empty and no token is created (CR 609.3 do-as-much-as-possible), rather than
/// the filter being ignored and a non-matching creature being copied.
#[test]
fn create_token_copy_from_pool_type_filter_no_match_is_noop() {
    let (mut state, emblem_id) = momir_state(&[(3, "Gray Ogre")]); // subtype Beast
    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype(
            "Wizard".to_string(),
        ))),
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: 3 },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("a type_filter with no matches must be a clean no-op");

    let token_count = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token)
        .count();
    assert_eq!(
        token_count, 0,
        "no token may be created when type_filter excludes every candidate"
    );
}

/// Empty-pool: a mana value with no creatures creates no token and does not panic.
#[test]
fn create_token_copy_from_pool_empty_candidates_is_noop() {
    let (mut state, emblem_id) = momir_state(&[(2, "Gray Ogre")]);

    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Any,
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: 7 }, // no MV-7 creatures
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("empty candidate set must be a clean no-op");

    let token_count = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token)
        .count();
    assert_eq!(
        token_count, 0,
        "no token may be created from an empty pool key"
    );
}

/// Format config: Momir's Madness is 20 life, 60-card deck, command zone enabled.
#[test]
fn momir_format_config_values() {
    let config = FormatConfig::momir();
    assert_eq!(config.starting_life, 20);
    assert_eq!(config.deck_size, DeckSizeRule::Exactly(60));
    assert!(config.command_zone, "Momir needs the command zone enabled");
    assert!(!config.uses_commander);
}

/// grant_emblem installs a command-zone-activatable ability on the emblem.
#[test]
fn grant_emblem_installs_command_zone_activated_ability() {
    let mut state = GameState::new(FormatConfig::momir(), 2, 42);
    let emblem_id = engine::game::effects::create_emblem::grant_emblem(
        &mut state,
        P0,
        Vec::new(),
        Vec::new(),
        vec![momir_emblem_ability()],
    );
    let emblem = &state.objects[&emblem_id];
    assert!(emblem.is_emblem);
    assert_eq!(emblem.zone, Zone::Command);
    assert_eq!(emblem.abilities.len(), 1);
    assert_eq!(
        emblem.abilities[0].activation_zone,
        Some(Zone::Command),
        "the Momir ability must be command-zone-activatable"
    );
}

/// MP serialization: `GameState::card_db` is `#[serde(skip)]` — the draw source
/// is a local handle to the loaded database, never shipped on the wire. A peer
/// deserializes without it and must have it reinstalled before the emblem can
/// create anything, which is why every build/restore path calls
/// `install_card_db`.
#[test]
fn card_db_handle_is_not_serialized() {
    let (state, _emblem) = momir_state(&[(3, "Hill Giant"), (5, "Air Elemental")]);
    assert!(
        state.card_db.is_some(),
        "precondition: the draw source is installed"
    );

    let json = serde_json::to_string(&state).expect("serialize Momir state");
    assert!(
        !json.contains("card_db"),
        "the card database handle must be #[serde(skip)] and absent from the wire form"
    );

    let de: GameState = serde_json::from_str(&json).expect("deserialize Momir state");
    assert!(
        de.card_db.is_none(),
        "a deserialized peer starts with no draw source until install_card_db runs"
    );
    // format_config survives, so the peer knows it is still a Momir game.
    assert_eq!(
        de.format_config.format,
        engine::types::format::GameFormat::Momir
    );
}

/// A Momir emblem resolved on a state with no installed database creates no
/// token, rather than panicking or erroring out of a live game (CR 609.3).
/// This is the failure mode `install_card_db` exists to prevent, pinned so it
/// stays a loud no-op instead of becoming a crash.
#[test]
fn missing_card_db_creates_no_token() {
    let (mut state, emblem_id) = momir_state(&[(3, "Hill Giant")]);
    state.card_db = None;

    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Any,
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: 3 },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("a missing draw source resolves as a no-op, never an error");

    assert!(
        !state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .any(|o| o.is_token),
        "no database means no candidates, so no token"
    );
}

/// Determinism: the draw walks the database's fixed scan order and consumes one
/// RNG word, so two states with the same seed and the same database draw the
/// same creature. This is what lets peers and replays agree without the
/// candidate set ever being serialized.
#[test]
fn same_seed_and_database_draw_the_same_creature() {
    let pool = &[
        (3, "Hill Giant"),
        (3, "Gray Ogre"),
        (3, "Pool Wizard"),
        (3, "Air Elemental"),
    ];
    let draw_once = || -> String {
        let (mut state, emblem_id) = momir_state(pool);
        let effect = Effect::CreateTokenCopyFromPool {
            owner: TargetFilter::Controller,
            type_filter: TargetFilter::Any,
            mv: Comparator::EQ,
            mv_bound: QuantityExpr::Fixed { value: 3 },
            selection: CardSelectionMode::Random,
            count: QuantityExpr::Fixed { value: 1 },
            tapped: false,
            enters_attacking: false,
        };
        let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
        let mut events = Vec::new();
        engine::game::effects::create_token_copy_from_pool::resolve(
            &mut state,
            &ability,
            &mut events,
        )
        .expect("draw resolves");
        state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .find(|o| o.is_token)
            .expect("a token is created")
            .name
            .clone()
    };
    assert_eq!(
        draw_once(),
        draw_once(),
        "the same seed over the same database must draw the same creature"
    );
}

/// CR 111.5 guard: a synthetic instant/sorcery pool entry yields no token.
#[test]
fn create_token_copy_from_pool_instant_sorcery_guard() {
    let mut state = GameState::new(FormatConfig::momir(), 2, 42);
    let mut sorcery_face = creature_face("Sorcery Sham", 3);
    sorcery_face.card_type.core_types = vec![CoreType::Sorcery];
    sorcery_face.power = None;
    sorcery_face.toughness = None;
    crate::support::install_synthetic_card_db(&mut state, &[sorcery_face]);

    let emblem_id = engine::game::effects::create_emblem::grant_emblem(
        &mut state,
        P0,
        Vec::new(),
        Vec::new(),
        vec![momir_emblem_ability()],
    );

    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Any,
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: 3 },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };
    let ability = ResolvedAbility::new(effect, vec![], emblem_id, P0);
    let mut events = Vec::new();
    engine::game::effects::create_token_copy_from_pool::resolve(&mut state, &ability, &mut events)
        .expect("instant/sorcery guard must be a clean no-op");

    let token_count = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token)
        .count();
    assert_eq!(
        token_count, 0,
        "CR 111.5: a token that's a copy of an instant/sorcery is not created"
    );
}

// ─────────── the Momir emblem copying an "as enters" creature (CR 614.12a) ───────────

/// A synthetic Tribute creature face, built the way the production pipeline
/// builds one: the printed keyword plus `synthesize_tribute_intrinsics`, which
/// is what turns `Keyword::Tribute(N)` into the CR 702.104a `Moved` replacement
/// chain (`Choose { Opponent, persist } -> Tribute`).
fn tribute_creature_face(name: &str, mana_value: u32, tribute: u32) -> CardFace {
    let mut face = creature_face(name, mana_value);
    face.keywords
        .push(engine::types::keywords::Keyword::Tribute(tribute));
    engine::database::synthesis::synthesize_tribute_intrinsics(&mut face);
    face
}

/// CR 614.12a + CR 702.104a: the Momir emblem's `CreateTokenCopyFromPool` is a
/// SECOND entry into the liminal copy seam, distinct from the `CopyTokenOf` route
/// covered in `rules::tribute`. When the pool creature carries an "as enters"
/// replacement, the emblem's token must still run that chain and still enter.
///
/// This is the reported reproduction, reduced: a Momir game whose emblem copies a
/// Tribute creature. Before the fix the entry paused on the CR 702.104a opponent
/// choice, nothing consumed `pending_liminal_entry_resume` for that prompt kind,
/// and the token was never created — leaving a stranded id that the visible game
/// log rendered as `(unknown #N)`.
#[test]
fn momir_emblem_copying_tribute_creature_runs_entry_chain_and_enters() {
    // `momir_state` builds the Momir game at precombat main and grants the
    // emblem. Its pool argument is empty because this test's candidate has to
    // carry Tribute rather than being a plain `creature_face`: install the
    // one-face database over the empty one the helper left, the same way
    // `create_token_copy_from_pool_applies_type_filter` seeds a custom pool.
    // The emblem draws from `GameState::card_db` at resolution, so this IS the
    // candidate set.
    let (mut state, emblem_id) = momir_state(&[]);
    crate::support::install_synthetic_card_db(
        &mut state,
        &[tribute_creature_face("Tribute Beast", 3, 2)],
    );
    let card = fund_and_card(&mut state, 3);

    let before = state.clone();
    let mut runner = GameRunner::from_state(state);
    let mut events = Vec::new();

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: emblem_id,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activating the Momir emblem must be accepted");
    events.extend(result.events.iter().cloned());

    // Drive the activation and the entry chain the token's copied Tribute raises.
    let mut saw_opponent_choice = false;
    let mut saw_tribute_choice = false;
    for _ in 0..48 {
        let action = match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 3 },
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            } => GameAction::SelectCards { cards: vec![card] },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            // CR 702.104a stage 1: the token's controller chooses an opponent.
            WaitingFor::NamedChoice { player, .. } => {
                assert_eq!(*player, P0, "the copy's controller chooses the opponent");
                saw_opponent_choice = true;
                GameAction::ChooseOption {
                    choice: PlayerId(1).0.to_string(),
                }
            }
            // CR 702.104a stage 2: that opponent decides pay-or-decline.
            WaitingFor::TributeChoice { player, count, .. } => {
                assert_eq!(*player, PlayerId(1), "the chosen opponent decides");
                assert_eq!(*count, 2, "Tribute N is copied with the creature");
                saw_tribute_choice = true;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected WaitingFor during the Momir entry chain: {other:?}"),
        };
        let result = runner.act(action).expect("driving the entry chain");
        events.extend(result.events.iter().cloned());
    }

    assert!(
        saw_opponent_choice,
        "CR 702.104a: the copied Tribute must ask its controller to choose an opponent"
    );
    assert!(
        saw_tribute_choice,
        "CR 702.104a: the chosen opponent must be prompted pay-or-decline"
    );

    let tokens: Vec<&engine::game::game_object::GameObject> = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|o| o.is_token)
        .collect();
    assert_eq!(
        tokens.len(),
        1,
        "the emblem's copy of an as-enters creature must actually enter the battlefield"
    );
    assert_eq!(
        tokens[0]
            .counters(Reader::Outside)
            .get(&engine::types::counter::CounterType::Plus1Plus1)
            .copied(),
        Some(2),
        "CR 702.104a: paid tribute puts N +1/+1 counters on the entering token"
    );
    assert!(
        runner.state().liminal_entries.is_empty(),
        "no entry may be left stranded in `liminal_entries`"
    );

    // The reported symptom itself: `log::resolve_object_name` falls back to
    // `(unknown #N)` for an id in neither `state.objects` nor `state.lki_cache`,
    // which is exactly what a stranded liminal entry is.
    let rendered = format!(
        "{:?}",
        engine::game::log::resolve_log_entries(&events, &before, runner.state())
    );
    // REACH GUARD for the negative assertion below: an empty log, or one that
    // never cites the token, would satisfy `!contains("(unknown #")` for the
    // wrong reason. Pin that the log was actually produced AND actually names
    // this entrant before asserting how it names it.
    assert!(
        rendered.contains("Tribute Beast"),
        "the log must cite the entering token by name, got: {rendered}"
    );
    assert!(
        !rendered.contains("(unknown #"),
        "the visible game log must name every object it cites, got: {rendered}"
    );
}

/// A synthetic snow basic land face, so the Momir fixed deck resolves against a
/// synthetic database.
fn snow_basic_face(name: &str) -> CardFace {
    let basic_type = name.trim_start_matches("Snow-Covered ").to_string();
    CardFace {
        name: name.to_string(),
        mana_cost: ManaCost::NoCost,
        card_type: CardType {
            supertypes: vec![Supertype::Basic, Supertype::Snow],
            core_types: vec![CoreType::Land],
            subtypes: vec![basic_type],
        },
        ..Default::default()
    }
}

/// Regression: game two of a Momir Bo3 created no creature tokens for anyone.
/// The between-games rebuild (`match_flow`) is a fresh `GameState::new`, whose
/// `#[serde(skip)]` card-database handle defaults to `None`, so every emblem
/// activation in games two and three drew from an empty corpus (CR 609.3 no-op).
///
/// REVERT-PROBE: drop the `card_db` carry in
/// `restart_between_games_with_starting_player` and the game-two activation
/// creates no token, failing the `token_count` assertion.
#[test]
fn momir_emblem_creates_token_in_game_two_of_bo3() {
    let mut faces: Vec<CardFace> = MOMIR_SNOW_BASICS
        .iter()
        .map(|name| snow_basic_face(name))
        .collect();
    faces.push(creature_face("Hill Giant", 3));

    let mut state = GameState::new(FormatConfig::momir(), 2, 42);
    state.match_config.match_type = MatchType::Bo3;
    let db = crate::support::install_synthetic_card_db(&mut state, &faces);
    load_and_hydrate_decks(&mut state, &DeckPayload::default(), Some(&db));
    let _ = engine::game::engine::start_game_winner_plays_first(&mut state);

    let mut runner = GameRunner::from_state(state);
    runner
        .act(GameAction::Concede {
            player_id: PlayerId(1),
        })
        .expect("conceding game one must be accepted");
    let fixed_deck: Vec<DeckCardCount> = MOMIR_SNOW_BASICS
        .iter()
        .map(|name| DeckCardCount {
            name: name.to_string(),
            count: 12,
        })
        .collect();
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::BetweenGamesSideboard { .. }
        ));
        runner
            .act(GameAction::SubmitSideboard {
                main: fixed_deck.clone(),
                sideboard: vec![],
            })
            .expect("resubmitting the fixed Momir deck must be accepted");
    }
    let restart = runner
        .act(GameAction::ChoosePlayDraw { play_first: true })
        .expect("choosing play/draw starts game two");
    assert_eq!(runner.state().game_number, 2);

    let mut state = runner.state().clone();
    assert!(
        state.card_db.is_some(),
        "game two must keep the card database the emblem draws from"
    );
    assert!(
        state.all_card_names.iter().any(|name| name == "Hill Giant"),
        "game two must be hydrated from the card database like game one"
    );
    let emblem_id = *state
        .command_zone
        .iter()
        .find(|id| state.objects[*id].is_emblem && state.objects[*id].controller == P0)
        .expect("game two grants P0 a fresh Momir emblem");
    assert!(
        !restart
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::EmblemCreated { .. })),
        "Momir's setup emblem is not an in-game emblem creation"
    );
    assert!(
        !restart.log_entries.iter().any(|row| {
            row.segments.iter().any(|segment| {
                matches!(segment, LogSegment::Text(text) if text.contains(" gets an emblem"))
            })
        }),
        "Momir's setup emblem must not produce a grant log row"
    );
    state.phase = Phase::PreCombatMain;
    state.turn_number = 2;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    let card = fund_and_card(&mut state, 3);

    let runner = activate_emblem(state, emblem_id, 3, card);
    let token_count = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|o| o.is_token && o.name == "Hill Giant")
        .count();
    assert_eq!(
        token_count, 1,
        "game two's emblem must create a creature token"
    );
}

/// Adaptive Armorer — "Vigilance\nWhen this creature enters, draft a card from Adaptive
/// Armorer's spellbook and put it onto the battlefield. When an Equipment enters this way, attach
/// it to target creature you control." A token of it drafts, and the drafted card is a real one
/// although no card of either deck names it.
#[test]
fn a_momir_token_with_a_spellbook_drafts_a_card_with_its_characteristics() {
    let shared = crate::support::shared_card_db().expect("the integration card database");
    let armorer = shared.get_face_by_name("Adaptive Armorer").unwrap();
    let book = armorer.metadata.spellbook.clone();
    let names = book
        .iter()
        .chain([&armorer.name])
        .filter(|name| shared.get_face_by_name(name).is_some())
        .cloned()
        .collect();
    let db =
        engine::database::CardDatabase::from_json_str(&shared.export_subset_json(&names)).unwrap();

    let (mut state, emblem_id) = momir_state(&[]);
    engine::game::install_card_db(&mut state, std::sync::Arc::new(db));
    let discard = fund_and_card(&mut state, 4);
    let mut runner = activate_emblem(state, emblem_id, 4, discard);
    let WaitingFor::SpellbookDraft { options, .. } = &runner.state().waiting_for else {
        panic!(
            "the token's trigger drafts: {:?}",
            runner.state().waiting_for
        );
    };
    assert!(options.iter().all(|card| book.contains(card)));
    // The test database has about half of the list.
    let pick = options
        .iter()
        .find(|card| shared.get_face_by_name(card).is_some())
        .expect("this seed offers a card that the test database has")
        .clone();
    runner
        .act(GameAction::SubmitSpellbookDraft { card: pick.clone() })
        .unwrap();
    let drafted = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == pick)
        .unwrap();
    assert_eq!(drafted.zone, Zone::Battlefield);
    assert!(drafted
        .card_types
        .subtypes
        .iter()
        .any(|name| name == "Equipment"));
    assert!(drafted.printed_ref.is_some());
}
