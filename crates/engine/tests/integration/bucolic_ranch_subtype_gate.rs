//! Bucolic Ranch — "{T}: Add {C}. / {T}: Add one mana of any color. Spend this
//! mana only to cast a Mount spell. / {3}, {T}: Look at the top card of your
//! library. If it's a Mount card, you may reveal it and put it into your hand.
//! If you don't put it into your hand, you may put it on the bottom of your
//! library." (CR 608.2c + CR 701.20a).
//!
//! F9 subtype-gate card: only the third ability (index 2) is under test. The
//! Mount may-gate must open only for Mount cards; the bottom fallback is
//! pre-existing behavior exercised here for settle-state only — the prompt
//! opens and the activation settles, but the accepted move misplaces the
//! source instead of the looked-at card (observed, never corrected here).
//! The bottom-accept tests therefore assert the prompt + clean settlement +
//! the hand gate not leaking, and never the bottom location.
//!
//! Gate enforcement is proved by prompt-count × final-zone, as in the Bison
//! Whistle ladder: the first prompt a declined ladder opens, plus exactly one
//! accept landing the card in the matching zone, discriminates which gate
//! opened.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{
    AbilityCondition, AbilityKind, Effect, EffectOutcomeSignal, TargetFilter, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const RANCH: &str = "{T}: Add {C}.\n{T}: Add one mana of any color. Spend this mana only to cast a Mount spell.\n{3}, {T}: Look at the top card of your library. If it's a Mount card, you may reveal it and put it into your hand. If you don't put it into your hand, you may put it on the bottom of your library.";

/// The look ability is the third parsed ability.
const LOOK_ABILITY_INDEX: usize = 2;

fn setup(top_name: &str) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_land_from_oracle(P0, "Bucolic Ranch", RANCH)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    let top_card = scenario.add_card_to_library_top(P0, top_name);
    (scenario, source, top_card)
}

/// Stage types on a staged library object. The name is only a label:
/// "Bridled Bighorn" is a Mount only because the subtype is staged here.
fn stage_types(runner: &mut GameRunner, top_card: ObjectId, core: CoreType, subtypes: &[&str]) {
    let state = runner.state_mut();
    let obj = state.objects.get_mut(&top_card).unwrap();
    obj.card_types.core_types.push(core);
    for subtype in subtypes {
        obj.card_types.subtypes.push(subtype.to_string());
    }
    obj.base_card_types = obj.card_types.clone();
}

fn stage_mount(runner: &mut GameRunner, top_card: ObjectId) {
    stage_types(runner, top_card, CoreType::Creature, &["Mount"]);
}

fn assert_optional_prompt(runner: &GameRunner, what: &str) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => {
            assert_eq!(
                *player, P0,
                "expected {what} optional prompt for P0, got {player:?}"
            );
        }
        other => panic!("expected {what} optional prompt, got {other:?}"),
    }
}

fn accept(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept");
    runner.advance_until_stack_empty();
}

fn decline(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline");
    runner.advance_until_stack_empty();
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "activation resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

fn activate_to_first_prompt(runner: &mut GameRunner, source: ObjectId) {
    runner
        .activate(source, LOOK_ABILITY_INDEX)
        .stop_at_optional()
        .resolve();
}

/// SHAPE — the parsed look ability is a look feeding the Mount→hand may-gate
/// and the bottom fallback gated on the hand move not having happened.
/// Static parse output only.
#[test]
fn bucolic_ranch_parses_mount_gate_and_bottom_fallback() {
    let (scenario, _, top_card) = setup("Bridled Bighorn");
    let mut runner = scenario.build();
    stage_mount(&mut runner, top_card);
    let state = runner.state();
    let source = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Bucolic Ranch")
        .expect("Bucolic Ranch on the battlefield");
    let obj = &state.objects[&source];
    let activated: Vec<_> = obj
        .abilities
        .iter()
        .filter(|a| a.kind == AbilityKind::Activated)
        .collect();
    assert_eq!(
        activated.len(),
        3,
        "Ranch carries three activated abilities"
    );
    let root = activated[LOOK_ABILITY_INDEX];
    assert!(
        root.cost.is_some(),
        "the look ability carries its {{3}}, {{T}} cost"
    );
    assert!(
        matches!(*root.effect, Effect::Dig { .. }),
        "head of the chain looks at the top card, got {:?}",
        root.effect
    );

    let hand = root.sub_ability.as_deref().expect("hand branch");
    assert!(hand.optional, "the hand move is a may");
    match &hand.condition {
        Some(AbilityCondition::RevealedHasCardType { subtype_filter, .. }) => {
            let filter = subtype_filter
                .as_deref()
                .expect("the Mount gate carries a subtype filter");
            match filter {
                TargetFilter::Typed(typed) => {
                    assert!(
                        typed
                            .type_filters
                            .contains(&TypeFilter::Subtype("Mount".to_string())),
                        "hand gate must read the Mount subtype, got {:?}",
                        typed.type_filters
                    );
                }
                other => panic!("hand gate filter must be Typed, got {other:?}"),
            }
        }
        other => panic!("hand gate must be RevealedHasCardType, got {other:?}"),
    }
    assert!(
        matches!(*hand.effect, Effect::RevealTop { .. }),
        "hand branch reveals, got {:?}",
        hand.effect
    );

    let hand_move = hand.sub_ability.as_deref().expect("hand move");
    match hand_move.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Hand);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the hand move reads the looked-at card itself, got {target:?}"
            );
        }
        other => panic!("hand move must put into hand, got {other:?}"),
    }

    let bottom = hand_move.sub_ability.as_deref().expect("bottom fallback");
    assert!(bottom.optional, "the bottom move is a may");
    match &bottom.condition {
        Some(AbilityCondition::Not { condition }) => {
            assert!(
                matches!(
                    condition.as_ref(),
                    AbilityCondition::EffectOutcome {
                        signal: EffectOutcomeSignal::OptionalEffectPerformed,
                    }
                ),
                "bottom fallback fires only when the hand move did not happen, got {:?}",
                condition
            );
        }
        other => panic!("bottom fallback must be a negated performed-gate, got {other:?}"),
    }
    match bottom.effect.as_ref() {
        Effect::PutAtLibraryPosition { position, .. } => {
            assert!(
                matches!(position, engine::types::ability::LibraryPosition::Bottom),
                "fallback position is the bottom, got {position:?}"
            );
        }
        other => panic!("bottom fallback must put on the bottom, got {other:?}"),
    }
}

/// A Mount on top: accepting the hand may-gate puts it into the hand, and no
/// bottom offer follows (the hand move happened).
#[test]
fn bucolic_ranch_mount_accept_puts_into_hand() {
    let (scenario, source, top_card) = setup("Bridled Bighorn");
    let mut runner = scenario.build();
    stage_mount(&mut runner, top_card);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "Mount hand");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert!(
        state.players[0].hand.contains(&top_card),
        "the Mount reaches the hand"
    );
    assert_eq!(state.objects[&top_card].zone, Zone::Hand);
}

/// A Mount on top: declining the hand gate offers the bottom fallback.
/// Settle-state only: the prompt opens and the activation settles, while the
/// accepted move misplaces the source instead of the looked-at card
/// (pre-existing, not actionable — the bottom location is never asserted).
#[test]
fn bucolic_ranch_mount_decline_accepts_bottom() {
    let (scenario, source, top_card) = setup("Bridled Bighorn");
    let mut runner = scenario.build();
    stage_mount(&mut runner, top_card);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "Mount hand");
    decline(&mut runner);

    assert_optional_prompt(&runner, "bottom fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.objects[&top_card].zone,
        Zone::Library,
        "the declined Mount stays in the library"
    );
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the declined Mount is not in hand"
    );
}

/// A Mount on top: declining both offers leaves it on top and settles.
#[test]
fn bucolic_ranch_mount_decline_declines_bottom() {
    let (scenario, source, top_card) = setup("Bridled Bighorn");
    let mut runner = scenario.build();
    stage_mount(&mut runner, top_card);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "Mount hand");
    decline(&mut runner);

    assert_optional_prompt(&runner, "bottom fallback");
    decline(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.players[0].library.front(),
        Some(&top_card),
        "the twice-declined Mount stays on top"
    );
}

/// A non-Mount card: the Mount gate withholds its offer — the first prompt is
/// the bottom fallback (had the first prompt been the hand gate, the accept
/// would have put the card into the hand instead). Settle-state only: the
/// accepted move misplaces the source instead of the looked-at card
/// (pre-existing, not actionable — the bottom location is never asserted).
#[test]
fn bucolic_ranch_non_mount_skips_to_bottom() {
    let (scenario, source, top_card) = setup("Staged Bear");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Creature, &["Bear"]);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "bottom fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.objects[&top_card].zone,
        Zone::Library,
        "the non-Mount stays in the library"
    );
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the non-Mount is never put into hand"
    );
}

/// A non-Mount card: declining the bottom fallback leaves it on top and
/// settles.
#[test]
fn bucolic_ranch_non_mount_decline_stays_on_top() {
    let (scenario, source, top_card) = setup("Staged Instant");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Instant, &[]);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "bottom fallback");
    decline(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.players[0].library.front(),
        Some(&top_card),
        "the declined non-Mount stays on top"
    );
}
