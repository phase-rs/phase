//! Issue #11802 (https://github.com/phase-rs/phase/issues/11802): Timestream
//! Navigator's activated ability could never be activated.
//!
//! > Ascend (If you control ten or more permanents, you get the city's blessing
//! > for the rest of the game.)
//! > {2}{U}{U}, {T}, Put this creature on the bottom of its owner's library:
//! > Take an extra turn after this one. Activate only if you have the city's
//! > blessing.
//!
//! The cost parses as `Composite[Mana{2}{U}{U}, Tap, EffectCost{
//! PutAtLibraryPosition{SelfRef, Fixed 1, Bottom}}]`, and the activation
//! payment authority refused that effect cost through its catch-all arm, so the
//! ability was never offered and an `ActivateAbility` was rejected.
//!
//! The same cost text with an explicit origin, Daniels, Temporal Agent:
//!
//! > When Daniels enters, return target creature card from your graveyard to
//! > your hand.
//! > {2}, Put this card from your graveyard on the bottom of your library: You
//! > gain 2 life.
//!
//! The effect AST has no slot for the "from your graveyard" origin, so that
//! cost is parsed as a strict failure: making the Navigator's cost payable must
//! not make Daniels's ability activatable from the battlefield.
//!
//! The Navigator rows use `add_real_card` + `rehydrate_game_from_card_db`, so
//! they read the deployed card-data parse; the Daniels row builds the card from
//! its verbatim Oracle text so it reads the live parser. The city's blessing is
//! reached through production: nine more permanents and a state-based-action
//! check (CR 702.131b).

use std::collections::HashMap;

use engine::ai_support::{activation_block_reasons, legal_actions};
use engine::game::rehydrate_game_from_card_db;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityBlockEntry, AbilityBlockKind, AbilityCost, AbilityDefinition, AbilityKind, Effect,
    EffectScope, QuantityExpr, TapStateChange, TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const NAVIGATOR: &str = "Timestream Navigator";
const DANIELS_NAME: &str = "Daniels, Temporal Agent";
// Verbatim Oracle text (MTGJSON AtomicCards / Scryfall).
const DANIELS: &str = "When Daniels enters, return target creature card from your graveyard to your hand.\n{2}, Put this card from your graveyard on the bottom of your library: You gain 2 life.";

fn mana(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|&ty| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        .collect()
}

/// {C}{C}{U}{U}: exactly the Navigator's {2}{U}{U}.
fn navigator_mana() -> Vec<ManaUnit> {
    mana(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Blue,
        ManaType::Blue,
    ])
}

struct Board {
    runner: GameRunner,
    nav: ObjectId,
    daniels: Option<ObjectId>,
    crackleburr: Option<ObjectId>,
}

#[derive(Default)]
struct BoardSpec {
    /// The Navigator's owner; its controller is always P0.
    owner: Option<PlayerId>,
    /// P0's permanents besides the Navigator (vanilla creatures, no mana
    /// abilities, so the pool is P0's only mana source).
    fillers: usize,
    mana: Vec<ManaUnit>,
    tapped: bool,
    with_daniels: bool,
    with_crackleburr: bool,
}

fn build(spec: BoardSpec) -> Option<Board> {
    let db = shared_card_db()?;
    let owner = spec.owner.unwrap_or(P0);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, spec.mana);
    scenario.with_library_top(P0, &["Sentinel P0"]);
    scenario.with_library_top(P1, &["Sentinel P1"]);
    let nav = scenario.add_real_card(owner, NAVIGATOR, Zone::Battlefield, db);
    for i in 0..spec.fillers {
        scenario.add_creature(P0, &format!("Filler {i}"), 1, 1);
    }
    let daniels = spec.with_daniels.then(|| {
        scenario
            .add_creature_from_oracle(P0, DANIELS_NAME, 3, 3, DANIELS)
            .id()
    });
    let crackleburr = spec.with_crackleburr.then(|| {
        scenario
            .add_creature(P0, "Crackleburr", 2, 2)
            .with_ability_definition(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )
                .cost(AbilityCost::EffectCost {
                    effect: Box::new(Effect::SetTapState {
                        target: TargetFilter::Any,
                        scope: EffectScope::Single,
                        state: TapStateChange::Untap,
                    }),
                }),
            )
            .id()
    });
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let obj = runner
            .state_mut()
            .objects
            .get_mut(&nav)
            .expect("Navigator exists");
        // `CardBuilder::controlled_by` semantics: the battlefield object is
        // controlled by P0 whoever owns it.
        obj.base_controller = Some(P0);
        obj.controller = P0;
        obj.tapped = spec.tapped;
    }
    let mut events = Vec::new();
    // CR 702.131b: ascend's blessing is granted by the state check.
    check_state_based_actions(runner.state_mut(), &mut events);
    Some(Board {
        runner,
        nav,
        daniels,
        crackleburr,
    })
}

fn blessed(runner: &GameRunner) -> bool {
    runner.state().city_blessing.contains(&P0)
}

fn offered(runner: &GameRunner, id: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == id && *ability_index == index
        )
    })
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<String> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .map(|id| runner.state().objects[id].name.clone())
        .collect()
}

fn read_out(
    map: &HashMap<ObjectId, Vec<AbilityBlockEntry>>,
    id: ObjectId,
) -> Vec<(usize, AbilityBlockKind)> {
    map.get(&id)
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .map(|e| (e.ability_index, e.reason.kind))
        .collect()
}

fn activate(runner: &mut GameRunner, nav: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: nav,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the blessed Navigator's activation is accepted");
}

fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    assert!(runner.state().stack.is_empty(), "the ability resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution completed back to priority; got {:?}",
        runner.state().waiting_for
    );
}

/// V1-V4: blessed, with mana: offered; paying taps the Navigator and puts it on
/// the bottom of its owner's library; resolution grants the extra turn; the
/// blessing persists at nine permanents.
#[test]
fn blessed_navigator_activates_bottoms_itself_and_grants_extra_turn() {
    let Some(Board {
        mut runner, nav, ..
    }) = build(BoardSpec {
        fillers: 9,
        mana: navigator_mana(),
        ..Default::default()
    })
    else {
        return;
    };
    assert!(blessed(&runner), "reach: ten permanents grant the blessing");
    assert_eq!(runner.state().players[0].mana_pool.total(), 4);

    // V1 — CR 602.2 + CR 118.3: the ability is offered.
    assert!(
        offered(&runner, nav, 0),
        "the blessed Navigator with {{2}}{{U}}{{U}} is offered"
    );

    let library_before = library(&runner, P0);
    activate(&mut runner, nav);

    // V2 — CR 118.1 + CR 601.2h + CR 400.3: the cost moved the Navigator to the
    // bottom of its owner's library before resolution.
    assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");
    assert_eq!(runner.state().objects[&nav].zone, Zone::Library);
    assert!(!runner.state().battlefield.contains(&nav));
    let library_after = library(&runner, P0);
    assert_eq!(library_after.len(), library_before.len() + 1);
    assert_eq!(
        library_after.last().map(String::as_str),
        Some(NAVIGATOR),
        "the Navigator is the bottom card"
    );
    assert_eq!(
        library_after.first().map(String::as_str),
        Some("Sentinel P0"),
        "the top card is unchanged, so the move was to the bottom"
    );

    // V3 — CR 500.7 + CR 602.2a: the controller takes an extra turn after this one.
    resolve_stack(&mut runner);
    let active = runner.state().active_player;
    let extra = &runner.state().extra_turns;
    assert_eq!(extra.len(), 1, "exactly one extra turn; got {extra:?}");
    assert_eq!(extra[0].player, P0);
    assert_eq!(extra[0].anchor, active);
    assert!(extra.iter().all(|turn| turn.player != P1));

    // V4 — CR 702.131b (ruling: the blessing is kept for the rest of the game).
    assert!(blessed(&runner), "the blessing persists");
    let controlled = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[*id].controller == P0)
        .count();
    assert_eq!(controlled, 9, "the Navigator left; nine permanents remain");
}

/// V5a: without the blessing (nine permanents), the restriction refuses.
#[test]
fn navigator_not_offered_without_blessing() {
    let Some(Board { runner, nav, .. }) = build(BoardSpec {
        fillers: 8,
        mana: navigator_mana(),
        ..Default::default()
    }) else {
        return;
    };
    assert!(!blessed(&runner), "nine permanents grant no blessing");
    assert!(!offered(&runner, nav, 0));
}

/// V5b: CR 118.3, a tapped Navigator cannot pay its {T}.
#[test]
fn tapped_navigator_not_offered() {
    let Some(Board { runner, nav, .. }) = build(BoardSpec {
        fillers: 9,
        mana: navigator_mana(),
        tapped: true,
        ..Default::default()
    }) else {
        return;
    };
    assert!(blessed(&runner), "reach: blessing granted");
    assert!(!offered(&runner, nav, 0));
}

/// V5c + V12: CR 601.2h + CR 118.3, with only {U}{U} the Navigator is not
/// offered but is read out as a resource shortfall, while a structurally
/// refused effect cost on the same board is not.
#[test]
fn navigator_short_on_mana_is_read_out_not_offered() {
    let Some(Board {
        runner,
        nav,
        crackleburr,
        ..
    }) = build(BoardSpec {
        fillers: 9,
        mana: mana(&[ManaType::Blue, ManaType::Blue]),
        with_crackleburr: true,
        ..Default::default()
    })
    else {
        return;
    };
    assert!(blessed(&runner), "reach: blessing granted");
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    // V5c
    assert!(!offered(&runner, nav, 0));
    // V12
    let map = activation_block_reasons(runner.state());
    assert!(
        read_out(&map, nav).contains(&(0, AbilityBlockKind::CostNotPayableNow)),
        "the blessed Navigator short on mana is read out; got {:?}",
        read_out(&map, nav)
    );
    let crackleburr = crackleburr.expect("control built");
    assert!(
        !read_out(&map, crackleburr).iter().any(|(i, _)| *i == 0),
        "the structurally refused effect cost is not read out"
    );
}

/// V6: CR 400.3 + CR 602.2a, owner P1 and controller P0. The cost goes to the
/// owner's library; the extra turn goes to the activating controller.
#[test]
fn stolen_navigator_goes_to_owners_library_and_controller_takes_turn() {
    let Some(Board {
        mut runner, nav, ..
    }) = build(BoardSpec {
        owner: Some(P1),
        fillers: 9,
        mana: navigator_mana(),
        ..Default::default()
    })
    else {
        return;
    };
    assert_eq!(runner.state().objects[&nav].owner, P1);
    assert!(blessed(&runner), "reach: P0 controls the ascend permanent");
    assert!(offered(&runner, nav, 0), "offered to the controller");

    let p0_before = library(&runner, P0).len();
    let p1_before = library(&runner, P1).len();
    activate(&mut runner, nav);
    assert_eq!(
        library(&runner, P0).len(),
        p0_before,
        "not the controller's library"
    );
    let p1_after = library(&runner, P1);
    assert_eq!(p1_after.len(), p1_before + 1);
    assert_eq!(p1_after.last().map(String::as_str), Some(NAVIGATOR));

    resolve_stack(&mut runner);
    let extra = &runner.state().extra_turns;
    assert_eq!(extra.len(), 1, "exactly one extra turn; got {extra:?}");
    assert_eq!(extra[0].player, P0, "the controller takes the extra turn");
}

/// V10: CR 113.6 + CR 118.3, Daniels's graveyard-origin cost is not payable
/// from the battlefield, beside a Navigator that is offered.
#[test]
fn daniels_graveyard_cost_not_offered_from_battlefield() {
    let mut pool = navigator_mana();
    pool.extend(mana(&[ManaType::Colorless, ManaType::Colorless]));
    let Some(Board {
        runner,
        nav,
        daniels,
        ..
    }) = build(BoardSpec {
        fillers: 9,
        mana: pool,
        with_daniels: true,
        ..Default::default()
    })
    else {
        return;
    };
    let daniels = daniels.expect("Daniels built");
    assert!(blessed(&runner), "reach: blessing granted");
    assert!(
        offered(&runner, nav, 0),
        "paired positive: the Navigator is offered"
    );

    let activated: Vec<_> = runner.state().objects[&daniels]
        .abilities
        .iter()
        .filter(|a| a.kind == AbilityKind::Activated)
        .collect();
    assert_eq!(activated.len(), 1, "Daniels carries one activated ability");
    let Some(AbilityCost::Composite { costs }) = &activated[0].cost else {
        panic!("Daniels's cost is a composite: {:?}", activated[0].cost);
    };
    assert!(
        costs
            .iter()
            .any(|c| matches!(c, AbilityCost::Unimplemented { .. })),
        "reach: the explicit-origin leg is a strict failure; got {costs:?}"
    );

    assert!(
        !legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, .. } if *source_id == daniels
        )),
        "Daniels's graveyard-origin ability is not offered from the battlefield"
    );
}
