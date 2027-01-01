//! Thieving Skydiver — formerly census row `"thieving skydiver"` (`wrong_object`,
//! retired by this module's fixes), clauses "X can't be 0." and "If that artifact is an Equipment, attach it to
//! this creature.".
//!
//! Thieving Skydiver prints "Kicker {X}. X can't be 0.". CR 702.33a makes the
//! kicker an optional additional cost; CR 601.2b + CR 107.3a have the caster
//! announce its X while casting, and the printed annotation forbids X = 0. A
//! creature spell has no spell ability to carry the floor, so before the fix the
//! floor reached no carrier and a kicked Skydiver was offered (and accepted)
//! X = 0. The floor now rides the object as `CastingRestriction::MinimumX` and
//! the announcement reads it through `casting::announced_x_floor`.
//!
//! Every row drives the real cast pipeline (`GameAction::CastSpell` →
//! `DecideOptionalCost` → `ChooseX`) or the real activation pipeline
//! (`GameAction::ActivateAbility`), with verbatim MTGJSON Oracle text:
//!
//!   * `thieving_skydiver_kicked_x_cannot_be_zero` — PRIMARY REVERT
//!     DISCRIMINATOR: `min == 1` and `ChooseX { value: 0 }` is refused (before
//!     the fix: `min == 0`, accepted).
//!   * `verdeloth_kicked_x_may_be_zero` — negative sibling: "Kicker {X}" with no
//!     annotation may announce 0.
//!   * `thieving_skydiver_unkicked_announces_no_x` — CR 702.33d: an unkicked
//!     Skydiver announces no X, so the floor never blocks the cast.
//!   * `mind_grind_is_offered_only_when_x_one_can_be_paid` — CR 118.3: the castability
//!     offer prices the lowest legal X, not X = 0.
//!   * `mind_grind_keeps_its_spell_floor` — the spell ability's own floor still
//!     reaches the announcement through the new authority.
//!   * `thieving_skydiver_two_islands_casts_unkicked_without_a_kicker_offer` —
//!     CR 601.2h: with two Islands no legal X (X >= 1) is payable, so the kicker
//!     is never offered and the cast completes unkicked (before the fix: the
//!     kicker was offered from a symbolic preview and its payment then failed).
//!   * `verdeloth_exact_mana_still_offers_kicker_at_x_zero` — negative sibling:
//!     with no floor the preview stays symbolic and an exact-mana kicker at X = 0
//!     is still offered.
//!   * `thieving_skydiver_kicked_x1_under_urzas_incubator_pays_one_island` —
//!     CR 601.2f: Urza's Incubator naming Merfolk makes the kicked X = 1 total
//!     {U}; the X ceiling now probes the concrete total (before the fix: the
//!     clipped symbolic ceiling was 0 and the kicker was refused).
//!   * `released_v0_147_1_kicked_skydiver_x_prompt_restores_with_its_floor`,
//!     `released_v0_147_1_kicked_skydiver_x_prompt_without_a_legal_x_is_refused`,
//!     `released_v0_147_1_kicked_skydiver_announced_x_zero_is_refused` — saves
//!     written by the released v0.147.1 engine, restored through the card-DB
//!     rehydrating restore path: an open X prompt is raised to the printed
//!     floor, and a cast with no legal X or an X already announced below the
//!     floor is refused with `LegacyXAnnouncementBelowFloor`.
//!   * `released_v0_147_1_skydiver_kicker_choice_without_a_payable_x_is_refused`,
//!     `released_v0_147_1_skydiver_kicker_choice_with_a_payable_x_restores` —
//!     released saves taken at the kicker choice, before any X is announced:
//!     with two Islands the released writer offered a kicker payable only at
//!     X = 0, so the restore is refused with the same typed error; with three
//!     Islands the kicker is still offered and X = 1 completes the cast.
//!   * `activated_x_ignores_the_objects_spell_floor` — CR 602.2b + CR 107.3k:
//!     an activated ability's X is independent of the object's spell floor.
//!
//! The attach rider "If that artifact is an Equipment, attach it to this
//! creature." attaches the gained artifact to Skydiver itself: CR 201.5 + CR
//! 700.7 make "this creature" the source, CR 701.3a moves the Equipment from
//! wherever it is, CR 301.5c forbids an Equipment from equipping itself (this
//! attachment does not), and CR 400.7 + CR
//! 701.3b leave the Equipment where it is if Skydiver has left the battlefield.
//! Before the fix the host collapsed onto the gained artifact, so the attach was
//! a self-attachment no-op. Each kicked row casts with X = 1 and drives the
//! enters trigger to an empty stack:
//!
//!   * `thieving_skydiver_attaches_stolen_equipment_to_itself` — PRIMARY REVERT
//!     DISCRIMINATOR: an opponent's equipped Bonesplitter ends attached to
//!     Skydiver (before the fix: still on its prior host).
//!   * `thieving_skydiver_steals_a_non_equipment_without_attaching` — "If that
//!     artifact is an Equipment" is false for Sol Ring: stolen, nothing attaches.
//!   * `thieving_skydiver_moves_its_own_equipment_onto_itself` — ruling: an
//!     artifact you already control may be targeted and is moved onto Skydiver.
//!   * `thieving_skydiver_murdered_in_response_leaves_the_equipment_on_its_host`
//!     — ruling: P1 Murders Skydiver in response to its enters trigger; the
//!     control change still happens but the Equipment stays on the Bears.

use engine::database::CardDatabase;
use engine::game::casting::can_cast_object_now;
use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AdditionalCost, CastingRestriction, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Thieving Skydiver `{1}{U}` Creature — Merfolk Rogue 2/1, keywords
/// `["Flying","Kicker"]` — verbatim MTGJSON Oracle text.
const THIEVING_SKYDIVER: &str = "Kicker {X}. X can't be 0. (You may pay an additional {X} as you cast this spell.)\nFlying\nWhen this creature enters, if it was kicked, gain control of target artifact with mana value X or less. If that artifact is an Equipment, attach it to this creature.";

/// Verdeloth the Ancient `{4}{G}{G}` Legendary Creature — Treefolk 4/7, keywords
/// `["Kicker"]` — verbatim MTGJSON Oracle text.
const VERDELOTH: &str = "Kicker {X} (You may pay an additional {X} as you cast this spell.)\nSaproling creatures and other Treefolk creatures get +1/+1.\nWhen Verdeloth enters, if it was kicked, create X 1/1 green Saproling creature tokens.";

/// Mind Grind `{X}{U}{B}` Sorcery — verbatim MTGJSON Oracle text.
const MIND_GRIND: &str = "Each opponent reveals cards from the top of their library until they reveal X land cards, then puts all cards revealed this way into their graveyard. X can't be 0.";

/// Chimeric Staff `{4}` Artifact — verbatim MTGJSON Oracle text.
const CHIMERIC_STAFF: &str =
    "{X}: This artifact becomes an X/X Construct artifact creature until end of turn.";

/// Bonesplitter `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// Short Sword `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const SHORT_SWORD: &str = "Equipped creature gets +1/+1.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";

/// Sol Ring `{1}` Artifact — verbatim MTGJSON Oracle text.
const SOL_RING: &str = "{T}: Add {C}{C}.";

/// Murder `{1}{B}{B}` Instant — verbatim MTGJSON Oracle text.
const MURDER: &str = "Destroy target creature.";

/// Urza's Incubator `{3}` Artifact — verbatim MTGJSON Oracle text.
const URZAS_INCUBATOR: &str = "As this artifact enters, choose a creature type.\nCreature spells of the chosen type cost {2} less to cast.";

/// Released v0.147.1 saves (see `legacy_saves/v0_147_1.provenance`). Frozen:
/// never regenerate with a newer engine.
const RELEASED_THREE_ISLANDS_X_PROMPT: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_147_1/kicked_skydiver_x_prompt_three_islands.json.gz"
);
const RELEASED_TWO_ISLANDS_X_PROMPT: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_147_1/kicked_skydiver_x_prompt_two_islands.json.gz"
);
const RELEASED_ANNOUNCED_X_ZERO: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_147_1/kicked_skydiver_x_announced_zero_mana_payment.json.gz"
);
const RELEASED_TWO_ISLANDS_KICKER_CHOICE: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_147_1/skydiver_kicker_choice_two_islands.json.gz");
const RELEASED_THREE_ISLANDS_KICKER_CHOICE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_147_1/skydiver_kicker_choice_three_islands.json.gz"
);

/// Thieving Skydiver in P0's hand, built through the MTGJSON-keyword parser route
/// (the production card-data route), with `islands` Islands on the battlefield.
fn skydiver_with_islands(islands: usize) -> (GameRunner, ObjectId) {
    let (scenario, skydiver) = skydiver_scenario(islands);
    (scenario.build(), skydiver)
}

/// The unbuilt scenario behind [`skydiver_with_islands`], so a row can add its
/// own artifacts and creatures before `build()`.
fn skydiver_scenario(islands: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skydiver = scenario
        .add_creature_to_hand(P0, "Thieving Skydiver", 2, 1)
        .from_oracle_text_with_keywords(&["flying", "kicker"], THIEVING_SKYDIVER)
        .with_subtypes(vec!["Merfolk", "Rogue"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    for _ in 0..islands {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    (scenario, skydiver)
}

/// CR 601.2b: cast `spell` and assert, unconditionally, that the kicker is
/// offered before any X is announced.
fn cast_to_kicker_choice(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 begins the cast");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the kicker must be offered first, got {:?}",
        runner.state().waiting_for
    );
}

/// The `(min, max)` of the pending X announcement, asserting it was reached.
fn x_bounds(runner: &GameRunner) -> (u32, u32) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseXValue {
            player, min, max, ..
        } => {
            assert_eq!(*player, P0, "P0 announces the X");
            (*min, *max)
        }
        other => panic!("expected the X announcement, got {other:?}"),
    }
}

/// PRIMARY REVERT DISCRIMINATOR. CR 601.2b + CR 107.3a: kicked, Thieving
/// Skydiver's "X can't be 0." makes 1 the lowest X the caster may announce.
#[test]
fn thieving_skydiver_kicked_x_cannot_be_zero() {
    let (mut runner, skydiver) = skydiver_with_islands(3);
    cast_to_kicker_choice(&mut runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");

    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 1, "\"X can't be 0.\" floors the kicker's X");
    assert_eq!(
        max, 1,
        "three Islands leave one mana for X after {{1}}{{U}}"
    );

    assert!(
        runner.act(GameAction::ChooseX { value: 0 }).is_err(),
        "X = 0 must be refused"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "the refused announcement leaves the X prompt open, got {:?}",
        runner.state().waiting_for
    );

    // Reach guard: the legal announcement completes the cast.
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast completes, got {:?}",
        runner.state().waiting_for
    );
}

/// Negative sibling. CR 107.3a: Verdeloth the Ancient prints "Kicker {X}" with no
/// floor, so a kicked Verdeloth may announce X = 0.
#[test]
fn verdeloth_kicked_x_may_be_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let verdeloth = scenario
        .add_creature_to_hand(P0, "Verdeloth the Ancient", 4, 7)
        .from_oracle_text_with_keywords(&["kicker"], VERDELOTH)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    for _ in 0..8 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let mut runner = scenario.build();
    cast_to_kicker_choice(&mut runner, verdeloth);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");

    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 0, "no printed floor: X may be 0");
    assert_eq!(max, 2);
    runner
        .act(GameAction::ChooseX { value: 0 })
        .expect("X = 0 is legal for Verdeloth");
}

/// CR 702.33d: only a spell whose kicker was declared is kicked. Declining the
/// kicker announces no X, so the floor never blocks the cast (CR 601.3: the
/// `MinimumX` restriction is not a timing gate either).
#[test]
fn thieving_skydiver_unkicked_announces_no_x() {
    let (mut runner, skydiver) = skydiver_with_islands(3);
    cast_to_kicker_choice(&mut runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("P0 declines the kicker");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "an unkicked Skydiver announces no X"
    );
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the unkicked Skydiver resolves, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Battlefield);
}

/// CR 118.3 + CR 107.3a: a spell whose X can't be 0 is castable only if the cost at X = 1
/// can be paid. Mind Grind is {X}{U}{B}, so an Island and a Swamp aren't enough.
#[test]
fn mind_grind_is_offered_only_when_x_one_can_be_paid() {
    for (islands, castable) in [(1, false), (2, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mind_grind = scenario
            .add_spell_to_hand_from_oracle(P0, "Mind Grind", false, MIND_GRIND)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Black],
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::Black);
        for _ in 0..islands {
            scenario.add_basic_land(P0, ManaColor::Blue);
        }
        let runner = scenario.build();
        assert_eq!(
            can_cast_object_now(runner.state(), P0, mind_grind),
            castable,
            "{islands} Islands"
        );
    }
}

/// CR 601.2b + CR 107.3a: Mind Grind's floor is its spell ability's own
/// `min_x_value`; it must still reach the announcement through the authority
/// that also reads the object floor (no object floor here).
#[test]
fn mind_grind_keeps_its_spell_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mind_grind = scenario
        .add_spell_to_hand_from_oracle(P0, "Mind Grind", false, MIND_GRIND)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Black],
        })
        .id();
    for color in [
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Blue,
        ManaColor::Black,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&mind_grind].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mind_grind,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Mind Grind");
    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 1, "Mind Grind's \"X can't be 0.\" floors its X");
    assert!(max >= 1, "reach guard: a legal X exists (max {max})");
}

/// F4 DISCRIMINATOR. CR 601.2h + CR 107.3a: with exactly two Islands, Skydiver's
/// `{1}{U}` leaves no mana for "Kicker {X}. X can't be 0.": the cheapest legal
/// kicked total is `{2}{U}` (X = 1), which is unpayable, so the kicker is never
/// offered ("Unpayable costs can't be paid.") and the cast completes unkicked.
/// Paired positive: `thieving_skydiver_kicked_x_cannot_be_zero` (three Islands)
/// is offered the kicker and announces X = 1.
#[test]
fn thieving_skydiver_two_islands_casts_unkicked_without_a_kicker_offer() {
    let (mut runner, skydiver) = skydiver_with_islands(2);
    let card_id = runner.state().objects[&skydiver].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: skydiver,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Skydiver");
    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 },
        "no kicker payment is offered: the cast completes, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&skydiver].zone, Zone::Stack);
    let entry = state.stack.last().expect("Skydiver is on the stack");
    assert_eq!(entry.source_id, skydiver);
    // CR 702.33d: the cast's kicker payments and X are stamped on the spell.
    let spell = &state.objects[&skydiver];
    assert!(
        spell.kickers_paid.is_empty(),
        "the cast is unkicked: {:?}",
        spell.kickers_paid
    );
    assert_eq!(spell.cost_x_paid, None, "no X was announced");
    assert!(
        state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Island")
            .all(|id| state.objects[id].tapped),
        "both Islands paid {{1}}{{U}}"
    );
}

/// Negative sibling. CR 107.3a: Verdeloth the Ancient's "Kicker {X}" has no
/// floor, so the declaration preview stays symbolic: with exactly six Forests
/// (its mana cost) the kicker is still offered and X = 0 is announced.
#[test]
fn verdeloth_exact_mana_still_offers_kicker_at_x_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let verdeloth = scenario
        .add_creature_to_hand(P0, "Verdeloth the Ancient", 4, 7)
        .from_oracle_text_with_keywords(&["kicker"], VERDELOTH)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let mut runner = scenario.build();
    cast_to_kicker_choice(&mut runner, verdeloth);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");
    assert_eq!(x_bounds(&runner), (0, 0));
    runner
        .act(GameAction::ChooseX { value: 0 })
        .expect("X = 0 is legal for Verdeloth");
    assert_eq!(runner.state().objects[&verdeloth].zone, Zone::Stack);
}

/// F2 DISCRIMINATOR. CR 601.2f: the total is the mana cost plus additional
/// costs minus reductions. Urza's Incubator naming Merfolk ("Creature spells of
/// the chosen type cost {2} less to cast.") makes Skydiver kicked at X = 1 cost
/// `{1}{U}` + `{1}` − `{2}` = `{U}`, which one Island pays (CR 118.3). X = 0 is
/// refused by "X can't be 0." and X = 2 (`{1}{U}`) is above the concrete
/// ceiling. Before the fix the ceiling was the clipped symbolic estimate (0),
/// so the kicker declaration itself was refused.
#[test]
fn thieving_skydiver_kicked_x1_under_urzas_incubator_pays_one_island() {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let (mut scenario, skydiver) = skydiver_scenario(0);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let incubator = scenario
        .add_artifact_to_hand_from_oracle(P0, "Urza's Incubator", URZAS_INCUBATOR)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![],
        })
        .id();
    let island = scenario.add_real_card(P0, "Island", Zone::Hand, &db);
    let bonesplitter = scenario
        .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();

    // Urza's Incubator, naming Merfolk.
    let card_id = runner.state().objects[&incubator].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: incubator,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Urza's Incubator");
    let mut named = false;
    for _ in 0..16 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::NamedChoice { player, .. } if *player == P0 => {
                named = true;
                GameAction::ChooseOption {
                    choice: "Merfolk".to_string(),
                }
            }
            other => panic!("unexpected prompt while casting the Incubator: {other:?}"),
        };
        runner.act(action).expect("the Incubator resolves");
    }
    assert!(named, "reach: Merfolk was named as the Incubator entered");
    assert_eq!(runner.state().objects[&incubator].zone, Zone::Battlefield);

    let card_id = runner.state().objects[&island].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: island,
            card_id,
        })
        .expect("P0 plays the Island");

    cast_to_kicker_choice(&mut runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the kicker is payable at X = 1 under the Incubator");
    assert_eq!(x_bounds(&runner), (1, 1));
    assert!(
        runner.act(GameAction::ChooseX { value: 0 }).is_err(),
        "X = 0 must be refused"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { .. }
    ));
    assert!(
        runner.act(GameAction::ChooseX { value: 2 }).is_err(),
        "X = 2 costs {{1}}{{U}}, more than the one Island"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { .. }
    ));
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 costs {U}");

    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&skydiver].zone, Zone::Stack);
    let spell = &state.objects[&skydiver];
    assert_eq!(spell.cost_x_paid, Some(1));
    assert!(!spell.kickers_paid.is_empty(), "the spell is kicked");
    assert!(state.objects[&island].tapped, "the Island paid {{U}}");
    assert_eq!(state.players[0].mana_pool.total(), 0);

    // X = 1 reaches the trigger's "mana value X or less": Bonesplitter (MV 1).
    drive_to_empty_stack(
        &mut runner,
        skydiver,
        bonesplitter,
        Departure::Stays,
        TriggerDrive::default(),
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(skydiver))
    );
}

/// CR 602.2b + CR 107.3k: an activated ability's X is its own. An object that
/// carries a spell floor (`MinimumX`) still announces its activation's X from 0.
/// No printed card has both a kicker "X can't be 0." and an X-cost activated
/// ability, but the object keeps `casting_restrictions` on the battlefield, so a
/// Skydiver that gains such an ability would reach this branch; Chimeric Staff
/// (verbatim) supplies the X activation and the fixture supplies the floor.
#[test]
fn activated_x_ignores_the_objects_spell_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario
        .add_artifact_from_oracle(P0, "Chimeric Staff", CHIMERIC_STAFF)
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&staff)
        .unwrap()
        .casting_restrictions
        .push(CastingRestriction::MinimumX { value: 1 });

    runner
        .act(GameAction::ActivateAbility {
            source_id: staff,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 activates Chimeric Staff");
    let (min, max) = x_bounds(&runner);
    assert_eq!(
        min, 0,
        "the object's spell floor doesn't bind an activation's X"
    );
    assert_eq!(max, 2, "reach guard: two Islands pay up to X = 2");
}

/// What [`drive_kicked_trigger`] observed while it drove the enters trigger.
#[derive(Default)]
struct TriggerDrive {
    /// The trigger's target prompt opened and was answered with the named id.
    target_prompt_answered: bool,
    /// P1 cast Murder while the stack held exactly Skydiver's enters trigger.
    trigger_on_stack_when_murder_cast: bool,
    events: Vec<GameEvent>,
}

impl TriggerDrive {
    fn attach_resolved(&self) -> bool {
        self.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Attach,
                    ..
                }
            )
        })
    }
}

/// Whether Skydiver stays on the battlefield until its enters trigger resolves.
#[derive(Clone, Copy)]
enum Departure {
    Stays,
    /// P1 casts Murder ("Destroy target creature.") at Skydiver in response to
    /// its enters trigger.
    MurderedInResponse {
        murder: ObjectId,
    },
}

/// Cast `skydiver` kicked with X = 1 (CR 702.33a + CR 601.2b), then drive the
/// enters trigger to an empty stack (see [`drive_to_empty_stack`]).
fn drive_kicked_trigger(
    runner: &mut GameRunner,
    skydiver: ObjectId,
    target: ObjectId,
    departure: Departure,
) -> TriggerDrive {
    cast_to_kicker_choice(runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");
    let (min, max) = x_bounds(runner);
    assert_eq!(min, 1, "\"X can't be 0.\" floors the kicker's X");
    assert!(max >= 1, "reach guard: X = 1 is payable (max {max})");
    let mut drive = TriggerDrive::default();
    let result = runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    drive.events.extend(result.events);
    drive_to_empty_stack(runner, skydiver, target, departure, drive)
}

/// Drive a cast Skydiver and its enters trigger to an empty stack with public
/// actions only: P0 answers its trigger's target prompt with `target` and
/// passes priority; P1 passes, or (`MurderedInResponse`) casts Murder at
/// Skydiver once the stack holds exactly the enters trigger. Any other prompt
/// panics.
fn drive_to_empty_stack(
    runner: &mut GameRunner,
    skydiver: ObjectId,
    target: ObjectId,
    departure: Departure,
    mut drive: TriggerDrive,
) -> TriggerDrive {
    let mut murder_cast = false;
    for _ in 0..64 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } if state.stack.is_empty() => return drive,
            WaitingFor::Priority { player } if *player == P0 => GameAction::PassPriority,
            WaitingFor::Priority { player } if *player == P1 => match departure {
                Departure::MurderedInResponse { murder } if !murder_cast => {
                    let top = state.stack.last().expect("nonempty stack");
                    if state.stack.len() == 1
                        && top.source_id == skydiver
                        && matches!(top.kind, StackEntryKind::TriggeredAbility { .. })
                    {
                        murder_cast = true;
                        drive.trigger_on_stack_when_murder_cast = true;
                        GameAction::CastSpell {
                            object_id: murder,
                            card_id: state.objects[&murder].card_id,
                            targets: vec![],
                            payment_mode: CastPaymentMode::Auto,
                        }
                    } else {
                        GameAction::PassPriority
                    }
                }
                Departure::MurderedInResponse { .. } | Departure::Stays => GameAction::PassPriority,
            },
            WaitingFor::TriggerTargetSelection { player, .. }
            | WaitingFor::TargetSelection { player, .. }
                if *player == P0 =>
            {
                drive.target_prompt_answered = true;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                }
            }
            WaitingFor::TargetSelection { player, .. } if *player == P1 => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(skydiver)),
                }
            }
            other => panic!("unexpected prompt while driving the enters trigger: {other:?}"),
        };
        let label = format!("{action:?}");
        let result = runner
            .act(action)
            .unwrap_or_else(|err| panic!("{label} refused: {err:?}"));
        drive.events.extend(result.events);
    }
    panic!(
        "the enters trigger did not finish; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// PRIMARY REVERT DISCRIMINATOR. CR 701.3a + CR 201.5 + CR 613.1b: kicked with
/// X = 1, Skydiver gains control of an opponent's Bonesplitter and attaches it to
/// itself, taking it from the opponent's creature. Before the fix the host
/// collapsed onto Bonesplitter itself (a CR 301.5c no-op), so it stayed on the
/// Bears. A second opponent Equipment (Short Sword) makes the target a real
/// choice and must be left alone.
#[test]
fn thieving_skydiver_attaches_stolen_equipment_to_itself() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let lions = scenario.add_creature(P1, "Savannah Lions", 2, 1).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let short_sword = scenario
        .add_artifact_from_oracle(P1, "Short Sword", SHORT_SWORD)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bonesplitter, bears);
    attach_to(runner.state_mut(), short_sword, lions);

    let drive = drive_kicked_trigger(&mut runner, skydiver, bonesplitter, Departure::Stays);

    // Reach guards: the target prompt opened (two legal artifacts) and the
    // GainControl half resolved.
    assert!(
        drive.target_prompt_answered,
        "the trigger's target prompt must open and be answered"
    );
    let state = runner.state();
    assert_eq!(state.objects[&skydiver].zone, Zone::Battlefield);
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(skydiver)),
        "\"attach it to this creature\" puts Bonesplitter on Skydiver, not back on \
         the Bears ({bears:?})"
    );
    assert!(state.objects[&skydiver].attachments.contains(&bonesplitter));
    assert!(!state.objects[&bears].attachments.contains(&bonesplitter));
    // CR 613.4c: Bonesplitter's +2/+0 now applies to Skydiver (printed 2/1).
    assert_eq!(state.objects[&skydiver].power(Reader::Outside), Some(4));

    // Hostile sibling: the untargeted Short Sword keeps its controller and host.
    assert_eq!(state.objects[&short_sword].controller, P1);
    assert_eq!(
        state.objects[&short_sword].attached_to,
        Some(AttachTarget::Object(lions))
    );
}

/// Negative sibling. "If that artifact is an Equipment" is false for Sol Ring:
/// CR 701.3a never runs, so the steal happens and nothing is attached.
#[test]
fn thieving_skydiver_steals_a_non_equipment_without_attaching() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let sol_ring = scenario
        .add_artifact_from_oracle(P1, "Sol Ring", SOL_RING)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();

    let drive = drive_kicked_trigger(&mut runner, skydiver, sol_ring, Departure::Stays);

    // Reach guard: the GainControl half resolved.
    let state = runner.state();
    assert_eq!(state.objects[&sol_ring].controller, P0);
    assert!(state.objects[&skydiver].attachments.is_empty());
    assert_eq!(state.objects[&sol_ring].attached_to, None);
    assert!(
        !drive.attach_resolved(),
        "the Equipment condition gates the attach off for a non-Equipment"
    );
}

/// Ruling: "Thieving Skydiver's ability can target an artifact you already
/// control. You'll attach it to Thieving Skydiver if it's an Equipment." CR
/// 701.3a: the Equipment is taken from where it currently is (P0's
/// Ornithopter). Sol Ring makes the target a real choice.
#[test]
fn thieving_skydiver_moves_its_own_equipment_onto_itself() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let ornithopter = scenario.add_creature(P0, "Ornithopter", 0, 2).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let sol_ring = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", SOL_RING)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bonesplitter, ornithopter);

    let drive = drive_kicked_trigger(&mut runner, skydiver, bonesplitter, Departure::Stays);

    assert!(
        drive.target_prompt_answered,
        "the trigger's target prompt must open and be answered"
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(skydiver))
    );
    assert!(!state.objects[&ornithopter]
        .attachments
        .contains(&bonesplitter));
    assert_eq!(
        state.objects[&sol_ring].attached_to, None,
        "the untargeted Sol Ring is untouched"
    );
}

/// Ruling: "If the Equipment can't be attached to Thieving Skydiver, most likely
/// because Thieving Skydiver has left the battlefield before its triggered
/// ability resolves, the Equipment remains attached to whatever it's currently
/// attached to" and "The control-change effect … doesn't expire if Thieving
/// Skydiver leaves the battlefield." P1 Murders Skydiver in response to its
/// enters trigger. CR 400.7: the Skydiver in the graveyard is a new object, so
/// "this creature" names nothing on the battlefield and CR 701.3b leaves the
/// Equipment on the Bears; the control change still happens.
#[test]
fn thieving_skydiver_murdered_in_response_leaves_the_equipment_on_its_host() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    let mut runner = scenario.build();
    // Board setup before the first action, as in the sibling rows: the
    // opponent's Bonesplitter starts on its Bears.
    attach_to(runner.state_mut(), bonesplitter, bears);

    let drive = drive_kicked_trigger(
        &mut runner,
        skydiver,
        bonesplitter,
        Departure::MurderedInResponse { murder },
    );

    assert!(
        drive.trigger_on_stack_when_murder_cast,
        "P1 cast Murder in response to the enters trigger"
    );
    let state = runner.state();
    assert_eq!(state.objects[&skydiver].zone, Zone::Graveyard);
    assert_eq!(state.objects[&murder].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&bonesplitter].controller, P0,
        "the control change still happens"
    );
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(bears)),
        "with Skydiver gone, Bonesplitter stays on the Bears"
    );
    assert!(state.objects[&skydiver].attachments.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
    assert_eq!(state.phase, Phase::PreCombatMain);
}

fn decode_save(fixture: &[u8]) -> PersistedGameState {
    serde_json::from_reader(flate2::read::GzDecoder::new(fixture))
        .expect("decode the released save")
}

/// The board exactly as the released writer saved it (no rehydration).
fn released_board(fixture: &[u8]) -> GameState {
    let PersistedGameState::Trusted(envelope) = decode_save(fixture) else {
        panic!("the released writer emits a trusted envelope");
    };
    envelope.as_ref().clone().into_game_state()
}

/// The public restore path a host with a card database takes (server-core's
/// `session::from_persisted`, the wasm restore): prepare, rehydrate printed
/// faces from the card database, then finalize. `into_game_state()` alone
/// (Immediate, no card database) keeps the released face, on which the
/// released `min: 0` is consistent; only the rehydrated face carries the
/// printed `MinimumX`.
fn restore_with_card_db(fixture: &[u8]) -> Result<GameState, PersistedRestoreError> {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    decode_save(fixture)
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
}

fn skydiver_in(state: &GameState) -> ObjectId {
    let mut ids = state
        .objects
        .iter()
        .filter(|(_, object)| object.name == "Thieving Skydiver")
        .map(|(id, _)| *id);
    let id = ids.next().expect("the save holds Thieving Skydiver");
    assert!(ids.next().is_none(), "one Thieving Skydiver");
    id
}

fn open_x_prompt(state: &GameState) -> (u32, u32) {
    match &state.waiting_for {
        WaitingFor::ChooseXValue {
            player, min, max, ..
        } => {
            assert_eq!(*player, P0);
            (*min, *max)
        }
        other => panic!("expected the X prompt, got {other:?}"),
    }
}

/// F3. CR 601.2b + CR 107.3a: a v0.147.1 save parked at Skydiver's kicked X
/// prompt (three Islands) stores `min: 0`. Restored through the card-DB path,
/// the rehydrated face's "X can't be 0." raises the prompt to `min: 1`: X = 0 is
/// refused and X = 1 completes the cast. Before the fix the stored `min: 0`
/// survived and the `ChooseX` reducer accepted X = 0.
#[test]
fn released_v0_147_1_kicked_skydiver_x_prompt_restores_with_its_floor() {
    // Reach: the released shape.
    let released = released_board(RELEASED_THREE_ISLANDS_X_PROMPT);
    assert_eq!(open_x_prompt(&released), (0, 1));
    assert!(released.objects[&skydiver_in(&released)]
        .casting_restrictions
        .is_empty());

    let restored = restore_with_card_db(RELEASED_THREE_ISLANDS_X_PROMPT)
        .expect("a legal X remains: the save restores");
    let skydiver = skydiver_in(&restored);
    assert_eq!(open_x_prompt(&restored), (1, 1));
    assert!(restored.objects[&skydiver]
        .casting_restrictions
        .contains(&CastingRestriction::MinimumX { value: 1 }));

    let mut runner = GameRunner::from_state(restored);
    assert!(
        runner.act(GameAction::ChooseX { value: 0 }).is_err(),
        "X = 0 must be refused after restore"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { .. }
    ));
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&skydiver].zone, Zone::Stack);
    assert_eq!(state.objects[&skydiver].cost_x_paid, Some(1));
    let islands: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == "Island")
        .collect();
    assert_eq!(islands.len(), 3);
    assert!(
        islands.iter().all(|id| state.objects[id].tapped),
        "{{1}}{{U}} + X = 1 taps all three Islands"
    );
}

/// F3. CR 601.2b + CR 107.3a: a v0.147.1 save parked at the kicked X prompt
/// with two Islands stores `min: 0, max: 0`. The printed floor (1) exceeds the
/// saved maximum, so no legal X remains: the restore is refused with the typed
/// error. Paired positive: the three-Island save restores.
#[test]
fn released_v0_147_1_kicked_skydiver_x_prompt_without_a_legal_x_is_refused() {
    let released = released_board(RELEASED_TWO_ISLANDS_X_PROMPT);
    assert_eq!(open_x_prompt(&released), (0, 0));

    let error = restore_with_card_db(RELEASED_TWO_ISLANDS_X_PROMPT)
        .expect_err("no legal X: the restore is refused");
    assert!(
        matches!(error, PersistedRestoreError::LegacyXAnnouncementBelowFloor),
        "unexpected error: {error:?}"
    );
    assert!(error
        .to_string()
        .starts_with("RESTORE_INCOMPATIBLE_X_ANNOUNCEMENT:"));
}

/// F3 sibling. CR 601.2b + CR 107.3a: a v0.147.1 save in which X = 0 was
/// already announced (the released reader accepted it) and the cast waits at
/// the mana payment step. The announcement is below the rehydrated printed
/// floor and cannot be continued from a legal state: the restore is refused
/// with the same typed error.
#[test]
fn released_v0_147_1_kicked_skydiver_announced_x_zero_is_refused() {
    let released = released_board(RELEASED_ANNOUNCED_X_ZERO);
    assert!(
        matches!(released.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "reach: parked at the mana payment step, got {:?}",
        released.waiting_for
    );
    assert_eq!(
        released
            .pending_cast
            .as_ref()
            .expect("the payment step carries the pending cast")
            .ability
            .chosen_x,
        Some(0)
    );
    assert!(released.objects[&skydiver_in(&released)]
        .casting_restrictions
        .is_empty());

    let error = restore_with_card_db(RELEASED_ANNOUNCED_X_ZERO)
        .expect_err("X = 0 was announced below the floor: the restore is refused");
    assert!(
        matches!(error, PersistedRestoreError::LegacyXAnnouncementBelowFloor),
        "unexpected error: {error:?}"
    );
    assert!(error
        .to_string()
        .starts_with("RESTORE_INCOMPATIBLE_X_ANNOUNCEMENT:"));
}

/// Asserts the open prompt is P0's kicker choice with one cost and no X
/// announced.
fn open_kicker_choice(state: &GameState) {
    match &state.waiting_for {
        WaitingFor::OptionalCostChoice {
            player,
            cost: AdditionalCost::Kicker { costs, .. },
            pending_cast,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(costs.len(), 1, "one live kicker cost is offered");
            assert_eq!(pending_cast.ability.chosen_x, None, "no X announced yet");
        }
        other => panic!("expected the kicker choice, got {other:?}"),
    }
}

/// F1 (round 2). CR 601.2h + CR 107.3a: a v0.147.1 save taken at Skydiver's
/// kicker choice with two untapped Islands. The released writer priced the
/// unannounced X at 0 and offered the kicker; with the rehydrated "X can't be
/// 0." even the minimum X (1) is unpayable, so the live authority would not offer
/// it. The restore is refused with the typed error. Before the fix the save
/// restored with Pay offered, and choosing it failed with "Minimum legal X value
/// 1 exceeds maximum payable X value 0".
#[test]
fn released_v0_147_1_skydiver_kicker_choice_without_a_payable_x_is_refused() {
    let released = released_board(RELEASED_TWO_ISLANDS_KICKER_CHOICE);
    open_kicker_choice(&released);
    assert!(released.objects[&skydiver_in(&released)]
        .casting_restrictions
        .is_empty());
    assert_eq!(
        released
            .battlefield
            .iter()
            .filter(|id| released.objects[id].name == "Island" && !released.objects[id].tapped)
            .count(),
        2,
        "reach: exactly two untapped Islands"
    );

    let error = restore_with_card_db(RELEASED_TWO_ISLANDS_KICKER_CHOICE)
        .expect_err("the offered kicker is unpayable: the restore is refused");
    assert!(
        matches!(error, PersistedRestoreError::LegacyXAnnouncementBelowFloor),
        "unexpected error: {error:?}"
    );
    assert!(error
        .to_string()
        .starts_with("RESTORE_INCOMPATIBLE_X_ANNOUNCEMENT:"));
}

/// F1 (round 2), paired positive. CR 601.2b + CR 107.3a: the same save with
/// three Islands. X = 1 is payable, so the restored kicker choice stands:
/// declaring the kicker opens the X prompt at `min: 1`, and X = 1 completes the
/// cast with all three Islands tapped.
#[test]
fn released_v0_147_1_skydiver_kicker_choice_with_a_payable_x_restores() {
    let released = released_board(RELEASED_THREE_ISLANDS_KICKER_CHOICE);
    open_kicker_choice(&released);
    assert!(released.objects[&skydiver_in(&released)]
        .casting_restrictions
        .is_empty());

    let restored = restore_with_card_db(RELEASED_THREE_ISLANDS_KICKER_CHOICE)
        .expect("X = 1 is payable: the save restores");
    open_kicker_choice(&restored);
    let skydiver = skydiver_in(&restored);
    assert!(restored.objects[&skydiver]
        .casting_restrictions
        .contains(&CastingRestriction::MinimumX { value: 1 }));

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 declares the kicker");
    assert_eq!(x_bounds(&runner), (1, 1));
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&skydiver].zone, Zone::Stack);
    assert_eq!(state.objects[&skydiver].cost_x_paid, Some(1));
    assert!(
        state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Island")
            .all(|id| state.objects[id].tapped),
        "{{1}}{{U}} + X = 1 taps all three Islands"
    );
}
