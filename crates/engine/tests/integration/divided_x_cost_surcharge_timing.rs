//! Rolling Thunder — the cost paid must count what the targets add to it on the
//! {X}+distribute casting route.
//!
//! X is announced before targets for a spell that divides X (CR 601.2b, gated by
//! `ability_utils::ability_distribution_pool_needs_chosen_x`), and the division is
//! committed through `WaitingFor::DistributeAmong`. That handler once finalized the cast
//! with the cost locked in at `ChooseXValue` time, before the targets were known, so a
//! target-dependent increase (CR 601.2f, computed by
//! `casting::apply_target_dependent_cost_modifiers`) was never paid. It now goes through
//! `casting_costs::finish_pending_cast_cost_or_pay`, the same post-target-selection cost
//! authority every other casting route uses.
//!
//! Verbatim Oracle text (Scryfall). Fireball asks for no division: see
//! `even_split_damage`.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones;
use engine::types::ability::{CardPlayMode, CastingPermission, ManaSpendPermission, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, CastingPermissionIndex, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};
use engine::types::{Duration, PlayerId};

const ROLLING_THUNDER: &str =
    "Rolling Thunder deals X damage divided as you choose among any number of targets.";
const BOREAL_ELEMENTAL: &str =
    "Flying\nSpells your opponents cast that target this creature cost {2} more to cast.";

/// {X}{R}{R}
fn rolling_thunder_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
        generic: 0,
    }
}

fn red_pool(amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

fn blue_pool(amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
        .collect()
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.mana_pool.total())
        .unwrap_or(0)
}

/// Three opposing creatures, the last of them a Boreal Elemental, and a red mana pool of
/// `pool` mana.
fn rolling_thunder_scenario(pool: usize) -> (GameRunner, ObjectId, CardId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creatures = vec![
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario
            .add_creature_from_oracle(P1, "Boreal Elemental", 3, 4, BOREAL_ELEMENTAL)
            .id(),
    ];

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Rolling Thunder", false, ROLLING_THUNDER)
        .with_mana_cost(rolling_thunder_cost())
        .id();
    let card_id = CardId(spell.0);

    scenario.with_mana_pool(P0, red_pool(pool));

    (scenario.build(), spell, card_id, creatures)
}

fn cast_rolling_thunder(runner: &mut GameRunner, spell: ObjectId, card_id: CardId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Rolling Thunder cast announcement should be accepted");
}

/// CR 601.2b: X is announced before targets for a distribute-among spell.
fn drive_choose_x(runner: &mut GameRunner, x: u32) {
    match runner.state().waiting_for.clone() {
        WaitingFor::ChooseXValue { .. } => {
            runner
                .act(GameAction::ChooseX { value: x })
                .expect("ChooseX should succeed");
        }
        WaitingFor::TargetSelection { .. } => {
            panic!("X must be announced before targets for Rolling Thunder's distribute route");
        }
        other => panic!("expected ChooseXValue immediately after CastSpell, got {other:?}"),
    }
}

/// CR 601.2c: choose the given targets slot-by-slot (mirrors the production
/// client), then finish any remaining optional "any number of targets" slots.
fn drive_targets(runner: &mut GameRunner, targets: &[ObjectId]) {
    for &t in targets {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "expected TargetSelection while choosing targets, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(t)),
            })
            .expect("ChooseTarget should succeed");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("finishing optional target slots should succeed");
    }
}

/// Reach `WaitingFor::DistributeAmong` for `x` damage over the chosen targets,
/// asserting the buggy seam is actually driven, and return `(total, targets)`.
fn drive_to_distribute(
    runner: &mut GameRunner,
    spell: ObjectId,
    card_id: CardId,
    x: u32,
    targets: &[ObjectId],
) -> (u32, Vec<TargetRef>) {
    cast_rolling_thunder(runner, spell, card_id);
    drive_choose_x(runner, x);
    drive_targets(runner, targets);

    match runner.state().waiting_for.clone() {
        WaitingFor::DistributeAmong { total, targets, .. } => (total, targets),
        other => panic!("expected DistributeAmong after target selection, got {other:?}"),
    }
}

/// Split `total` as evenly as the submitted targets allow (each ≥ 1). For the
/// X-divisible-by-count cases used here this is the rounded-even split; the
/// engine's `DistributeAmong` validator only requires sum == total and each ≥ 1.
fn even_distribution(total: u32, targets: &[TargetRef]) -> Vec<(TargetRef, u32)> {
    let n = targets.len() as u32;
    assert!(
        n > 0 && total.is_multiple_of(n),
        "test uses evenly divisible X"
    );
    let share = total / n;
    targets.iter().map(|t| (t.clone(), share)).collect()
}

/// CR 601.2f: on the {X}+distribute route the final paid cost includes what the targets
/// add. Same X, same starting pool, same number of targets: only the Boreal Elemental
/// raises the cost.
#[test]
fn a_divided_x_spell_pays_the_increase_its_targets_add() {
    const POOL: usize = 20;
    const X: u32 = 2;
    let spent = |chosen: std::ops::Range<usize>| {
        let (mut runner, spell, card_id, creatures) = rolling_thunder_scenario(POOL);
        let (total, targets) =
            drive_to_distribute(&mut runner, spell, card_id, X, &creatures[chosen]);
        assert_eq!(total, X, "damage pool equals announced X");
        assert_eq!(targets.len(), 2, "two-target reach guard");
        runner
            .act(GameAction::DistributeAmong {
                distribution: even_distribution(total, &targets),
            })
            .expect("distribution + payment should succeed");
        POOL - pool_total(&runner, P0)
    };
    assert_eq!(spent(0..2), 4, "{{2}}{{R}}{{R}}");
    assert_eq!(
        spent(1..3),
        6,
        "{{2}}{{R}}{{R}} and Boreal Elemental's {{2}}"
    );
}

/// Rollback wrapper: when the recomputed (correctly higher) cost is unpayable,
/// the handler must leave a clean, retryable state — `pending_cast` restored and
/// `waiting_for` unchanged — rather than dropping `pending_cast` while
/// `waiting_for` still reports `DistributeAmong` (CR 601.2h).
#[test]
fn a_divided_x_spell_unpayable_recomputed_cost_rolls_back_cleanly() {
    // Fund EXACTLY {2}{R}{R}. Choosing Boreal Elemental raises the real cost to 6,
    // which this pool cannot afford.
    const X: u32 = 2;
    let (mut runner, spell, card_id, creatures) = rolling_thunder_scenario(4);
    let (total, targets) = drive_to_distribute(&mut runner, spell, card_id, X, &creatures[1..]);
    assert_eq!(targets.len(), 2, "two-target reach guard");
    assert_eq!(
        pool_total(&runner, P0),
        4,
        "pool funded for the cost without the increase only"
    );

    // Snapshot the exact pre-failure state (reach guard: pending_cast is Some).
    let pre_pending = runner.state().pending_cast.clone();
    let pre_waiting = runner.state().waiting_for.clone();
    assert!(
        pre_pending.is_some(),
        "reach guard: a pending cast must exist before the failing distribution"
    );

    // The action boundary is transactional: the failed choice must restore the
    // exact pre-action pending cast, including the absence of a distribution.
    let distribution = even_distribution(total, &targets);

    let result = runner.act(GameAction::DistributeAmong { distribution });

    // (a) the unpayable recomputed cost is rejected.
    assert!(
        result.is_err(),
        "recomputed 6-mana cost must be unpayable from a 4-mana pool (CR 601.2h)"
    );
    // (b) Full structural restore of the pre-action pending cast — not just
    // `is_some()`: catches a retry state leaked from the rejected action.
    assert_eq!(
        runner.state().pending_cast,
        pre_pending,
        "pending_cast must be restored exactly to its pre-action state"
    );
    // (c) waiting_for is unchanged — a clean, retryable/cancellable DistributeAmong
    // state, not a corrupted stale one.
    assert_eq!(
        runner.state().waiting_for,
        pre_waiting,
        "waiting_for must still be the same DistributeAmong after the failed payment"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DistributeAmong { .. }
        ),
        "state must remain at DistributeAmong for a clean retry/cancel"
    );
}

/// CR 601.2a + CR 609.4b: the exact exile permission elected at announcement
/// survives the ChooseX -> target selection -> distribution pause. The first
/// sibling is deliberately ineligible during announcement and made eligible
/// before resumption; losing the index would make legacy first-match lookup
/// select that sibling and drop the elected permission's AnyColor concession.
#[test]
fn distribution_resume_preserves_elected_exile_permission() {
    const X: u32 = 2;
    let (mut runner, spell, card_id, creatures) = rolling_thunder_scenario(4);
    zones::move_to_zone(runner.state_mut(), spell, Zone::Exile, &mut Vec::new());
    runner.state_mut().players[0].mana_pool =
        engine::types::mana::ManaPool::from_units(blue_pool(4));
    runner
        .state_mut()
        .objects
        .get_mut(&spell)
        .unwrap()
        .casting_permissions = vec![
        CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: engine::types::ability::PlayFromExileProvenance::Impulse,
            duration: Duration::Permanent,
            granted_to: P1,
            mode: CardPlayMode::Play,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            invalidation: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            play_window: None,
        },
        CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: engine::types::ability::PlayFromExileProvenance::Impulse,
            duration: Duration::Permanent,
            granted_to: P0,
            mode: CardPlayMode::Play,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            invalidation: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: Some(ManaSpendPermission::AnyColor),
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            play_window: None,
        },
    ];

    let (total, targets) = drive_to_distribute(&mut runner, spell, card_id, X, &creatures[..1]);
    assert_eq!(total, X);
    assert_eq!(
        runner
            .state()
            .pending_cast
            .as_ref()
            .and_then(|pending| pending.casting_permission_index),
        Some(CastingPermissionIndex(1)),
        "the second permission must remain elected across X and target pauses"
    );

    let CastingPermission::PlayFromExile { granted_to, .. } = &mut runner
        .state_mut()
        .objects
        .get_mut(&spell)
        .unwrap()
        .casting_permissions[0]
    else {
        panic!("hostile sibling must be a PlayFromExile permission");
    };
    *granted_to = P0;

    runner
        .act(GameAction::DistributeAmong {
            distribution: even_distribution(total, &targets),
        })
        .expect("resume must retain the elected AnyColor permission");
    assert!(runner.state().stack.iter().any(|entry| entry.id == spell));
    assert_eq!(
        pool_total(&runner, P0),
        0,
        "blue mana must pay {{2}}{{R}}{{R}}"
    );
}
