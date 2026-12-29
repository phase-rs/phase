//! Issue #1524 — Serpent's Soul-Jar must exile Elves that die and allow
//! casting creature spells from among cards exiled with it.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{CastFromZoneDriver, Duration, Effect, LingeringCastBudget};
use engine::types::actions::{DebugAction, GameAction};
use engine::types::game_state::{ExileLinkKind, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// Verbatim Oracle (matches the `serpent's soul-jar` card-data row): the
// stated "Until end of turn" duration is load-bearing — it selects the
// lingering driver, so the activation writes a silent standing grant instead
// of opening a during-resolution offer. An earlier revision of this fixture
// misquoted the text as "Once each turn, you may cast ..." (no duration),
// which parses to a DuringResolution driver and IS offered during
// resolution under the plan-r8 migration; that shape is a different,
// unprinted card, not Soul-Jar.
const SOUL_JAR_ORACLE: &str = "\
Whenever an Elf you control dies, exile it.\n\
{T}, Pay 2 life: Until end of turn, you may cast a creature spell from among cards exiled with this artifact.";

#[test]
fn issue_1524_soul_jar_exiles_elf_and_offers_cast_from_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let jar = scenario
        .add_creature(P0, "Serpent's Soul-Jar", 0, 0)
        .as_artifact()
        .from_oracle_text(SOUL_JAR_ORACLE)
        .id();

    let elf = scenario
        .add_creature(P0, "Llanowar Elves", 1, 1)
        .with_subtypes(vec!["Elf"])
        .id();

    let mut runner = scenario.build();
    runner.state_mut().debug_mode = true;

    let jar_ability = &runner.state().objects[&jar].abilities[0];
    assert!(
        matches!(jar_ability.effect.as_ref(), Effect::CastFromZone { .. }),
        "activated ability must parse as CastFromZone, got {:?}",
        jar_ability.effect
    );
    // CR 611.2a + CR 608.2g: the stated duration and the lingering driver it
    // selects are what keep the merged during-resolution gate closed (it
    // requires `duration.is_none()` and a DuringResolution driver), so the
    // activation below finishes silently with a standing grant.
    let Effect::CastFromZone {
        duration, driver, ..
    } = jar_ability.effect.as_ref()
    else {
        unreachable!("guarded by the CastFromZone assertion above");
    };
    assert_eq!(
        *duration,
        Some(Duration::UntilEndOfTurn),
        "Soul-Jar's stated duration must survive parsing"
    );
    assert!(
        matches!(
            driver,
            CastFromZoneDriver::LingeringPermission {
                budget: LingeringCastBudget::SharedSingleCast
            }
        ),
        "the stated duration must select the lingering driver, got {driver:?}"
    );
    assert!(
        runner.state().objects[&jar]
            .base_static_definitions
            .is_empty()
            && runner.state().objects[&jar].static_definitions.is_empty(),
        "Soul-Jar's activated permission must not also parse as a static permission"
    );

    runner
        .act(GameAction::Debug(DebugAction::Sacrifice { object_id: elf }))
        .expect("sacrificing the Elf should succeed");

    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&elf].zone,
        Zone::Exile,
        "the dying Elf must be exiled, not left in the graveyard"
    );

    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == elf
                && link.source_id == jar
                && matches!(link.kind, ExileLinkKind::TrackedBySource)
        }),
        "exile link must connect the Elf to the Soul-Jar"
    );

    runner
        .act(GameAction::ActivateAbility {
            source_id: jar,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Soul-Jar activated ability should succeed");

    runner.advance_until_stack_empty();

    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accepting optional cast from exile must succeed");
        runner.advance_until_stack_empty();
    }

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "activation should finish at priority, got {:?}",
        runner.state().waiting_for
    );

    let legal = legal_actions(runner.state());
    assert!(
        legal.iter().any(|a| matches!(
            a,
            GameAction::CastSpell { object_id, .. } if *object_id == elf
        )),
        "the exiled Elf creature card must be castable from exile; legal_actions={legal:?}"
    );
}
