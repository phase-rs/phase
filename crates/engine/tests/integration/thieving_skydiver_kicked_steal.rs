//! Thieving Skydiver — census row `"thieving skydiver"` (`wrong_object`),
//! clause "X can't be 0.".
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
//!   * `mind_grind_keeps_its_spell_floor` — the spell ability's own floor still
//!     reaches the announcement through the new authority.
//!   * `thieving_skydiver_kicked_without_mana_for_x_is_reversed` — no legal X:
//!     the cast is reversed (CR 733.1).
//!   * `activated_x_ignores_the_objects_spell_floor` — CR 602.2b + CR 107.3k:
//!     an activated ability's X is independent of the object's spell floor.
//!
//! Phase 2 of this change extends this module with the attach rows ("If that
//! artifact is an Equipment, attach it to this creature.").

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::CastingRestriction;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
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

/// Thieving Skydiver in P0's hand, built through the MTGJSON-keyword parser route
/// (the production card-data route), with `islands` Islands on the battlefield.
fn skydiver_with_islands(islands: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skydiver = scenario
        .add_creature_to_hand(P0, "Thieving Skydiver", 2, 1)
        .from_oracle_text_with_keywords(&["flying", "kicker"], THIEVING_SKYDIVER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    for _ in 0..islands {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    (scenario.build(), skydiver)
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
    let (mut runner, skydiver) = skydiver_with_islands(2);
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

/// CR 601.2b + CR 733.1: kicked, with no mana left for X, Skydiver has no legal
/// X (min 1 > max 0), so declaring the kicker can't be legally completed. The
/// engine reverses that action as a whole: no X prompt is offered, the caster is
/// still at the kicker choice, and declining it completes the cast unkicked.
#[test]
fn thieving_skydiver_kicked_without_mana_for_x_is_reversed() {
    let (mut runner, skydiver) = skydiver_with_islands(2);
    cast_to_kicker_choice(&mut runner, skydiver);
    let err = runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect_err("no legal X: the kicker declaration can't be completed");
    assert!(
        format!("{err:?}").contains("Minimum legal X value 1 exceeds maximum payable X value 0"),
        "unexpected error: {err:?}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the reversed declaration offers no X prompt and leaves the kicker choice open, got {:?}",
        runner.state().waiting_for
    );

    // Reach guard: the reversed state is live — declining completes the cast.
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("P0 declines the kicker");
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the unkicked cast completes, got {:?}",
        runner.state().waiting_for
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
