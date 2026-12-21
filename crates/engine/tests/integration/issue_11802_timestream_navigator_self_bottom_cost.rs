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
//!
//! The review-response rows also use, verbatim (MTGJSON AtomicCards
//! 5.3.0+20261109):
//!
//! Cackling Counterpart:
//! > Create a token that's a copy of target creature you control.
//! > Flashback {5}{U}{U} (You may cast this card from your graveyard for its
//! > flashback cost. Then exile it.)
//!
//! Sakashima of a Thousand Faces:
//! > You may have Sakashima enter as a copy of another creature you control,
//! > except it has Sakashima's other abilities.
//! > The "legend rule" doesn't apply to permanents you control.
//! > Partner (You can have two commanders if both have partner.)
//!
//! Crackleburr:
//! > {U/R}{U/R}, {T}, Tap two untapped red creatures you control: This creature
//! > deals 3 damage to any target.
//! > {U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return
//! > target creature to its owner's hand. ({Q} is the untap symbol.)
//!
//! `RELEASED_DANIELS_COST` is Daniels's activated cost exactly as the released
//! card export wrote it: `abilities[0].cost` of `daniels, temporal agent` in
//! https://data.phase-rs.dev/card-data-5b386a8560494747.json (sha256
//! `5b386a856049474718671c906e5336c16957b71212554ef18ee1c8787e61022e`).
//!
//! Row map: F1-R1, a restored released Cackling Counterpart copy of Daniels;
//! F1-C1, released card data loaded by the current binary; F2-A / F2-D, a
//! Sakashima commander copying the Navigator accepts / declines the CR 903.9b
//! command-zone replacement on the cost's library move.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;

use engine::ai_support::{activation_block_reasons, legal_actions};
use engine::database::card_db::CardDatabase;
use engine::game::casting::activated_ability_definitions;
use engine::game::merge::MergeSide;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{
    rehydrate_game_from_card_db, rehydrate_game_from_card_db_with_finalization,
    CardDbRehydrationFinalization,
};
use engine::types::ability::{
    AbilityBlockEntry, AbilityBlockKind, AbilityCost, AbilityDefinition, AbilityKind,
    ControllerRef, Effect, FilterProp, TapCreaturesRequirement, TapStateChange, TargetFilter,
    TargetRef, TypeFilter,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, CastingVariant, GameState, PersistedGameState,
    PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const NAVIGATOR: &str = "Timestream Navigator";
const DANIELS_NAME: &str = "Daniels, Temporal Agent";
const COUNTERPART: &str = "Cackling Counterpart";
const SAKASHIMA: &str = "Sakashima of a Thousand Faces";
// Verbatim Oracle text (MTGJSON AtomicCards / Scryfall).
const DANIELS: &str = "When Daniels enters, return target creature card from your graveyard to your hand.\n{2}, Put this card from your graveyard on the bottom of your library: You gain 2 life.";
/// Daniels's activated line, as an ability definition's `description` carries it.
const DANIELS_ACTIVATED_LINE: &str =
    "{2}, Put this card from your graveyard on the bottom of your library: You gain 2 life.";
/// Verbatim from the released card export named in the module doc.
const RELEASED_DANIELS_COST: &str = r#"{"type": "Composite", "costs": [{"type": "Mana", "cost": {"type": "Cost", "shards": [], "generic": 2}}, {"type": "EffectCost", "effect": {"type": "PutAtLibraryPosition", "target": {"type": "SelfRef"}, "count": {"type": "Fixed", "value": 1}, "position": {"type": "Bottom"}}}]}"#;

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
    /// The object `BoardSpec::extra` selected, if any.
    extra: Option<ObjectId>,
}

/// The one extra P0 battlefield card a board carries besides the Navigator.
enum ExtraCard {
    /// Daniels built from its verbatim Oracle text (the live parser).
    DanielsFromOracle,
    /// Daniels from the board's card database (`add_real_card`).
    DanielsFromCardData,
    /// Crackleburr from the board's card database.
    Crackleburr,
}

#[derive(Default)]
struct BoardSpec {
    /// The Navigator's owner; its controller is always P0.
    owner: Option<PlayerId>,
    /// P0's permanents besides the Navigator (vanilla creatures, no mana
    /// abilities, so the pool is P0's only mana source).
    fillers: usize,
    mana: Vec<ManaUnit>,
    /// The Navigator's rotation; `None` leaves it as created (untapped).
    rotation: Option<TapStateChange>,
    extra: Option<ExtraCard>,
}

fn build(spec: BoardSpec) -> Option<Board> {
    shared_card_db().map(|db| build_on(spec, db))
}

fn build_on(spec: BoardSpec, db: &CardDatabase) -> Board {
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
    let extra = spec.extra.map(|extra| match extra {
        ExtraCard::DanielsFromOracle => scenario
            .add_creature_from_oracle(P0, DANIELS_NAME, 3, 3, DANIELS)
            .id(),
        ExtraCard::DanielsFromCardData => {
            scenario.add_real_card(P0, DANIELS_NAME, Zone::Battlefield, db)
        }
        ExtraCard::Crackleburr => scenario.add_real_card(P0, "Crackleburr", Zone::Battlefield, db),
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
        if let Some(change) = spec.rotation {
            obj.tapped = match change {
                TapStateChange::Tap => true,
                TapStateChange::Untap => false,
            };
        }
    }
    let mut events = Vec::new();
    // CR 702.131b: ascend's blessing is granted by the state check.
    check_state_based_actions(runner.state_mut(), &mut events);
    Board { runner, nav, extra }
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

fn activate(runner: &mut GameRunner, nav: ObjectId) -> ActionResult {
    runner
        .act(GameAction::ActivateAbility {
            source_id: nav,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the blessed Navigator's activation is accepted")
}

fn tapped_events(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == id),
        )
        .count()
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
    let result = activate(&mut runner, nav);

    // V2 (F4) — CR 107.5: the live payment tapped the Navigator, once.
    assert_eq!(
        tapped_events(&result.events, nav),
        1,
        "the activation taps the Navigator; got {:?}",
        result.events
    );
    // CR 601.2h: the player paid the total cost; the pool held exactly
    // {C}{C}{U}{U}, so the full {2}{U}{U} was debited.
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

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
        rotation: Some(TapStateChange::Tap),
        ..Default::default()
    }) else {
        return;
    };
    assert!(blessed(&runner), "reach: blessing granted");
    assert!(!offered(&runner, nav, 0));
}

/// V5c + V12: CR 601.2h + CR 118.3, with only {U}{U} the Navigator is not
/// offered but is read out as a resource shortfall, and Crackleburr's typed
/// Untap cost is likewise read out as a resource shortfall (its {Q} source is
/// untapped and no tapped blue creatures exist), not asserted absent as a
/// structural refusal.
#[test]
fn navigator_short_on_mana_is_read_out_not_offered() {
    let Some(Board {
        runner,
        nav,
        extra: crackleburr,
    }) = build(BoardSpec {
        fillers: 9,
        mana: mana(&[ManaType::Blue, ManaType::Blue]),
        extra: Some(ExtraCard::Crackleburr),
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
    // Crackleburr's {Q} ability (ability index 1), verbatim Oracle text:
    // "{U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return
    // target creature to its owner's hand."
    // CR 107.6 + CR 701.26b: the control is real only while slot 1 exists
    // with its typed legs: the {Q} untap symbol and the TapCreatures
    // { direction: Untap, Count(2), blue creature you control } leg (the old
    // EffectCost{SetTapState} misparse is gone).
    let definitions = activated_ability_definitions(runner.state(), crackleburr);
    let (_, control) = definitions
        .iter()
        .find(|(index, _)| *index == 1)
        .expect("Crackleburr's {Q} ability is activated slot 1");
    assert_eq!(control.kind, AbilityKind::Activated);
    let Some(AbilityCost::Composite { costs }) = &control.cost else {
        panic!(
            "the {{Q}} ability's cost is a composite: {:?}",
            control.cost
        );
    };
    assert!(
        costs.iter().any(|leg| matches!(leg, AbilityCost::Untap)),
        "the {{Q}} leg is present; got {costs:?}"
    );
    assert!(
        costs.iter().any(|leg| matches!(
            leg,
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::Count { count: 2 },
                filter: TargetFilter::Typed(typed),
                direction: TapStateChange::Untap,
            } if typed.type_filters.contains(&TypeFilter::Creature)
                && typed.controller == Some(ControllerRef::You)
                && typed.properties.contains(&FilterProp::HasColor {
                    color: engine::types::mana::ManaColor::Blue,
                })
        )),
        "the typed Untap two tapped blue creatures cost leg is present; got {costs:?}"
    );
    let crackleburr_read_out = read_out(&map, crackleburr);
    assert!(
        crackleburr_read_out.contains(&(1, AbilityBlockKind::CostNotPayableNow)),
        "reach guard: Crackleburr's typed Untap cost is read out as a resource \
         shortfall on this board (untapped {{Q}} source, no tapped blue creatures); got \
         {crackleburr_read_out:?}"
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
        extra: daniels,
    }) = build(BoardSpec {
        fillers: 9,
        mana: pool,
        extra: Some(ExtraCard::DanielsFromOracle),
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

// ---------------------------------------------------------------------------
// F1: the released origin-dropped Daniels cost, through a restore (F1-R1) and
// through a card-data load (F1-C1).
// ---------------------------------------------------------------------------

/// Re-encode `value` as the released writer did: every JSON object that has a
/// `cost` key and whose `description` is Daniels's activated line gets
/// `RELEASED_DANIELS_COST`. Returns the number of objects rewritten.
fn encode_as_released_writer(value: &mut serde_json::Value) -> usize {
    let released: serde_json::Value =
        serde_json::from_str(RELEASED_DANIELS_COST).expect("the released cost is JSON");
    splice_released_cost(value, &released)
}

fn splice_released_cost(value: &mut serde_json::Value, released: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(fields) => {
            let is_daniels_line = fields.contains_key("cost")
                && fields
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    == Some(DANIELS_ACTIVATED_LINE);
            if is_daniels_line {
                fields.insert("cost".to_string(), released.clone());
            }
            usize::from(is_daniels_line)
                + fields
                    .values_mut()
                    .map(|field| splice_released_cost(field, released))
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|item| splice_released_cost(item, released))
            .sum(),
        _ => 0,
    }
}

/// The two steps of `engine-wasm`'s `serialize_trusted_game_state`.
fn save(state: &mut GameState) -> serde_json::Value {
    state.capture_rng_word_pos();
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("state serializes")
}

/// The production restore sequence of `engine-wasm`
/// (`decode_and_rehydrate_restored_game_state`) and server-core: persisted
/// decode, admission, then card-database rehydration before publication.
fn restore(value: serde_json::Value, db: &CardDatabase) -> GameState {
    serde_json::from_value::<PersistedGameState>(value)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("restored state is publishable")
}

/// A card database loaded by `CardDatabase::from_json_str` (the loader behind
/// the server's `from_export`, WASM `load_card_database` and the AI subsets)
/// from an export of the Navigator and Daniels whose Daniels record carries
/// the released cost. Returns the database and the splice count.
fn released_card_data_db(shared: &CardDatabase) -> (CardDatabase, usize) {
    let names: BTreeSet<String> = [NAVIGATOR, DANIELS_NAME]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut export: serde_json::Value =
        serde_json::from_str(&shared.export_subset_json(&names)).expect("the subset is JSON");
    let spliced = encode_as_released_writer(&mut export);
    let db =
        CardDatabase::from_json_str(&export.to_string()).expect("released-writer card data loads");
    (db, spliced)
}

/// The activated definitions of `id` whose description is Daniels's line.
fn daniels_activations(runner: &GameRunner, id: ObjectId) -> Vec<(usize, AbilityDefinition)> {
    activated_ability_definitions(runner.state(), id)
        .into_iter()
        .filter(|(_, definition)| definition.description.as_deref() == Some(DANIELS_ACTIVATED_LINE))
        .collect()
}

fn any_activation_offered(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, .. } if *source_id == id
        )
    })
}

fn add_mana(runner: &mut GameRunner, units: &[ManaType]) {
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for unit in mana(units) {
        pool.add(unit);
    }
}

fn has_unimplemented_leg(cost: &Option<AbilityCost>) -> bool {
    matches!(
        cost,
        Some(AbilityCost::Composite { costs })
            if costs.iter().any(|leg| matches!(leg, AbilityCost::Unimplemented { .. }))
    )
}

/// F1-R1 — CR 113.6m + CR 707.2 + CR 111.1: Cackling Counterpart copies
/// Daniels; the legend rule (CR 704.5j) keeps the token; the position is saved
/// and re-encoded as the released writer wrote Daniels's cost; a production
/// restore leaves the token's graveyard-origin activation neither offered nor
/// accepted from the battlefield (CR 602.2).
#[test]
fn restored_released_counterpart_copy_of_daniels_is_not_activatable_from_battlefield() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Colorless, ManaType::Blue, ManaType::Blue]),
    );
    scenario.with_library_top(P0, &["Sentinel P0"]);
    scenario.with_library_top(P1, &["Sentinel P1"]);
    let nav = scenario.add_real_card(P0, NAVIGATOR, Zone::Battlefield, db);
    for i in 0..8 {
        scenario.add_creature(P0, &format!("Filler {i}"), 1, 1);
    }
    let daniels = scenario.add_real_card(P0, DANIELS_NAME, Zone::Battlefield, db);
    let counterpart = scenario.add_real_card(P0, COUNTERPART, Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.cast(counterpart).target_object(daniels).resolve();
    let is_daniels_token = |runner: &GameRunner, id: ObjectId| {
        let object = &runner.state().objects[&id];
        object.is_token && object.name == DANIELS_NAME
    };
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            // CR 704.5j: keep the token.
            WaitingFor::ChooseLegend { candidates, .. } => {
                let keep = candidates
                    .iter()
                    .copied()
                    .find(|id| is_daniels_token(&runner, *id))
                    .expect("the Daniels token is a legend-rule candidate");
                runner
                    .act(GameAction::ChooseLegend { keep })
                    .expect("keep the token");
            }
            // The token's "enters" trigger (Cackling Counterpart ruling).
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("the trigger takes a target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt while resolving the copy: {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "the copy resolved back to an empty-stack priority; got {:?}",
        runner.state().waiting_for
    );
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| is_daniels_token(&runner, *id))
        .expect("the Daniels token is on the battlefield");

    let mut saved = save(runner.state_mut());
    let spliced = encode_as_released_writer(&mut saved);
    assert!(
        spliced >= 1,
        "reach: the save carries Daniels's activated definition"
    );
    let mut runner = GameRunner::from_state(restore(saved, db));
    add_mana(
        &mut runner,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );

    // Reach guards: the restored token, with exactly Daniels's one activated
    // ability, on a blessed board where the Navigator is offered.
    {
        let object = &runner.state().objects[&token];
        assert!(object.is_token, "reach: the restored object is the token");
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.controller, P0);
        let activated: Vec<_> = object
            .abilities
            .iter()
            .filter(|ability| ability.kind == AbilityKind::Activated)
            .collect();
        assert_eq!(activated.len(), 1, "the token has one activated ability");
        assert_eq!(
            activated[0].description.as_deref(),
            Some(DANIELS_ACTIVATED_LINE)
        );
    }
    assert!(blessed(&runner), "reach: the blessing survives the restore");
    assert!(
        offered(&runner, nav, 0),
        "paired positive: the restored Navigator is offered with {{2}} available"
    );
    let definitions = daniels_activations(&runner, token);
    assert_eq!(definitions.len(), 1, "reach: one Daniels activation slot");
    let (index, definition) = definitions[0].clone();

    // (1) CR 113.6m + CR 602.2: not offered from the battlefield.
    assert!(
        !any_activation_offered(&runner, token),
        "the restored token's graveyard-origin ability is not offered from the battlefield"
    );
    // (2) Not accepted either, and nothing moved.
    let life_before = runner.state().players[0].life;
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: token,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "the activation is rejected"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&token].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].life, life_before);
    // (3) The restored definition carries the current parse.
    assert!(
        has_unimplemented_leg(&definition.cost),
        "the decoded cost is the current strict-failure parse; got {:?}",
        definition.cost
    );
}

/// F1-C1 — CR 113.6m + CR 118.3 + CR 602.2: card data written by the released
/// exporter and loaded by the current binary (a `card-data.json` kept on a
/// server's data volume) gives Daniels no battlefield activation; no save is
/// involved. The Navigator from the same database, whose cost leg is
/// byte-identical to the released Daniels leg, is still offered.
#[test]
fn released_card_data_daniels_is_not_activatable_from_battlefield() {
    let Some(shared) = shared_card_db() else {
        return;
    };
    let (legacy_db, spliced) = released_card_data_db(shared);
    assert_eq!(
        spliced, 1,
        "reach: the loaded card data carried the released Daniels cost"
    );
    let Board {
        mut runner,
        nav,
        extra,
    } = build_on(
        BoardSpec {
            fillers: 9,
            mana: mana(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
            ]),
            extra: Some(ExtraCard::DanielsFromCardData),
            ..Default::default()
        },
        &legacy_db,
    );
    let daniels = extra.expect("Daniels built");

    {
        let object = &runner.state().objects[&daniels];
        assert_eq!(object.zone, Zone::Battlefield);
        assert!(!object.tapped);
        assert_eq!(object.controller, P0);
        assert_eq!(
            object
                .abilities
                .iter()
                .filter(|ability| ability.kind == AbilityKind::Activated)
                .count(),
            1,
            "reach: Daniels has one activated ability"
        );
    }
    assert!(blessed(&runner), "reach: blessing granted");
    assert!(
        offered(&runner, nav, 0),
        "paired positive and over-repair hostile: the Navigator from the same card data is offered"
    );
    let definitions = daniels_activations(&runner, daniels);
    assert_eq!(definitions.len(), 1, "reach: one Daniels activation slot");
    let (index, definition) = definitions[0].clone();

    // (1)
    assert!(
        !any_activation_offered(&runner, daniels),
        "Daniels from released card data is not offered from the battlefield"
    );
    // (2)
    let life_before = runner.state().players[0].life;
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: daniels,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "the activation is rejected"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&daniels].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].life, life_before);
    assert_eq!(runner.state().players[0].mana_pool.total(), 6);
    // (3) The loaded cost is the current parse, read live from the shared face.
    let current = shared
        .get_face_by_name(DANIELS_NAME)
        .and_then(|face| {
            face.abilities
                .iter()
                .find(|ability| ability.kind == AbilityKind::Activated)
        })
        .and_then(|ability| ability.cost.clone());
    assert!(has_unimplemented_leg(&current), "reach: the current parse");
    assert_eq!(definition.cost, current);
}

// ---------------------------------------------------------------------------
// F2: a Sakashima of a Thousand Faces commander copying the Navigator pays the
// cost through the CR 903.9b command-zone replacement.
// ---------------------------------------------------------------------------

fn sakashima_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("parser fixture must contain Sakashima of a Thousand Faces")
    })
}

/// A two-player command-zone game in which Sakashima, P0's commander, was
/// cast from the command zone in P0's postcombat main as a copy of Timestream
/// Navigator, and play has passed to P0's next precombat main with the
/// blessing and {2}{U}{U} available. Returns the runner, Sakashima and the
/// copy's Navigator ability index.
fn sakashima_copy_board() -> Option<(GameRunner, ObjectId, usize)> {
    let navigator_db = shared_card_db()?;
    let sakashima_db = sakashima_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
        ]),
    );
    scenario.with_library_top(P0, &["Sentinel P0", "Sentinel P0 2", "Sentinel P0 3"]);
    scenario.with_library_top(P1, &["Sentinel P1", "Sentinel P1 2", "Sentinel P1 3"]);
    let nav = scenario.add_real_card(P0, NAVIGATOR, Zone::Battlefield, navigator_db);
    for i in 0..8 {
        scenario.add_creature(P0, &format!("Filler {i}"), 1, 1);
    }
    let sakashima = scenario.add_real_card(P0, SAKASHIMA, Zone::Hand, sakashima_db);
    scenario.with_commander(sakashima);
    let mut runner = scenario.build();
    runner.state_mut().format_config.command_zone = true;
    rehydrate_game_from_card_db(runner.state_mut(), navigator_db);
    rehydrate_game_from_card_db(runner.state_mut(), sakashima_db);

    let card_id = runner.state().objects[&sakashima].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: sakashima,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Sakashima from the command zone");
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            // CR 707.5: Sakashima enters as a copy.
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("accept the enter-as-copy replacement");
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                assert!(valid_targets.contains(&nav), "the Navigator is copyable");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(nav)),
                    })
                    .expect("copy the Navigator");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt while casting Sakashima: {other:?}"),
        }
    }

    // CR 302.6: the copy is summoning-sick this turn; P0's combat is already
    // past. Pass to P0's next precombat main, before combat.
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    let state = runner.state();
    assert_eq!(state.active_player, P0, "reach: P0's next turn");
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach: P0 holds priority; got {:?}",
        state.waiting_for
    );
    let copy = &state.objects[&sakashima];
    assert_eq!(copy.zone, Zone::Battlefield, "reach: Sakashima entered");
    // CR 903.3: the commander designation is not a copiable value.
    assert!(copy.is_commander, "reach: the copy is still the commander");
    assert!(
        !state.objects[&nav].is_commander,
        "the original Navigator is not a commander"
    );
    assert_eq!(
        copy.name, NAVIGATOR,
        "reach: Sakashima copies the Navigator"
    );
    assert!(!copy.summoning_sick, "reach: the copy can activate");
    assert!(blessed(&runner), "reach: blessing granted");

    add_mana(
        &mut runner,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );
    let index = activated_ability_definitions(runner.state(), sakashima)
        .into_iter()
        .find(|(_, definition)| matches!(*definition.effect, Effect::ExtraTurn { .. }))
        .map(|(index, _)| index)
        .expect("the copy has the Navigator's activated ability");
    assert!(
        offered(&runner, sakashima, index),
        "reach: the copy's Navigator ability is offered"
    );
    Some((runner, sakashima, index))
}

/// Activates the copy's Navigator ability and asserts the CR 903.9b prompt,
/// with Sakashima still on the battlefield while it is parked.
fn activate_to_command_zone_prompt(
    runner: &mut GameRunner,
    sakashima: ObjectId,
    index: usize,
) -> ActionResult {
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: sakashima,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the commander copy's activation is accepted");
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &result.waiting_for
    else {
        panic!(
            "CR 903.9b: the cost's library move asks for the command-zone replacement; got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        !candidates.is_empty()
            && candidates
                .iter()
                .all(|candidate| candidate.source_id == sakashima),
        "the prompt is about Sakashima; got {candidates:?}"
    );
    assert_eq!(
        runner.state().objects[&sakashima].zone,
        Zone::Battlefield,
        "Sakashima stays on the battlefield while the prompt is parked"
    );
    result
}

/// CR 118.11 + CR 107.5 + CR 601.2h + CR 500.7: the modified cost was still
/// paid once, so the ability is on the stack exactly once and grants P0 one
/// extra turn.
fn assert_one_paid_activation_and_extra_turn(
    runner: &mut GameRunner,
    sakashima: ObjectId,
    results: &[&ActionResult],
) {
    let taps: usize = results
        .iter()
        .map(|result| tapped_events(&result.events, sakashima))
        .sum();
    assert_eq!(taps, 1, "the activation tapped Sakashima once");
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_eq!(runner.state().stack.len(), 1, "one activation on the stack");
    assert_eq!(runner.state().stack[0].source_id, sakashima);
    resolve_stack(runner);
    let extra = &runner.state().extra_turns;
    assert_eq!(extra.len(), 1, "exactly one extra turn; got {extra:?}");
    assert_eq!(extra[0].player, P0);
}

/// F2-A — CR 903.9b + CR 903.3 + CR 118.11: accepting the replacement puts the
/// commander into the command zone; the activation is still paid once and
/// grants one extra turn (CR 500.7).
#[test]
fn sakashima_commander_copy_of_navigator_accepts_command_zone_replacement() {
    let Some((mut runner, sakashima, index)) = sakashima_copy_board() else {
        return;
    };
    let activation = activate_to_command_zone_prompt(&mut runner, sakashima, index);
    let choice = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the command-zone replacement is valid");
    assert_eq!(runner.state().objects[&sakashima].zone, Zone::Command);
    assert_one_paid_activation_and_extra_turn(&mut runner, sakashima, &[&activation, &choice]);
}

/// F2-D — CR 903.9b + CR 400.3: declining the replacement puts the commander
/// on the bottom of its owner's library; the activation is paid once and
/// grants one extra turn (CR 500.7).
#[test]
fn sakashima_commander_copy_of_navigator_declines_to_library_bottom() {
    let Some((mut runner, sakashima, index)) = sakashima_copy_board() else {
        return;
    };
    let library_before = runner.state().players[0].library.clone();
    let activation = activate_to_command_zone_prompt(&mut runner, sakashima, index);
    let choice = runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("declining the command-zone replacement is valid");
    assert_eq!(runner.state().objects[&sakashima].zone, Zone::Library);
    let library_after = &runner.state().players[0].library;
    assert_eq!(library_after.len(), library_before.len() + 1);
    assert_eq!(
        library_after.last(),
        Some(&sakashima),
        "Sakashima is the bottom card"
    );
    assert_eq!(
        library_after.front(),
        library_before.front(),
        "the top card is unchanged, so the move was to the bottom"
    );
    assert_one_paid_activation_and_extra_turn(&mut runner, sakashima, &[&activation, &choice]);
}

// ---------------------------------------------------------------------------
// CR 730.3a: a merged permanent's library move splits into its components and
// asks the owner for their order. The parked activation must resume when that
// component delivery finishes, not stay parked behind the priority boundary.
// ---------------------------------------------------------------------------

/// CR 730.3a + CR 602.2 + CR 601.2h: mutate a Sea-Dasher Octopus under Timestream
/// Navigator, activate the merged permanent, and answer the component-order
/// prompt. The activation is still paid once and grants one extra turn; the
/// chosen order decides which component is the bottom card.
#[test]
fn merged_navigator_resumes_after_the_component_order_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // {1}{U} mutate plus {2}{U}{U} for the activation, all blue.
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue; 7]));
    scenario.with_library_top(P0, &["Sentinel"]);
    let nav = scenario.add_real_card(P0, NAVIGATOR, Zone::Battlefield, db);
    let changeling = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db);
    let octopus = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db);
    for i in 0..8 {
        scenario.add_creature(P0, &format!("Filler {i}"), 1, 1);
    }
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        for id in [nav, changeling] {
            let obj = runner.state_mut().objects.get_mut(&id).unwrap();
            obj.base_controller = Some(P0);
            obj.controller = P0;
            obj.tapped = false;
            obj.summoning_sick = false;
        }
    }
    // Scenario states start with an empty creature-type registry; the strip
    // ability needs one to know which subtypes belong to the Creature set.
    runner.state_mut().all_creature_types = ["Human", "Pirate", "Wizard", "Shapeshifter"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);
    assert!(blessed(&runner), "reach: ten permanents grant the blessing");

    // CR 702.140a: mutate's target must be non-Human. Amoeboid Changeling's
    // second ability strips every creature type until end of turn.
    let strip = activated_ability_definitions(runner.state(), changeling)
        .into_iter()
        .find(|(_, definition)| {
            definition
                .description
                .as_deref()
                .is_some_and(|text| text.contains("loses all creature types"))
        })
        .map(|(index, _)| index)
        .expect("Amoeboid Changeling's strip ability");
    let activation = runner
        .act(GameAction::ActivateAbility {
            source_id: changeling,
            ability_index: strip,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Changeling's ability is accepted");
    if matches!(activation.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(nav)),
            })
            .expect("target the Navigator");
    }
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(
        !runner.state().objects[&nav]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype.eq_ignore_ascii_case("Human")),
        "reach: the Navigator is a non-Human creature for the mutate target"
    );

    // Put the Octopus under the Navigator: the merged permanent is the Navigator
    // on top with the Octopus's abilities underneath (CR 702.140c).
    runner
        .cast(octopus)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(nav)
        .commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { player, merging_id, target_id }
                if player == P0 && merging_id == octopus && target_id == nav
        ),
        "reach: the mutate offers the merge-side choice; got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .expect("put the Octopus under the Navigator");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&nav].merged_components,
        [nav, octopus],
        "reach: the merged permanent is the Navigator on top, Octopus underneath"
    );
    assert!(blessed(&runner), "reach: the blessing survives the merge");

    let nav_index = activated_ability_definitions(runner.state(), nav)
        .into_iter()
        .find(|(_, definition)| matches!(*definition.effect, Effect::ExtraTurn { .. }))
        .map(|(index, _)| index)
        .expect("the merged permanent keeps the Navigator's ability");
    let activation = runner
        .act(GameAction::ActivateAbility {
            source_id: nav,
            ability_index: nav_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the merged Navigator's activation is accepted");
    let WaitingFor::DigRestSplitChoice {
        player,
        cards,
        scope,
        ..
    } = &activation.waiting_for
    else {
        panic!(
            "CR 730.3a: the split permanent offers the component order; got {:?}",
            activation.waiting_for
        );
    };
    assert_eq!(*player, P0);
    let _ = scope;
    let mut offered = cards.clone();
    offered.sort_unstable();
    let mut expected = vec![octopus, nav];
    expected.sort_unstable();
    assert_eq!(offered, expected, "both components are offered");

    // The submitted order is the new pile order; the last card is the bottom.
    runner
        .act(GameAction::SelectCards {
            cards: vec![octopus, nav],
        })
        .expect("submit the component order");

    // The fix: the activation resumes once the delivery finishes.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the activation resumes at priority; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().pending_cost_move_resume.is_none(),
        "no parked cost payment remains"
    );
    assert_eq!(runner.state().stack.len(), 1, "one activation on the stack");
    assert_eq!(runner.state().stack[0].source_id, nav);
    assert_eq!(
        tapped_events(&activation.events, nav),
        1,
        "the activation tapped the merged permanent once"
    );
    // {1}{U} for the mutate plus {2}{U}{U} for the activation, from seven blue.
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);

    resolve_stack(&mut runner);
    let extra = &runner.state().extra_turns;
    assert_eq!(extra.len(), 1, "exactly one extra turn; got {extra:?}");
    assert_eq!(extra[0].player, P0);
    let pile = library(&runner, P0);
    let tail: Vec<&str> = pile.iter().rev().take(2).map(String::as_str).collect();
    assert_eq!(
        tail,
        ["Timestream Navigator", "Sea-Dasher Octopus"],
        "both components are at the bottom in the submitted order"
    );
}
