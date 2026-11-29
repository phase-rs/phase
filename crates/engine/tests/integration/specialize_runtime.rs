//! Digital-only Specialize runtime: pay cost, discard, choose color, apply face.

use engine::database::card_db::CardDatabase;
use engine::game::game_object::BackFaceData;
use engine::game::printed_cards::apply_card_face_to_back_face;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::specialize::SpecializeFaceMap;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TriggerMode;

use crate::support::shared_card_db as load_db;

fn specialize_back(name: &str, color: ManaColor, shard: ManaCostShard) -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: name.into(),
        power: Some(3),
        toughness: Some(3),
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType {
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Wizard".to_string()],
            ..Default::default()
        },
        mana_cost: ManaCost::Cost {
            generic: 2,
            shards: vec![shard],
        },
        keywords: vec![],
        abilities: vec![],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![color],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: vec![],
        casting_options: vec![],
        layout_kind: None,
        parse_warnings: vec![],
    }
}

fn add_specialize_creature(scenario: &mut GameScenario) -> engine::types::identifiers::ObjectId {
    let mut builder = scenario.add_creature(P0, "Test Student", 1, 1);
    builder.from_oracle_text_with_keywords(&["specialize"], "Specialize {0}");
    builder.id()
}

#[test]
fn specialize_applies_chosen_face_and_emits_event() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creature = add_specialize_creature(&mut scenario);

    let discard = scenario
        .add_creature_to_hand(P0, "White Discard", 1, 1)
        .id();

    let mut runner = scenario.build();

    {
        let mut faces = SpecializeFaceMap::new();
        faces.insert(
            ManaColor::White,
            specialize_back(
                "Test Student — White",
                ManaColor::White,
                ManaCostShard::White,
            ),
        );
        faces.insert(
            ManaColor::Blue,
            specialize_back("Test Student — Blue", ManaColor::Blue, ManaCostShard::Blue),
        );
        let obj = runner.state_mut().objects.get_mut(&creature).unwrap();
        obj.specialize_faces = Some(faces);
        runner.state_mut().objects.get_mut(&discard).unwrap().color =
            vec![ManaColor::White, ManaColor::Blue];
    }

    runner
        .act(GameAction::ActivateAbility {
            source_id: creature,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate specialize");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { .. }
    ));

    runner
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .expect("pay discard cost");

    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::SpecializeColor { .. }
        ) {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SpecializeColor { .. }
    ));

    let result = runner
        .act(GameAction::ChooseSpecializeColor {
            color: ManaColor::White,
        })
        .expect("choose white specialization");

    let obj = runner.state().objects.get(&creature).unwrap();
    assert_eq!(obj.name, "Test Student — White");
    assert_eq!(obj.power, Some(3));
    assert_eq!(obj.specialized_color, Some(ManaColor::White));
    assert!(obj.specialize_faces.is_none());
    assert!(!obj
        .keywords
        .iter()
        .any(|k| matches!(k, Keyword::Specialize(_))));

    assert!(
        result.events.iter().any(|e| {
            matches!(
                e,
                GameEvent::Specialized { object_id, color }
                    if *object_id == creature && *color == ManaColor::White
            )
        }),
        "expected Specialized event"
    );
}

#[test]
fn specialize_accepts_basic_land_subtype_discard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creature = add_specialize_creature(&mut scenario);
    let land = scenario
        .add_land_to_hand(P0, "Breeding Pool")
        .with_subtypes(vec!["Forest", "Island"])
        .id();

    let mut runner = scenario.build();

    {
        let mut faces = SpecializeFaceMap::new();
        faces.insert(
            ManaColor::Green,
            specialize_back(
                "Test Student — Green",
                ManaColor::Green,
                ManaCostShard::Green,
            ),
        );
        runner
            .state_mut()
            .objects
            .get_mut(&creature)
            .unwrap()
            .specialize_faces = Some(faces);
    }

    runner
        .act(GameAction::ActivateAbility {
            source_id: creature,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate specialize with land discard available");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { .. }
    ));

    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("pay specialize discard with land subtype");

    for _ in 0..8 {
        if runner
            .state()
            .objects
            .get(&creature)
            .is_some_and(|obj| obj.specialized_color == Some(ManaColor::Green))
        {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }

    let obj = runner.state().objects.get(&creature).unwrap();
    assert_eq!(obj.name, "Test Student — Green");
    assert_eq!(obj.specialized_color, Some(ManaColor::Green));
}

#[test]
fn specialize_rejects_colorless_nonland_discard_before_cost_payment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creature = add_specialize_creature(&mut scenario);
    let colorless = scenario.add_card_to_hand(P0, "Colorless Bauble");

    let mut runner = scenario.build();

    {
        let mut faces = SpecializeFaceMap::new();
        faces.insert(
            ManaColor::White,
            specialize_back(
                "Test Student — White",
                ManaColor::White,
                ManaCostShard::White,
            ),
        );
        runner
            .state_mut()
            .objects
            .get_mut(&creature)
            .unwrap()
            .specialize_faces = Some(faces);
    }

    let err = runner
        .act(GameAction::ActivateAbility {
            source_id: creature,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect_err("colorless nonland card must not be a legal specialize discard");

    assert!(
        err.to_string().contains("Cannot pay activation cost"),
        "unexpected error: {err}"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&colorless),
        "invalid discard must remain in hand"
    );
}

// ---------------------------------------------------------------------------
// Real-card witnesses: "When this creature enters or specializes, …"
// ---------------------------------------------------------------------------
//
// Alchemy Horizons: Baldur's Gate printed five Lae'zel faces with that one
// trigger sentence. Digital-only Specialize is not in the Comprehensive Rules;
// the sentence still declares TWO triggered abilities (CR 603.1 + CR 603.2), so
// the parser must emit both. The ETB rows below are positive reach guards for
// the first half; the specialize rows are the DISCRIMINATING witnesses — the
// half that was silently dropped before the parser admitted `specializes` to
// the event-head lexicon.
//
// The specialize faces are built from the REAL parsed face of the same card
// family (`add_real_card` + `shared_card_db`), never from hand-written trigger
// definitions: `apply_card_face_to_back_face` copies the card database's parsed
// trigger set verbatim. `real_specialize_face` asserts that parsed set contains
// both halves, so a stale fixture (regenerate with
// `python3 scripts/gen-test-fixture.py`) fails loudly instead of witnessing a
// single-trigger face.

const GITHYANKI_WARRIOR: &str = "Lae'zel, Githyanki Warrior";

fn add_pool_mana(runner: &mut GameRunner, mana_type: ManaType, count: usize) {
    let dummy = engine::types::identifiers::ObjectId(0);
    let player = runner
        .state_mut()
        .players
        .iter_mut()
        .find(|player| player.id == P0)
        .expect("P0 exists");
    for _ in 0..count {
        player
            .mana_pool
            .add(ManaUnit::new(mana_type, dummy, false, vec![]));
    }
}

/// Battlefield tokens named `name`.
fn tokens_named(runner: &GameRunner, name: &str) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|object| object.is_token && object.name == name)
        })
        .count()
}

/// The REAL parsed face `face_name`, as specialize-face storage.
fn real_specialize_face(db: &CardDatabase, face_name: &str) -> BackFaceData {
    let face = db
        .get_face_by_name(face_name)
        .unwrap_or_else(|| panic!("card '{face_name}' not found in the card database"));
    let mut back = BackFaceData::default();
    apply_card_face_to_back_face(&mut back, face);
    back.layout_kind = None;

    let modes: Vec<TriggerMode> = back
        .trigger_definitions
        .iter_all()
        .map(|trigger| trigger.mode.clone())
        .collect();
    assert!(
        modes.contains(&TriggerMode::ChangesZone),
        "{face_name}: baked face lacks the enters trigger; got {modes:?} — \
         regenerate the integration fixture (python3 scripts/gen-test-fixture.py)"
    );
    assert!(
        modes.contains(&TriggerMode::Specializes),
        "{face_name}: baked face lacks the specializes trigger; got {modes:?} — \
         regenerate the integration fixture (python3 scripts/gen-test-fixture.py)"
    );
    back
}

struct RealSpecializeBoard {
    runner: GameRunner,
    base: engine::types::identifiers::ObjectId,
    discard: engine::types::identifiers::ObjectId,
    /// One real creature card in P0's graveyard (Callous Warrior's reanimation
    /// target; inert for the other faces).
    graveyard_creature: engine::types::identifiers::ObjectId,
}

/// Base Lae'zel, Githyanki Warrior on the battlefield with the chosen REAL
/// variant face installed, its Specialize {1} discard in hand, a stocked
/// library (for the seek half), and one creature card in the graveyard (for the
/// reanimation half).
fn real_specialize_board(
    db: &'static CardDatabase,
    face_name: &str,
    color: ManaColor,
    discard_name: &str,
) -> RealSpecializeBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let base = scenario.add_real_card(P0, GITHYANKI_WARRIOR, Zone::Battlefield, db);
    let discard = scenario.add_real_card(P0, discard_name, Zone::Hand, db);
    for _ in 0..10 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }
    let graveyard_creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_pool_mana(&mut runner, ManaType::Colorless, 1); // Specialize {1}

    let mut faces = SpecializeFaceMap::new();
    faces.insert(color, real_specialize_face(db, face_name));
    runner
        .state_mut()
        .objects
        .get_mut(&base)
        .expect("the base creature is on the battlefield")
        .specialize_faces = Some(faces);

    RealSpecializeBoard {
        runner,
        base,
        discard,
        graveyard_creature,
    }
}

/// Drive priority / trigger ordering / target selection until the stack
/// settles. `trigger_target` is used when a triggered ability asks for a
/// target (and as the announcement target otherwise).
fn settle_stack(runner: &mut GameRunner, trigger_target: Option<TargetRef>) {
    // Consumed on first use: a step-by-step "up to N" walk completes on the
    // `None` follow-up rather than re-submitting the same target.
    let mut remaining_target = trigger_target;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order simultaneous triggers");
            }
            WaitingFor::TriggerTargetSelection { .. } => match remaining_target.take() {
                Some(target) => {
                    runner
                        .act(GameAction::SelectTargets {
                            targets: vec![target],
                        })
                        .expect("choose the triggered ability's target");
                }
                // A second prompt means the walk wants the remaining optional
                // slots completed, not the same target re-submitted.
                None => {
                    runner
                        .act(GameAction::ChooseTarget { target: None })
                        .expect("complete the up-to-N target walk");
                }
            },
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: remaining_target.take(),
                    })
                    .expect("choose the ability's target");
            }
            // CR 601.2g: floated mana can park for confirmation even under
            // `CastPaymentMode::Auto`.
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("finalize the floated mana payment");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while settling the stack: {other:?}"),
        }
    }
    panic!("stack did not settle");
}

/// Activate the base card's Specialize {1}, pay the discard cost, and let the
/// chosen REAL face's triggers resolve. Only one specialization color is
/// available, so the engine applies it without a `ChooseSpecializeColor` step.
fn specialize_prepared_face(
    board: &mut RealSpecializeBoard,
    color: ManaColor,
    trigger_target: Option<TargetRef>,
) {
    let ability_index = board.runner.state().objects[&board.base]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::Specialize))
        .expect("the base card's Specialize ability");

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.base,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Specialize");

    // The {1} component rides floated mana through a `ManaPayment` confirmation
    // (CR 601.2g); the discard component is the `PayCost` choice. The two may
    // be announced in either order, so drive both until control returns.
    let mut discard_paid = false;
    for _ in 0..16 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::ManaPayment { .. } => {
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("finalize the floated mana payment");
            }
            WaitingFor::PayCost { .. } => {
                board
                    .runner
                    .act(GameAction::SelectCards {
                        cards: vec![board.discard],
                    })
                    .expect("pay the discard half of Specialize");
                discard_paid = true;
            }
            WaitingFor::Priority { .. }
            | WaitingFor::TriggerTargetSelection { .. }
            | WaitingFor::TargetSelection { .. } => break,
            other => panic!("unexpected prompt while paying Specialize: {other:?}"),
        }
    }
    assert!(
        discard_paid,
        "Specialize's discard cost must prompt and be paid"
    );

    settle_stack(&mut board.runner, trigger_target);

    let object = board
        .runner
        .state()
        .objects
        .get(&board.base)
        .expect("the specialized permanent is still present");
    assert_eq!(
        object.specialized_color,
        Some(color),
        "the chosen specialize face must be applied"
    );
}

fn cast_real_card(runner: &mut GameRunner, card: engine::types::identifiers::ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the real card");
}

/// ETB positive reach guard: casting Wrathful from hand makes two Soldier
/// tokens through the first half of the split trigger.
#[test]
fn laezel_wrathful_etb_creates_two_soldier_tokens() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let laezel = scenario.add_real_card(P0, "Lae'zel, Wrathful Warrior", Zone::Hand, db);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // {3}{R}{W}
    add_pool_mana(&mut runner, ManaType::Colorless, 3);
    add_pool_mana(&mut runner, ManaType::Red, 1);
    add_pool_mana(&mut runner, ManaType::White, 1);

    cast_real_card(&mut runner, laezel);
    settle_stack(&mut runner, None);

    assert_eq!(
        runner.state().objects[&laezel].zone,
        Zone::Battlefield,
        "Wrathful must have resolved onto the battlefield"
    );
    assert_eq!(
        tokens_named(&runner, "Soldier"),
        2,
        "the enters half must still create two 1/1 white Soldier tokens"
    );
}

/// THE discriminating witness: specialize Lae'zel, Githyanki Warrior into the
/// REAL Lae'zel, Wrathful Warrior face. The specializes half must fire and
/// create two Soldier tokens. Reverting the `specializes` event-head entry
/// leaves the face's trigger parse without a Specializes definition, so the
/// trigger never fires and this assertion fails.
#[test]
fn laezel_wrathful_specialize_fires_the_specializes_trigger() {
    let Some(db) = load_db() else {
        return;
    };

    let mut board = real_specialize_board(
        db,
        "Lae'zel, Wrathful Warrior",
        ManaColor::Red,
        "Lightning Bolt",
    );
    specialize_prepared_face(&mut board, ManaColor::Red, None);

    assert_eq!(
        board.runner.state().objects[&board.base].name,
        "Lae'zel, Wrathful Warrior",
        "the specialize face must be installed"
    );
    assert_eq!(
        tokens_named(&board.runner, "Soldier"),
        2,
        "the specializes half must create two 1/1 white Soldier tokens"
    );
}

/// ETB positive reach guard for the seek half.
#[test]
fn laezel_blessed_etb_seeks_a_nonland_permanent() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let laezel = scenario.add_real_card(P0, "Lae'zel, Blessed Warrior", Zone::Hand, db);
    // Every library card matches "nonland permanent card with mana value 3 or
    // less", so the seek is deterministic in its observable (one card to hand).
    for _ in 0..10 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // {3}{W}{W}
    add_pool_mana(&mut runner, ManaType::Colorless, 3);
    add_pool_mana(&mut runner, ManaType::White, 2);

    cast_real_card(&mut runner, laezel);
    settle_stack(&mut runner, None);

    assert_eq!(runner.state().objects[&laezel].zone, Zone::Battlefield);
    let hand = &runner.state().players[0].hand;
    assert_eq!(
        hand.len(),
        1,
        "the enters half must seek exactly one card; hand = {hand:?}"
    );
    assert_eq!(runner.state().objects[&hand[0]].name, "Grizzly Bears");
    assert_eq!(
        runner.state().players[0].library.len(),
        9,
        "exactly one card must have left the library"
    );
}

/// Specialize leg for the seek half.
#[test]
fn laezel_blessed_specialize_seeks_a_nonland_permanent() {
    let Some(db) = load_db() else {
        return;
    };

    let mut board = real_specialize_board(
        db,
        "Lae'zel, Blessed Warrior",
        ManaColor::White,
        "Swords to Plowshares",
    );
    specialize_prepared_face(&mut board, ManaColor::White, None);

    assert_eq!(
        board.runner.state().objects[&board.base].name,
        "Lae'zel, Blessed Warrior"
    );
    let hand = &board.runner.state().players[0].hand;
    assert_eq!(
        hand.len(),
        1,
        "the specializes half must seek exactly one card; hand = {hand:?}"
    );
    assert_eq!(board.runner.state().objects[&hand[0]].name, "Grizzly Bears");
    assert_eq!(
        board.runner.state().players[0].library.len(),
        9,
        "exactly one card must have left the library"
    );
}

/// ETB positive reach guard for the reanimation half.
#[test]
fn laezel_callous_etb_returns_a_creature_card_from_the_graveyard() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let laezel = scenario.add_real_card(P0, "Lae'zel, Callous Warrior", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // {3}{W}{B}
    add_pool_mana(&mut runner, ManaType::Colorless, 3);
    add_pool_mana(&mut runner, ManaType::White, 1);
    add_pool_mana(&mut runner, ManaType::Black, 1);

    cast_real_card(&mut runner, laezel);
    settle_stack(&mut runner, Some(TargetRef::Object(bears)));

    assert_eq!(runner.state().objects[&laezel].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "the enters half must return the target creature card to the battlefield"
    );
}

/// Specialize leg for the reanimation half. The graveyard holds exactly one
/// legal creature card (the seeded Grizzly Bears; the discarded Duress is a
/// sorcery), so the "up to two … total mana value 3 or less" target set has a
/// single legal choice and the returned permanent is unambiguous.
#[test]
fn laezel_callous_specialize_returns_a_creature_card_from_the_graveyard() {
    let Some(db) = load_db() else {
        return;
    };

    let mut board =
        real_specialize_board(db, "Lae'zel, Callous Warrior", ManaColor::Black, "Duress");
    let bears = board.graveyard_creature;
    specialize_prepared_face(&mut board, ManaColor::Black, Some(TargetRef::Object(bears)));

    assert_eq!(
        board.runner.state().objects[&board.base].name,
        "Lae'zel, Callous Warrior"
    );
    assert_eq!(
        board.runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "the specializes half must return the target creature card to the battlefield"
    );
}
