//! A mana ability's own mana cost that neither the pool nor auto-tap covers opens a payment
//! window (CR 605.3a + CR 117.1d + CR 601.2g via CR 602.2b), driven through `apply()` on
//! Grand Architect + Pili-Pala.
use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{play_trace_view, EntryKind};
use engine::types::ability::{AbilityCost, AbilityKind};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, GameState, LoopDetectionMode, ManaAbilityResume, ManaChoice, PayCostKind,
    WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn ability(state: &GameState, id: ObjectId, mana: bool) -> usize {
    state.objects[&id]
        .abilities
        .iter()
        .position(|a| a.kind == AbilityKind::Activated && is_mana_ability(a) == mana)
        .expect("the ability")
}

fn act(runner: &mut GameRunner, action: GameAction) {
    let shown = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"));
}

fn activate(runner: &mut GameRunner, source: ObjectId, mana: bool) {
    let ability_index = ability(runner.state(), source, mana);
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

fn pool_total(state: &GameState) -> usize {
    state.players[0].mana_pool.total()
}

struct Board {
    runner: GameRunner,
    architect: ObjectId,
    pili: ObjectId,
}

/// Grand Architect: "{U}: Target artifact creature becomes blue until end of turn." and "Tap an
/// untapped blue creature you control: Add {C}{C}. Spend this mana only to cast artifact spells
/// or activate abilities of artifacts." Pili-Pala: "{2}, {Q}: Add one mana of any color."
/// With `blue`, the Island pays Grand Architect's {U} to make Pili-Pala blue, leaving the pool
/// empty and Pili-Pala untapped.
fn board(blue: bool) -> Option<Board> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let pili = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut runner = scenario.build();
    if blue {
        activate(&mut runner, architect, false);
        while !runner.state().stack.is_empty() {
            act(&mut runner, GameAction::PassPriority);
        }
    }
    assert_eq!(
        pool_total(runner.state()),
        0,
        "reach: the pool starts empty"
    );
    assert!(
        !runner.state().objects[&pili].tapped,
        "reach: Pili-Pala untapped"
    );
    Some(Board {
        runner,
        architect,
        pili,
    })
}

fn open_window(board: &mut Board) {
    activate(&mut board.runner, board.pili, true);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { .. }
        ),
        "Pili-Pala's {{2}} opens its payment window: {:?}",
        board.runner.state().waiting_for
    );
}

fn architect_activation(board: &Board) -> GameAction {
    GameAction::ActivateAbility {
        source_id: board.architect,
        ability_index: ability(board.runner.state(), board.architect, true),
        payment_mode: CastPaymentMode::Auto,
    }
}

#[test]
fn grand_architect_pays_pili_pala_inside_its_payment_window() {
    let Some(mut board) = board(true) else { return };
    open_window(&mut board);
    let architect = architect_activation(&board);
    act(&mut board.runner, architect);
    // Grand Architect's cost taps Pili-Pala itself; the {Q} then untaps it (CR 601.2h).
    act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.pili],
        },
    );
    act(
        &mut board.runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        },
    );
    let state = board.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
    assert_eq!(
        pool_total(state),
        1,
        "the {{C}}{{C}} paid Pili-Pala's {{2}}"
    );
    assert!(
        !state.objects[&board.pili].tapped,
        "{{Q}} untapped Pili-Pala"
    );
}

#[test]
fn the_ai_drive_pays_pili_pala_from_its_window_candidates() {
    let Some(mut board) = board(true) else { return };
    open_window(&mut board);
    let architect = architect_activation(&board);
    assert!(
        legal_actions(board.runner.state()).contains(&architect),
        "the window offers Grand Architect's mana ability"
    );
    act(&mut board.runner, architect);
    let tap_pili = GameAction::SelectCards {
        cards: vec![board.pili],
    };
    for _ in 0..8 {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ) {
            break;
        }
        let legal = legal_actions(board.runner.state());
        let action = if matches!(board.runner.state().waiting_for, WaitingFor::PayCost { .. }) {
            assert!(
                legal.contains(&tap_pili),
                "the answer that taps Pili-Pala is offered"
            );
            tap_pili.clone()
        } else {
            legal
                .into_iter()
                .find(|action| !matches!(action, GameAction::CancelCast))
                .expect("an answer")
        };
        act(&mut board.runner, action);
    }
    let state = board.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(pool_total(state), 1, "Pili-Pala's mana was added");
}

#[test]
fn cancelling_the_window_withdraws_pili_palas_activation() {
    let Some(mut board) = board(true) else { return };
    open_window(&mut board);
    assert!(legal_actions(board.runner.state()).contains(&GameAction::CancelCast));
    act(&mut board.runner, GameAction::CancelCast);
    let state = board.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    assert_eq!(pool_total(state), 0);
    assert!(!state.objects[&board.pili].tapped);
    assert!(state.stack.is_empty());
}

#[test]
fn no_window_opens_without_a_mana_ability_that_could_pay() {
    // Pili-Pala is not blue and Grand Architect is tapped, so no untapped blue creature can pay
    // Grand Architect's cost; the Island alone cannot pay {2}.
    let Some(mut board) = board(false) else {
        return;
    };
    let (architect, pili) = (board.architect, board.pili);
    board
        .runner
        .state_mut()
        .objects
        .get_mut(&architect)
        .unwrap()
        .tapped = true;
    let ability_index = ability(board.runner.state(), pili, true);
    let refused = board.runner.act(GameAction::ActivateAbility {
        source_id: pili,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        refused.is_err(),
        "no window: {:?}",
        board.runner.state().waiting_for
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // Reach guard: with Grand Architect untapped it can tap itself, so the window opens.
    let Some(mut untapped) = self::board(false) else {
        return;
    };
    open_window(&mut untapped);
}

struct AltarBoard {
    runner: GameRunner,
    altar: ObjectId,
    bears: ObjectId,
    pili: ObjectId,
    island: ObjectId,
}

/// Phyrexian Altar: "Sacrifice a creature: Add one mana of any color." Pili-Pala is tapped and
/// the pool empty, so the Island alone cannot pay its {2} and the window opens.
fn altar_board() -> Option<AltarBoard> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let pili = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&pili).unwrap().tapped = true;
    activate(&mut runner, pili, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaAbilityManaPayment { .. }
    ));
    Some(AltarBoard {
        runner,
        altar,
        bears,
        pili,
        island,
    })
}

fn tap_island(board: &mut AltarBoard) {
    let action = legal_actions_full(board.runner.state())
        .2
        .get(&board.island)
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
                .cloned()
        })
        .expect("the window offers the Island");
    act(&mut board.runner, action);
}

fn sacrifice_bears_for_red(board: &mut AltarBoard) {
    activate(&mut board.runner, board.altar, true);
    act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.bears],
        },
    );
    act(
        &mut board.runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        },
    );
}

fn assert_pili_pala_paid(board: &mut AltarBoard) {
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "the {{2}} is paid and Pili-Pala asks its color: {:?}",
        board.runner.state().waiting_for
    );
    act(
        &mut board.runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        },
    );
    let state = board.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    assert_eq!(pool_total(state), 1);
    assert!(!state.objects[&board.pili].tapped);
    assert_eq!(state.objects[&board.bears].zone, Zone::Graveyard);
}

#[test]
fn a_sacrifice_mana_ability_completes_the_window_after_a_land() {
    let Some(mut board) = altar_board() else {
        return;
    };
    tap_island(&mut board);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { .. }
        ),
        "one mana of the {{2}}: the window reopens"
    );
    assert_eq!(pool_total(board.runner.state()), 1);
    sacrifice_bears_for_red(&mut board);
    assert_pili_pala_paid(&mut board);
}

#[test]
fn after_a_sacrifice_mana_ability_auto_tap_pays_the_rest() {
    let Some(mut board) = altar_board() else {
        return;
    };
    sacrifice_bears_for_red(&mut board);
    // CR 601.2g: the Island now covers the rest, so the re-entered activation auto-taps it.
    assert!(board.runner.state().objects[&board.island].tapped);
    assert_pili_pala_paid(&mut board);
}

/// What a human seat is shown: the interaction authority bound, the state filtered for the
/// viewer, and the projection derived from that copy.
fn viewer_projection(
    state: &GameState,
) -> (GameState, engine::types::interaction::ViewerInteraction) {
    use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
    use engine::types::interaction::InteractionSessionId;
    let mut bound = state.clone();
    bind_interaction_authority(&mut bound, InteractionSessionId("viewer".to_string()))
        .expect("the interaction authority binds");
    let filtered = engine::game::visibility::filter_state_for_viewer(&bound, P0);
    let view = derive_viewer_interaction(&bound, &filtered, P0);
    (filtered, view)
}

fn offers(view: &engine::types::interaction::ViewerInteraction, action: &GameAction) -> bool {
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionPresentationSurface,
    };
    let wanted = engine::game::interaction::interaction_action_id(action);
    view.opportunities
        .iter()
        .flat_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::ExactChoices { choices } => choices.iter(),
            InteractionOpportunityResponse::Schema { candidates, .. } => candidates.iter(),
        })
        .flat_map(|choice| choice.surfaces.iter())
        .any(|surface| {
            matches!(
                surface,
                InteractionPresentationSurface::Action { action_id: Some(id), .. } if *id == wanted
            )
        })
}

/// The mana ability of `id` whose cost is mana alone.
fn mana_costed(state: &GameState, id: ObjectId) -> GameAction {
    use engine::types::ability::AbilityCost;
    let ability_index = state.objects[&id]
        .abilities
        .iter()
        .position(|a| is_mana_ability(a) && matches!(a.cost, Some(AbilityCost::Mana { .. })))
        .expect("a mana ability with a mana cost");
    GameAction::ActivateAbility {
        source_id: id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The floating pip is journaled and verified in the game's own state, and the viewer's copy
/// holds neither the producer record nor the verification.
fn assert_the_viewers_copy_drops_the_pools_verification(state: &GameState, filtered: &GameState) {
    let pips: Vec<_> = state.players[0]
        .mana_pool
        .units()
        .map(|unit| unit.pip_id)
        .collect();
    assert!(!pips.is_empty(), "reach: mana floats");
    assert!(
        pips.iter()
            .all(|pip| state.resolved_rules_journal.has_produced_pip(*pip)),
        "reach: the game's journal produced the floating mana"
    );
    assert!(
        state.players[0].mana_pool.is_verified(),
        "the game's own pool stays verified"
    );
    assert!(
        pips.iter()
            .all(|pip| !filtered.resolved_rules_journal.has_produced_pip(*pip)),
        "reach: the viewer's copy carries no producer record"
    );
    assert!(
        !filtered.players[0].mana_pool.is_verified(),
        "a copy without the journal does not claim its pips are journaled"
    );
}

/// Gruul Signet: "{1}, {T}: Add {R}{G}." While Grizzly Bears is being paid for with a Forest's
/// {G} floating, the Signet's {1} is payable from the pool (CR 605.3a).
#[test]
fn a_viewer_is_offered_a_costed_mana_ability_while_mana_floats_in_a_spell_payment() {
    use engine::types::game_state::CastPaymentMode;
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let signet = scenario.add_real_card(P0, "Gruul Signet", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    let signet_ability = GameAction::ActivateAbility {
        source_id: signet,
        ability_index: ability(runner.state(), signet, true),
        payment_mode: CastPaymentMode::Auto,
    };

    // With the same {G} floating and no payment in progress the Signet is offered.
    let mut at_priority = GameRunner::from_state(runner.state().clone());
    activate(&mut at_priority, forest, true);
    assert_eq!(pool_total(at_priority.state()), 1, "reach: {{G}} floats");
    assert!(offers(
        &viewer_projection(at_priority.state()).1,
        &signet_ability
    ));

    let card_id = runner.state().objects[&bears].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    // With the pool empty the Forest can pay the Signet's {1}.
    assert!(offers(
        &viewer_projection(runner.state()).1,
        &signet_ability
    ));

    activate(&mut runner, forest, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let (filtered, view) = viewer_projection(runner.state());
    assert!(offers(&view, &signet_ability));
    assert_the_viewers_copy_drops_the_pools_verification(runner.state(), &filtered);
}

/// Skyshroud Elf: "{T}: Add {G}." and "{1}: Add {R} or {W}." In Pili-Pala's payment window with
/// the Island's {U} floating, the tapped Elf's {1} is payable from the pool (CR 605.3a).
#[test]
fn a_viewer_is_offered_a_costed_mana_ability_while_mana_floats_in_a_mana_abilitys_payment() {
    let Some(db) = shared_card_db() else { return };
    for with_elf in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
        let pili = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
        let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        let elf =
            with_elf.then(|| scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db));
        let mut runner = scenario.build();
        if let Some(elf) = elf {
            runner.state_mut().objects.get_mut(&elf).unwrap().tapped = true;
        }
        activate(&mut runner, pili, true);
        activate(&mut runner, island, true);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ManaAbilityManaPayment { .. }
            ),
            "reach: Pili-Pala's window stands: {:?}",
            runner.state().waiting_for
        );
        assert_eq!(pool_total(runner.state()), 1, "reach: {{U}} floats");
        let (filtered, view) = viewer_projection(runner.state());
        assert!(offers(&view, &GameAction::CancelCast));
        // Without the Elf no mana ability's cost is payable from the pool.
        let Some(elf) = elf else { continue };
        assert!(offers(&view, &mana_costed(runner.state(), elf)));
        assert_the_viewers_copy_drops_the_pools_verification(runner.state(), &filtered);
    }
}

/// The index of `id`'s mana ability whose cost `pick` accepts.
pub(crate) fn mana_ability_costing(
    state: &GameState,
    id: ObjectId,
    pick: impl Fn(&AbilityCost) -> bool,
) -> usize {
    state.objects[&id]
        .abilities
        .iter()
        .position(|a| is_mana_ability(a) && a.cost.as_ref().is_some_and(&pick))
        .expect("a mana ability with that cost")
}

/// The mana ability of `id` whose cost is {T} alone.
fn tap_costed(state: &GameState, id: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: id,
        ability_index: mana_ability_costing(state, id, |cost| *cost == AbilityCost::Tap),
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The mana ability of `id` whose cost has several parts ("{1}, {T}", "{1}, Remove X counters").
fn composite_costed(state: &GameState, id: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: id,
        ability_index: mana_ability_costing(state, id, |cost| {
            matches!(cost, AbilityCost::Composite { .. })
        }),
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The activations suspended at the standing payment window, innermost first.
fn suspended(state: &GameState) -> Vec<GameAction> {
    let WaitingFor::ManaAbilityManaPayment {
        pending_mana_ability,
        ..
    } = &state.waiting_for
    else {
        return Vec::new();
    };
    std::iter::successors(Some(pending_mana_ability), |pending| {
        match &pending.resume {
            ManaAbilityResume::ManaAbilityManaPayment {
                pending_mana_ability,
            } => Some(pending_mana_ability),
            _ => None,
        }
    })
    .map(|pending| GameAction::ActivateAbility {
        source_id: pending.source_id,
        ability_index: pending.ability_index.expect("an enumerated ability"),
        payment_mode: CastPaymentMode::Auto,
    })
    .collect()
}

/// Submits `action` and requires the engine to refuse it and leave the game as it stood.
fn assert_refused(runner: &mut GameRunner, action: &GameAction) {
    let before = runner.state().clone();
    assert!(
        runner.act(action.clone()).is_err(),
        "{action:?} is refused: {:?}",
        suspended(runner.state())
    );
    assert!(
        *runner.state() == before,
        "a refused {action:?} changes nothing"
    );
}

/// Grand Architect taps itself for {C}{C}, spendable only on artifacts.
fn tap_architect(runner: &mut GameRunner, architect: ObjectId) {
    activate(runner, architect, true);
    act(
        runner,
        GameAction::SelectCards {
            cards: vec![architect],
        },
    );
}

/// The tap the engine authors for `land` at this prompt, as a human seat is offered it.
fn land_tap(state: &GameState, land: ObjectId) -> Option<GameAction> {
    legal_actions_full(state)
        .2
        .get(&land)
        .into_iter()
        .flatten()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .cloned()
}

/// Whether the display sweep reports a mana ability of `id` as available.
fn swept_ready(state: &GameState, id: ObjectId) -> bool {
    let mut shown = state.clone();
    engine::game::public_state::mark_mana_display_dirty(&mut shown);
    engine::game::derived::derive_display_state(&mut shown);
    shown.objects[&id].has_mana_ability
}

/// Prismite: "{2}: Add one mana of any color." (CR 605.3c)
#[test]
fn a_suspended_mana_ability_cannot_be_activated_again() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let begun = mana_costed(runner.state(), prismite);
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&begun),
        "reach: Prismite's {{2}} opens its payment window"
    );

    assert_refused(&mut runner, &begun);
    assert!(!legal_actions(runner.state()).contains(&begun));

    tap_architect(&mut runner, architect);
    assert!(
        runner.state().objects[&architect].tapped
            && matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseManaColor { .. }
            ),
        "another source pays the window and Prismite asks its color: {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(pool_total(runner.state()), 1);
}

/// Skyshroud Elf: "{T}: Add {G}." and "{1}: Add {R} or {W}." CR 605.3c names the ability, so the
/// Elf's other ability and Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.")
/// stay legal while its {1} ability is suspended.
#[test]
fn a_suspended_mana_abilitys_other_ability_and_other_sources_still_pay() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elf = scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let begun = mana_costed(runner.state(), elf);
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&begun),
        "reach: the Elf's {{1}} opens its payment window"
    );

    assert_refused(&mut runner, &begun);

    let mut other_ability = GameRunner::from_state(runner.state().clone());
    let tap = tap_costed(other_ability.state(), elf);
    act(&mut other_ability, tap);
    assert!(
        other_ability.state().objects[&elf].tapped
            && matches!(
                other_ability.state().waiting_for,
                WaitingFor::ChooseManaColor { .. }
            ),
        "the Elf's own {{G}} pays its {{1}}: {:?}",
        other_ability.state().waiting_for
    );

    activate(&mut runner, altar, true);
    act(&mut runner, GameAction::SelectCards { cards: vec![bears] });
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

/// CR 605.3c: an ability suspended beneath the standing window has not resolved either.
#[test]
fn a_suspended_ancestor_mana_ability_cannot_be_activated_again() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let elf = scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let ancestor = mana_costed(runner.state(), prismite);
    let inner = mana_costed(runner.state(), elf);
    act(&mut runner, ancestor.clone());
    act(&mut runner, inner.clone());
    assert_eq!(
        suspended(runner.state()),
        [inner, ancestor.clone()],
        "reach: the Elf's window stands inside Prismite's"
    );

    assert_refused(&mut runner, &ancestor);
}

struct ArchitectBoard {
    runner: GameRunner,
    altar: ObjectId,
    architect: ObjectId,
    /// The permanents named to the builder, in the order they were created.
    outer: Vec<ObjectId>,
    elf: ObjectId,
}

/// Phyrexian Altar, Grizzly Bears, Grand Architect, each of `outer` in order, and Skyshroud Elf.
fn architect_board(outer: &[&str], elf_tapped: bool) -> Option<ArchitectBoard> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let outer: Vec<ObjectId> = outer
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let elf = scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&elf).unwrap().tapped = elf_tapped;
    Some(ArchitectBoard {
        runner,
        altar,
        architect,
        outer,
        elf,
    })
}

/// Whether the pool is exactly Grand Architect's two artifact-only mana.
fn holds_only_architect_mana(state: &GameState) -> bool {
    let pool = &state.players[0].mana_pool;
    pool.total() == 2 && pool.units().all(|unit| !unit.restrictions.is_empty())
}

/// Suspends `outer`, nests the Elf's "{1}" window in it, then taps Grand Architect for mana.
/// Returns the two suspended activations, innermost first.
fn nest_then_tap_architect(board: &mut ArchitectBoard, outer: GameAction) -> [GameAction; 2] {
    let inner = mana_costed(board.runner.state(), board.elf);
    act(&mut board.runner, outer.clone());
    act(&mut board.runner, inner.clone());
    let chain = [inner, outer];
    assert_eq!(
        suspended(board.runner.state()),
        chain,
        "reach: the Elf's window stands inside the outer one"
    );
    tap_architect(&mut board.runner, board.architect);
    chain
}

/// With Prismite's "{2}" suspended beneath the Elf's window and Grand Architect's {C}{C} in the
/// pool, the pool could pay Prismite again; no reader of readiness may say so (CR 605.3c).
#[test]
fn a_suspended_ancestor_is_not_ready_once_the_pool_could_pay_it() {
    let Some(mut board) = architect_board(&["Prismite"], false) else {
        return;
    };
    let (prismite, elf, altar) = (board.outer[0], board.elf, board.altar);
    let ancestor = mana_costed(board.runner.state(), prismite);
    let chain = nest_then_tap_architect(&mut board, ancestor.clone());
    let state = board.runner.state();
    assert!(
        suspended(state) == chain && holds_only_architect_mana(state),
        "reach: artifact-only mana cannot pay the Elf, so its window stands: {:?}",
        state.waiting_for
    );

    let view = viewer_projection(state).1;
    assert_eq!(
        (
            legal_actions(state).contains(&ancestor),
            swept_ready(state, prismite),
            offers(&view, &ancestor),
        ),
        (false, false, false),
        "legal actions, the display sweep and the viewer's moves all leave the suspended \
         Prismite out"
    );
    let still_legal = [
        tap_costed(state, elf),
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: ability(state, altar, true),
            payment_mode: CastPaymentMode::Auto,
        },
    ];
    for action in &still_legal {
        assert!(legal_actions(state).contains(action), "{action:?}");
        assert!(offers(&view, action), "{action:?}");
    }
    assert!(offers(&view, &GameAction::CancelCast));
    assert!(swept_ready(state, elf) && swept_ready(state, altar));
    assert_refused(&mut board.runner, &ancestor);

    // With no window open, both readers show a pool-funded Prismite as ready.
    let Some(mut free) = architect_board(&["Prismite"], false) else {
        return;
    };
    tap_architect(&mut free.runner, free.architect);
    let state = free.runner.state();
    assert!(swept_ready(state, free.outer[0]));
    assert!(offers(
        &viewer_projection(state).1,
        &mana_costed(state, free.outer[0])
    ));
}

/// Dimir Signet: "{1}, {T}: Add {U}{B}." Auto-tap picks its own sources, and a Signet suspended
/// beneath the Elf's window is not one of them (CR 605.3c).
#[test]
fn the_auto_payer_does_not_tap_a_suspended_ancestor() {
    let Some(mut board) = architect_board(&["Dimir Signet"], true) else {
        return;
    };
    let signet = board.outer[0];
    let outer = composite_costed(board.runner.state(), signet);
    let chain = nest_then_tap_architect(&mut board, outer);
    let state = board.runner.state();
    assert_eq!(
        suspended(state),
        chain,
        "the Elf's window stands over the Signet"
    );
    assert!(!state.objects[&signet].tapped);
    assert!(holds_only_architect_mana(state), "nothing was spent");

    // Not suspended, the same Signet is the payer's choice.
    let Some(mut free) = architect_board(&["Dimir Signet"], true) else {
        return;
    };
    tap_architect(&mut free.runner, free.architect);
    let inner = mana_costed(free.runner.state(), free.elf);
    act(&mut free.runner, inner);
    assert!(
        free.runner.state().objects[&free.outer[0]].tapped
            && matches!(
                free.runner.state().waiting_for,
                WaitingFor::ChooseManaColor { .. }
            ),
        "auto-tap pays the Elf with the Signet: {:?}",
        free.runner.state().waiting_for
    );

    // Prismite has no {T} in its cost and is never the payer's choice.
    let Some(mut board) = architect_board(&["Prismite"], true) else {
        return;
    };
    let outer = mana_costed(board.runner.state(), board.outer[0]);
    let chain = nest_then_tap_architect(&mut board, outer);
    assert_eq!(suspended(board.runner.state()), chain);
    assert!(holds_only_architect_mana(board.runner.state()));

    // Izzet Signet: "{1}, {T}: Add {U}{R}." Created after the suspended Dimir Signet, it is the
    // one the payer taps.
    let Some(mut board) = architect_board(&["Dimir Signet", "Izzet Signet"], true) else {
        return;
    };
    let (dimir, izzet) = (board.outer[0], board.outer[1]);
    let outer = composite_costed(board.runner.state(), dimir);
    nest_then_tap_architect(&mut board, outer);
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "the Elf is paid and asks its color: {:?}",
        state.waiting_for
    );
    assert!(state.objects[&izzet].tapped && !state.objects[&dimir].tapped);
}

/// Calciform Pools: "{T}: Add {C}." and "{1}, Remove X storage counters from this land: Add X
/// mana in any combination of {W} and/or {U}." Celestial Prism: "{2}, {T}: Add one mana of any
/// color." With the Pools' third ability suspended beneath the Prism's window, auto-tap leaves
/// the Pools alone and its "{T}: Add {C}" is the player's to activate (CR 605.3c).
#[test]
fn a_suspended_ancestors_other_mana_ability_is_left_for_the_player_to_tap() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let pools = scenario.add_real_card(P0, "Calciform Pools", Zone::Battlefield, db);
    let prism = scenario.add_real_card(P0, "Celestial Prism", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let storage = CounterType::Generic("storage".to_string());
    runner
        .state_mut()
        .objects
        .get_mut(&pools)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(storage.clone(), 2);
    let outer = composite_costed(runner.state(), pools);
    let inner = composite_costed(runner.state(), prism);
    act(&mut runner, outer.clone());
    act(&mut runner, GameAction::SubmitPayAmount { amount: 1 });
    act(&mut runner, inner.clone());
    let chain = [inner, outer];
    assert_eq!(
        suspended(runner.state()),
        chain,
        "reach: the Prism's window stands inside the Pools'"
    );
    activate(&mut runner, altar, true);
    act(&mut runner, GameAction::SelectCards { cards: vec![bears] });
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach: the Altar's cost was paid"
    );

    let color = runner.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Red),
        count: 1,
    });
    assert!(color.is_ok(), "the Altar's color is accepted: {color:?}");
    let state = runner.state();
    assert_eq!(
        suspended(state),
        chain,
        "one mana of the Prism's {{2}}: its window stands"
    );
    assert!(!state.objects[&pools].tapped);
    let tap = land_tap(state, pools).expect("the window offers the Pools' {T}: Add {C}");

    act(&mut runner, tap);
    assert!(
        runner.state().objects[&prism].tapped
            && matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseManaColor { .. }
            ),
        "the Prism is paid and asks its color: {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        },
    );
    // The Prism's mana pays the Pools' {1}; X is 1, so the Pools adds one of {W} or {U}.
    let combination = legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::ChooseManaColor { .. }))
        .expect("the Pools asks which mana it adds");
    act(&mut runner, combination);
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(pool_total(state), 1);
    assert_eq!(
        state.objects[&pools]
            .counters(Reader::Outside)
            .get(&storage),
        Some(&1)
    );
}

/// The plays and answers the play trace holds, in order.
fn trace(state: &GameState) -> Vec<GameAction> {
    play_trace_view(state)
        .map_or_else(Vec::new, |view| view.entries)
        .into_iter()
        .filter_map(|entry| match entry.kind {
            EntryKind::Play { action, .. } | EntryKind::Answer { action, .. } => Some(action),
            EntryKind::Resolution { .. } | EntryKind::Remembered { .. } => None,
        })
        .collect()
}

fn at_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
}

/// P0's pool by mana type, in WUBRGC order.
fn pool(state: &GameState) -> Vec<(ManaType, usize)> {
    [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .map(|mana| (mana, state.players[0].mana_pool.count_color(mana)))
    .filter(|(_, count)| *count > 0)
    .collect()
}

fn color(mana: ManaType) -> GameAction {
    GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(mana),
        count: 1,
    }
}

/// Each of `battlefield` and then each of `elsewhere` under P0, with the play trace kept.
fn traced_with(
    battlefield: &[&str],
    elsewhere: &[(&str, Zone)],
) -> Option<(GameRunner, Vec<ObjectId>)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let placed = battlefield
        .iter()
        .map(|name| (*name, Zone::Battlefield))
        .chain(elsewhere.iter().copied());
    let ids = placed
        .map(|(name, zone)| scenario.add_real_card(P0, name, zone, db))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    Some((runner, ids))
}

fn traced(battlefield: &[&str]) -> Option<(GameRunner, Vec<ObjectId>)> {
    traced_with(battlefield, &[])
}

/// Activates Phyrexian Altar and sacrifices `creature` to it; returns the two actions.
fn sacrifice_to_altar(
    runner: &mut GameRunner,
    altar: ObjectId,
    creature: ObjectId,
) -> [GameAction; 2] {
    let activation = GameAction::ActivateAbility {
        source_id: altar,
        ability_index: ability(runner.state(), altar, true),
        payment_mode: CastPaymentMode::Auto,
    };
    let pick = GameAction::SelectCards {
        cards: vec![creature],
    };
    act(runner, activation.clone());
    act(runner, pick.clone());
    [activation, pick]
}

/// Whether any action offered at this prompt activates a mana ability of `id`.
fn offers_mana_ability_of(state: &GameState, id: ObjectId) -> bool {
    let per_object = legal_actions_full(state).2.into_values().flatten();
    legal_actions(state)
        .into_iter()
        .chain(per_object)
        .any(|action| match action {
            GameAction::ActivateAbility { source_id, .. } => source_id == id,
            GameAction::TapLandForMana { selection, .. }
            | GameAction::ActivateManaSource { selection } => selection.source.object_id == id,
            _ => false,
        })
}

fn set_tapped(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

/// Celestial Prism: "{2}, {T}: Add one mana of any color." One mana is all the board can make, so
/// the Prism's activation, submitted directly, cannot be completed and is reversed (CR 602.2);
/// Phyrexian Altar's resolved ability stands (CR 734.1).
#[test]
fn a_window_left_short_of_its_cost_reverses_the_suspended_activation() {
    let Some((mut runner, ids)) = traced(&["Phyrexian Altar", "Grizzly Bears", "Celestial Prism"])
    else {
        return;
    };
    let (altar, bears, prism) = (ids[0], ids[1], ids[2]);
    let begun = composite_costed(runner.state(), prism);
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        [begun],
        "reach: the Prism's window"
    );
    let altar_entries = sacrifice_to_altar(&mut runner, altar, bears);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "reach: the Altar's color choice: {:?}",
        runner.state().waiting_for
    );

    act(&mut runner, color(ManaType::Red));

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Red, 1)]);
    assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
    assert!(!state.objects[&prism].tapped);
    assert_eq!(
        trace(state),
        [
            altar_entries[0].clone(),
            altar_entries[1].clone(),
            color(ManaType::Red)
        ]
    );
}

/// With a second creature to sacrifice the Prism's {2} can still be funded, so the window of its
/// activation, submitted directly, stands and the player may withdraw it (CR 601.2g).
#[test]
fn a_window_that_can_still_be_funded_stands_and_can_be_cancelled() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Grizzly Bears",
        "Celestial Prism",
    ]) else {
        return;
    };
    let (altar, bears, prism) = (ids[0], ids[1], ids[3]);
    let begun = composite_costed(runner.state(), prism);
    act(&mut runner, begun.clone());
    let altar_entries = sacrifice_to_altar(&mut runner, altar, bears);
    act(&mut runner, color(ManaType::Red));
    assert_eq!(suspended(runner.state()), [begun], "the window stands");
    assert_eq!(pool(runner.state()), [(ManaType::Red, 1)]);
    assert!(legal_actions(runner.state()).contains(&GameAction::CancelCast));

    act(&mut runner, GameAction::CancelCast);

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Red, 1)]);
    assert!(!state.objects[&prism].tapped);
    assert_eq!(
        trace(state),
        [
            altar_entries[0].clone(),
            altar_entries[1].clone(),
            color(ManaType::Red)
        ]
    );
}

/// Prismatic Lens: "{T}: Add {C}." and "{1}, {T}: Add one mana of any color." Tapping the Lens for
/// {C} inside the Elf's nested window leaves the Lens's suspended "{1}, {T}", submitted directly,
/// unpayable (CR 118.3): that ability is reversed and the Lens's completed tap stands.
#[test]
fn a_suspended_sources_own_tap_reverses_its_suspended_ability() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Prismatic Lens",
        "Skyshroud Elf",
    ]) else {
        return;
    };
    let (lens, elf) = (ids[2], ids[3]);
    set_tapped(&mut runner, elf);
    let lens_costed = composite_costed(runner.state(), lens);
    let lens_tap = tap_costed(runner.state(), lens);
    let elf_costed = mana_costed(runner.state(), elf);
    act(&mut runner, lens_costed.clone());
    act(&mut runner, elf_costed.clone());
    assert_eq!(
        suspended(runner.state()),
        [elf_costed.clone(), lens_costed],
        "reach: the Elf's window stands inside the Lens's"
    );
    act(&mut runner, lens_tap.clone());
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ChooseManaColor { .. })
            && state.objects[&lens].tapped
            && pool(state).is_empty(),
        "reach: the Lens's {{C}} paid the Elf, which asks its color: {:?}",
        state.waiting_for
    );

    act(&mut runner, color(ManaType::Red));

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Red, 1)]);
    assert!(state.objects[&lens].tapped);
    assert_eq!(trace(state), [elf_costed, lens_tap, color(ManaType::Red)]);
}

/// Tapping Grand Architect itself for its own cost pays Pili-Pala's {2} and leaves Pili-Pala
/// untapped, so its {Q} cannot be paid (CR 107.6) and its activation, submitted directly, is
/// reversed.
#[test]
fn an_untap_cost_that_cannot_be_paid_reverses_pili_palas_activation() {
    for blue in [false, true] {
        let Some(mut board) = board(blue) else { return };
        board.runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        open_window(&mut board);
        let architect = architect_activation(&board);
        act(&mut board.runner, architect.clone());
        let offered: Vec<GameAction> = legal_actions(board.runner.state())
            .into_iter()
            .filter(|action| matches!(action, GameAction::SelectCards { .. }))
            .collect();
        let tap_architect = GameAction::SelectCards {
            cards: vec![board.architect],
        };

        act(&mut board.runner, tap_architect.clone());

        let state = board.runner.state();
        assert!(at_priority(state), "blue={blue}: {:?}", state.waiting_for);
        assert_eq!(pool_total(state), 2, "blue={blue}");
        assert!(!state.objects[&board.pili].tapped, "blue={blue}");
        assert_eq!(
            trace(state),
            [architect.clone(), tap_architect.clone()],
            "blue={blue}"
        );
        assert!(offered.contains(&tap_architect), "blue={blue}: {offered:?}");
        assert_eq!(
            offered.len(),
            if blue { 2 } else { 1 },
            "blue={blue}: {offered:?}"
        );
    }
}

/// The reversal forecloses nothing: tapping the blue Pili-Pala for Grand Architect's next
/// activation lets Pili-Pala's ability, submitted directly, be paid in full.
#[test]
fn after_the_reversal_pili_palas_activation_can_be_made_and_completed() {
    let Some(mut board) = board(true) else { return };
    open_window(&mut board);
    let architect = architect_activation(&board);
    act(&mut board.runner, architect.clone());
    act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.architect],
        },
    );
    assert!(
        at_priority(board.runner.state()) && pool_total(board.runner.state()) == 2,
        "reach: Pili-Pala's activation was reversed: {:?}",
        board.runner.state().waiting_for
    );

    act(&mut board.runner, architect);
    act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.pili],
        },
    );
    activate(&mut board.runner, board.pili, true);
    act(&mut board.runner, color(ManaType::Blue));

    let state = board.runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Blue, 1), (ManaType::Colorless, 2)]);
    assert!(!state.objects[&board.pili].tapped);
}

/// Sunken Ruins: "{T}: Add {C}." and "{U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}." The Ruins' own
/// tap pays the Signet nested in the window of its filter ability, submitted directly; the filter
/// ability then asks which of the Signet's {U}{B} pays {U/B}, and neither answer can tap the
/// Ruins again (CR 118.3).
#[test]
fn a_hybrid_answer_that_cannot_be_carried_out_reverses_the_filter_ability() {
    for payment in [ManaType::Blue, ManaType::Black] {
        let Some((mut runner, ids)) = traced(&[
            "Phyrexian Altar",
            "Grizzly Bears",
            "Sunken Ruins",
            "Dimir Signet",
        ]) else {
            return;
        };
        let (ruins, signet) = (ids[2], ids[3]);
        let filter = composite_costed(runner.state(), ruins);
        let signet_activation = composite_costed(runner.state(), signet);
        act(&mut runner, filter.clone());
        assert_eq!(
            suspended(runner.state()),
            std::slice::from_ref(&filter),
            "reach: the Ruins' window"
        );
        assert!(
            legal_actions(runner.state()).contains(&signet_activation),
            "reach: the Signet is offered"
        );
        act(&mut runner, signet_activation.clone());
        assert_eq!(
            suspended(runner.state()),
            [signet_activation.clone(), filter],
            "reach: the Signet's window stands inside the Ruins'"
        );
        let tap = land_tap(runner.state(), ruins).expect("reach: the Ruins' tap is offered");
        act(&mut runner, tap.clone());
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::PayManaAbilityMana { pending_mana_ability, .. }
                    if pending_mana_ability.source_id == ruins
            ),
            "reach: the filter ability asks which mana pays {{U/B}}: {:?}",
            runner.state().waiting_for
        );

        act(
            &mut runner,
            GameAction::PayManaAbilityMana {
                payment: vec![payment],
            },
        );

        let state = runner.state();
        assert!(at_priority(state), "{payment:?}: {:?}", state.waiting_for);
        assert_eq!(pool(state), [(ManaType::Blue, 1), (ManaType::Black, 1)]);
        assert!(state.objects[&ruins].tapped && state.objects[&signet].tapped);
        assert_eq!(trace(state), [signet_activation, tap], "{payment:?}");
    }
}

#[test]
fn filter_land_hybrid_payment_uses_the_active_spend_concession() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let orrery = scenario
        .add_artifact_from_oracle(
            P0,
            "Chromatic Orrery",
            "You may spend mana as though it were mana of any color.\n{T}: Add {C}{C}{C}{C}{C}.\n{5}, {T}: Draw a card for each color among permanents you control.",
        )
        .id();
    let ruins = scenario
        .add_land_from_oracle(
            P0,
            "Sunken Ruins",
            "{T}: Add {C}.\n{U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}.",
        )
        .id();
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    let tap = land_tap(runner.state(), mountain).expect("Mountain can produce red mana");
    act(&mut runner, tap);
    assert_eq!(pool(runner.state()), [(ManaType::Red, 1)]);

    let activation = composite_costed(runner.state(), ruins);
    act(&mut runner, activation);
    let WaitingFor::PayManaAbilityMana {
        player,
        options,
        pending_mana_ability,
    } = &runner.state().waiting_for
    else {
        panic!("expected both hybrid payment plans");
    };
    assert_eq!(*player, P0);
    assert_eq!(pending_mana_ability.source_id, ruins);
    assert_eq!(options, &[vec![ManaType::Blue], vec![ManaType::Black]]);

    let payment = GameAction::PayManaAbilityMana {
        payment: vec![ManaType::Black],
    };
    assert!(legal_actions(runner.state()).contains(&payment));
    act(&mut runner, payment);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player, .. } if player == P0
    ));
    assert_eq!(pool_total(runner.state()), 0);
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(vec![ManaType::Blue, ManaType::Black]),
            count: 1,
        },
    );
    assert!(at_priority(runner.state()));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().objects[&ruins].tapped);
    assert_eq!(
        pool(runner.state()),
        [(ManaType::Blue, 1), (ManaType::Black, 1)]
    );
}

/// CR 734.1: no effect applies as a result of an undone action. Paying the suspended filter
/// ability, submitted directly, activates the Signet before the Ruins turns out to be tapped; the
/// action's events are those of the Ruins' tap alone.
#[test]
fn a_reversed_activation_emits_no_events() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Sunken Ruins",
        "Dimir Signet",
    ]) else {
        return;
    };
    let (ruins, signet) = (ids[2], ids[3]);
    let tap = tap_costed(runner.state(), ruins);
    let filter = composite_costed(runner.state(), ruins);
    let mut nothing_suspended = GameRunner::from_state(runner.state().clone());
    let tap_events = nothing_suspended
        .act(tap.clone())
        .expect("the Ruins taps for mana")
        .events;
    act(&mut runner, filter.clone());
    assert_eq!(
        suspended(runner.state()),
        [filter],
        "reach: the Ruins' window"
    );

    let result = runner.act(tap);

    let state = runner.state();
    let events = result.expect("the Ruins' tap is accepted").events;
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Colorless, 1)]);
    assert!(state.objects[&ruins].tapped && !state.objects[&signet].tapped);
    let signet_id = format!("{signet:?}");
    let about_signet: Vec<String> = events
        .iter()
        .map(|event| format!("{event:?}"))
        .filter(|event| event.contains(&signet_id))
        .collect();
    assert!(about_signet.is_empty(), "{about_signet:?}");
    assert_eq!(events.len(), tap_events.len());
}

/// CR 734.2: after the reversal the player goes on with what the activation was paying for, here
/// the spell's mana payment. The Lens's "{1}, {T}" is submitted directly.
#[test]
fn a_reversal_inside_a_spells_payment_returns_to_that_payment() {
    let Some((mut runner, ids)) = traced_with(
        &[
            "Phyrexian Altar",
            "Grizzly Bears",
            "Grizzly Bears",
            "Prismatic Lens",
        ],
        &[("Grizzly Bears", Zone::Hand)],
    ) else {
        return;
    };
    let (lens, spell) = (ids[3], ids[4]);
    let cast = GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode: engine::types::game_state::CastPaymentMode::Manual,
    };
    act(&mut runner, cast.clone());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach: the spell's payment: {:?}",
        runner.state().waiting_for
    );
    let lens_costed = composite_costed(runner.state(), lens);
    let lens_tap = tap_costed(runner.state(), lens);
    act(&mut runner, lens_costed.clone());
    assert_eq!(
        suspended(runner.state()),
        [lens_costed],
        "reach: the Lens's window"
    );

    act(&mut runner, lens_tap.clone());

    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        state.waiting_for
    );
    assert!(state.stack.len() == 1 && state.pending_cast.is_some());
    assert_eq!(pool(state), [(ManaType::Colorless, 1)]);
    assert!(state.objects[&lens].tapped);
    assert_eq!(trace(state), [cast, lens_tap.clone()]);

    act(&mut runner, GameAction::CancelCast);
    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert!(state.stack.is_empty() && state.pending_cast.is_none());
    assert_eq!(state.objects[&spell].zone, Zone::Hand);
    assert_eq!(trace(state), [lens_tap]);
}

/// The Altar's {R} cannot pay the Prism's {2}, so the Prism is reversed; the Lens's window it was
/// nested in decides its payment again, and {R} pays the Lens's {1}. The Lens's "{1}, {T}" is
/// submitted directly.
#[test]
fn a_reversed_activations_window_parent_decides_its_payment_again() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Prismatic Lens",
        "Celestial Prism",
    ]) else {
        return;
    };
    let (altar, bears, lens, prism) = (ids[0], ids[1], ids[2], ids[3]);
    let lens_costed = composite_costed(runner.state(), lens);
    let prism_costed = composite_costed(runner.state(), prism);
    act(&mut runner, lens_costed.clone());
    act(&mut runner, prism_costed.clone());
    assert_eq!(
        suspended(runner.state()),
        [prism_costed, lens_costed.clone()],
        "reach: the Prism's window stands inside the Lens's"
    );
    let altar_entries = sacrifice_to_altar(&mut runner, altar, bears);

    act(&mut runner, color(ManaType::Red));

    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "the Lens asks its color: {:?}",
        state.waiting_for
    );
    assert!(!state.objects[&prism].tapped && state.objects[&lens].tapped);
    assert!(pool(state).is_empty());

    act(&mut runner, color(ManaType::Blue));
    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Blue, 1)]);
    assert_eq!(
        trace(state),
        [
            lens_costed,
            altar_entries[0].clone(),
            altar_entries[1].clone(),
            color(ManaType::Red),
            color(ManaType::Blue)
        ]
    );
}

/// Two Celestial Prisms, the first submitted directly and the second nested in its window: one
/// mana completes neither, and each is reversed by its own activation.
#[test]
fn a_window_parent_that_cannot_be_completed_is_reversed_in_turn() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Celestial Prism",
        "Celestial Prism",
    ]) else {
        return;
    };
    let (altar, bears, outer, inner) = (ids[0], ids[1], ids[2], ids[3]);
    let outer_costed = composite_costed(runner.state(), outer);
    let inner_costed = composite_costed(runner.state(), inner);
    act(&mut runner, outer_costed.clone());
    act(&mut runner, inner_costed.clone());
    assert_eq!(
        suspended(runner.state()),
        [inner_costed, outer_costed],
        "reach: one Prism's window stands inside the other's"
    );
    let altar_entries = sacrifice_to_altar(&mut runner, altar, bears);

    act(&mut runner, color(ManaType::Red));

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Red, 1)]);
    assert!(!state.objects[&outer].tapped && !state.objects[&inner].tapped);
    assert_eq!(
        trace(state),
        [
            altar_entries[0].clone(),
            altar_entries[1].clone(),
            color(ManaType::Red)
        ]
    );
}

/// Sunken Ruins tapped, the Signet's {U}{B} in the pool, and the Ruins' filter ability submitted
/// directly: returns the board at the prompt asking which mana pays {U/B}, with the two actions
/// the trace holds.
fn tapped_ruins_at_its_hybrid_prompt() -> Option<(GameRunner, [GameAction; 2])> {
    let (mut runner, ids) = traced(&["Sunken Ruins", "Dimir Signet"])?;
    let (ruins, signet) = (ids[0], ids[1]);
    let tap = tap_costed(runner.state(), ruins);
    let signet_activation = composite_costed(runner.state(), signet);
    let filter = composite_costed(runner.state(), ruins);
    act(&mut runner, tap.clone());
    act(&mut runner, signet_activation.clone());
    assert_eq!(
        pool(runner.state()),
        [(ManaType::Blue, 1), (ManaType::Black, 1)],
        "reach: the Signet's mana"
    );
    assert!(
        !offers_mana_ability_of(runner.state(), ruins),
        "reach: the tapped Ruins is not offered"
    );
    act(&mut runner, filter);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayManaAbilityMana { .. }
        ),
        "reach: the filter ability asks which mana pays {{U/B}}: {:?}",
        runner.state().waiting_for
    );
    Some((runner, [tap, signet_activation]))
}

/// With no payment window anywhere, a legal answer to the tapped Ruins' hybrid prompt reverses
/// the activation (CR 602.2).
#[test]
fn a_hybrid_answer_with_no_window_reverses_the_activation() {
    let Some((mut runner, entries)) = tapped_ruins_at_its_hybrid_prompt() else {
        return;
    };

    act(
        &mut runner,
        GameAction::PayManaAbilityMana {
            payment: vec![ManaType::Blue],
        },
    );

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Blue, 1), (ManaType::Black, 1)]);
    assert_eq!(trace(state), entries);
}

/// An answer that is not one of the prompt's options is refused and the activation stands; a
/// legal one is then accepted.
#[test]
fn an_answer_outside_the_prompts_options_is_refused() {
    let Some((mut runner, _)) = tapped_ruins_at_its_hybrid_prompt() else {
        return;
    };

    assert_refused(
        &mut runner,
        &GameAction::PayManaAbilityMana {
            payment: vec![ManaType::Green],
        },
    );

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayManaAbilityMana { .. }
    ));
    act(
        &mut runner,
        GameAction::PayManaAbilityMana {
            payment: vec![ManaType::Black],
        },
    );
    assert!(at_priority(runner.state()));
}

/// Shimmering Grotto: "{T}: Add {C}." and "{1}, {T}: Add one mana of any color." The tap that
/// strands the Grotto's suspended ability, submitted directly, stays on the trace as a land's
/// tap, which an untap reverses.
#[test]
fn a_land_route_reversal_leaves_the_tap_untappable() {
    let Some((mut runner, ids)) =
        traced(&["Phyrexian Altar", "Grizzly Bears", "Shimmering Grotto"])
    else {
        return;
    };
    let grotto = ids[2];
    let begun = composite_costed(runner.state(), grotto);
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        [begun],
        "reach: the Grotto's window"
    );
    let tap = land_tap(runner.state(), grotto).expect("reach: the Grotto's tap is offered");

    act(&mut runner, tap.clone());

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Colorless, 1)]);
    assert_eq!(trace(state), [tap]);

    act(
        &mut runner,
        GameAction::UntapLandForMana { object_id: grotto },
    );
    assert!(trace(runner.state()).is_empty());
    assert!(!runner.state().objects[&grotto].tapped);
}

/// Submits `opener`, which is not offered, and answers the cost prompt it raises, whose options
/// are exactly `offered`, with the first of them. The activation cannot go on, so it is reversed
/// (CR 602.2): the player has priority, and nothing was produced or recorded.
fn assert_the_cost_answer_reverses_the_activation(
    runner: &mut GameRunner,
    opener: GameAction,
    offered: &[ObjectId],
) {
    let GameAction::ActivateAbility { source_id, .. } = opener else {
        panic!("an ability activation: {opener:?}");
    };
    assert!(
        !offers_mana_ability_of(runner.state(), source_id),
        "reach: the opener is not offered"
    );
    act(runner, opener);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { choices, .. } if choices.as_slice() == offered
        ),
        "reach: the cost prompt offers exactly {offered:?}: {:?}",
        runner.state().waiting_for
    );

    act(
        runner,
        GameAction::SelectCards {
            cards: vec![offered[0]],
        },
    );

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert!(pool(state).is_empty());
    assert!(trace(state).is_empty(), "{:?}", trace(state));
}

/// Transmogrant Altar: "{B}, {T}, Sacrifice a creature: Add {C}{C}{C}." Nothing pays {B}; the
/// ability is submitted directly.
#[test]
fn a_sacrifice_answer_that_cannot_be_carried_out_reverses_the_activation() {
    let Some((mut runner, ids)) = traced(&["Transmogrant Altar", "Grizzly Bears"]) else {
        return;
    };
    let (altar, bears) = (ids[0], ids[1]);
    let opener = composite_costed(runner.state(), altar);
    assert_the_cost_answer_reverses_the_activation(&mut runner, opener, &[bears]);
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Battlefield);
    assert!(!state.objects[&altar].tapped);
}

/// Bog Witch: "{B}, {T}, Discard a card: Add {B}{B}{B}." Nothing pays {B}; the ability is
/// submitted directly. Two cards in hand keep the discard a choice the payer answers at a
/// prompt; a one-card hand would be discarded without one (CR 701.9b).
#[test]
fn a_discard_answer_that_cannot_be_carried_out_reverses_the_activation() {
    let Some((mut runner, ids)) = traced_with(
        &["Bog Witch"],
        &[("Grizzly Bears", Zone::Hand), ("Grizzly Bears", Zone::Hand)],
    ) else {
        return;
    };
    let (witch, card, spare) = (ids[0], ids[1], ids[2]);
    runner
        .state_mut()
        .objects
        .get_mut(&witch)
        .unwrap()
        .summoning_sick = false;
    let opener = composite_costed(runner.state(), witch);
    assert_the_cost_answer_reverses_the_activation(&mut runner, opener, &[card, spare]);
    let state = runner.state();
    assert_eq!(state.objects[&card].zone, Zone::Hand);
    assert_eq!(state.objects[&spare].zone, Zone::Hand);
    assert!(!state.objects[&witch].tapped);
}

/// Springleaf Drum: "{T}, Tap an untapped creature you control: Add one mana of any color." The
/// Drum is already tapped; the ability is submitted directly.
#[test]
fn a_tapped_creature_answer_that_cannot_be_carried_out_reverses_the_activation() {
    let Some((mut runner, ids)) = traced(&["Springleaf Drum", "Grizzly Bears"]) else {
        return;
    };
    let (drum, bears) = (ids[0], ids[1]);
    set_tapped(&mut runner, drum);
    let opener = composite_costed(runner.state(), drum);
    assert_the_cost_answer_reverses_the_activation(&mut runner, opener, &[bears]);
    assert!(!runner.state().objects[&bears].tapped);
}

/// Molt Tender: "{T}, Exile a card from your graveyard: Add one mana of any color." The Tender is
/// already tapped; the ability is submitted directly.
#[test]
fn an_exile_answer_that_cannot_be_carried_out_reverses_the_activation() {
    let Some((mut runner, ids)) =
        traced_with(&["Molt Tender"], &[("Grizzly Bears", Zone::Graveyard)])
    else {
        return;
    };
    let (tender, card) = (ids[0], ids[1]);
    runner
        .state_mut()
        .objects
        .get_mut(&tender)
        .unwrap()
        .summoning_sick = false;
    set_tapped(&mut runner, tender);
    let opener = composite_costed(runner.state(), tender);
    assert_the_cost_answer_reverses_the_activation(&mut runner, opener, &[card]);
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
}

/// Calciform Pools' "{1}, Remove X storage counters from this land" with the Pools tapped and
/// nothing to pay {1}; the ability is submitted directly.
#[test]
fn an_amount_answer_that_cannot_be_carried_out_reverses_the_activation() {
    let Some((mut runner, ids)) = traced(&["Calciform Pools"]) else {
        return;
    };
    let pools = ids[0];
    let storage = CounterType::Generic("storage".to_string());
    set_tapped(&mut runner, pools);
    runner
        .state_mut()
        .objects
        .get_mut(&pools)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(storage.clone(), 2);
    let opener = composite_costed(runner.state(), pools);
    assert!(
        !offers_mana_ability_of(runner.state(), pools),
        "reach: the opener is not offered"
    );
    act(&mut runner, opener);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayAmountChoice { .. }
        ),
        "reach: the Pools asks X: {:?}",
        runner.state().waiting_for
    );

    act(&mut runner, GameAction::SubmitPayAmount { amount: 2 });

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(
        state.objects[&pools]
            .counters(Reader::Outside)
            .get(&storage),
        Some(&2)
    );
    assert!(pool(state).is_empty());
    assert!(trace(state).is_empty(), "{:?}", trace(state));
}

/// The Food Court: "Sacrifice three Foods: Add {W}{U}{B}{R}{G}." One Food named three times is
/// not three Foods (CR 118.3), so that answer is refused and the prompt stands for a legal one.
#[test]
fn one_food_named_three_times_is_refused_at_the_food_courts_prompt() {
    let Some((mut runner, ids)) = traced(&[
        "The Food Court",
        "Carrot Cake",
        "Golden Egg",
        "Tough Cookie",
        "Heaped Harvest",
    ]) else {
        return;
    };
    let (court, foods) = (ids[0], &ids[1..]);
    assert!(
        offers_mana_ability_of(runner.state(), court),
        "reach: the opener is offered"
    );
    activate(&mut runner, court, true);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { kind: PayCostKind::Sacrifice, choices, count: 3, .. }
                if choices == foods
        ),
        "reach: the prompt asks for three of the four Foods: {:?}",
        runner.state().waiting_for
    );

    assert_refused(
        &mut runner,
        &GameAction::SelectCards {
            cards: vec![foods[0]; 3],
        },
    );

    act(
        &mut runner,
        GameAction::SelectCards {
            cards: foods[..3].to_vec(),
        },
    );
    assert_eq!(
        pool(runner.state()),
        [
            (ManaType::White, 1),
            (ManaType::Blue, 1),
            (ManaType::Black, 1),
            (ManaType::Red, 1),
            (ManaType::Green, 1),
        ]
    );
}

/// The creature chosen for Transmogrant Altar's cost before its window opened is sacrificed to
/// Phyrexian Altar inside it, so the cost can no longer be paid (CR 601.2h). Transmogrant Altar's
/// ability is submitted directly.
#[test]
fn a_selection_spent_inside_the_window_reverses_the_activation() {
    let Some((mut runner, ids)) =
        traced(&["Transmogrant Altar", "Phyrexian Altar", "Grizzly Bears"])
    else {
        return;
    };
    let (transmogrant, phyrexian, bears) = (ids[0], ids[1], ids[2]);
    let opener = composite_costed(runner.state(), transmogrant);
    assert!(
        !offers_mana_ability_of(runner.state(), transmogrant),
        "reach: the opener is not offered"
    );
    let pick = GameAction::SelectCards { cards: vec![bears] };
    act(&mut runner, opener.clone());
    act(&mut runner, pick.clone());
    assert_eq!(
        suspended(runner.state()),
        [opener],
        "reach: Transmogrant Altar's window"
    );
    let altar = GameAction::ActivateAbility {
        source_id: phyrexian,
        ability_index: ability(runner.state(), phyrexian, true),
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(
        legal_actions(runner.state()).contains(&altar),
        "reach: Phyrexian Altar is offered"
    );
    act(&mut runner, altar.clone());
    assert!(
        legal_actions(runner.state()).contains(&pick),
        "reach: the chosen creature is offered"
    );
    act(&mut runner, pick.clone());

    act(&mut runner, color(ManaType::Black));

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Black, 1)]);
    assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
    assert!(!state.objects[&transmogrant].tapped);
    assert_eq!(trace(state), [altar, pick, color(ManaType::Black)]);
}

/// Cancelling the Prism nested in the Pools' window reverses the Prism alone (CR 734.1); the
/// Pools' activation, submitted directly, decides its payment again, and the Altar's {R} pays its
/// {1}.
#[test]
fn an_inner_cancel_continues_the_outer_activation() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Calciform Pools",
        "Celestial Prism",
    ]) else {
        return;
    };
    let (altar, bears, pools, prism) = (ids[0], ids[1], ids[2], ids[3]);
    let storage = CounterType::Generic("storage".to_string());
    set_tapped(&mut runner, pools);
    runner
        .state_mut()
        .objects
        .get_mut(&pools)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(storage.clone(), 2);
    let outer = composite_costed(runner.state(), pools);
    let inner = composite_costed(runner.state(), prism);
    let amount = GameAction::SubmitPayAmount { amount: 1 };
    act(&mut runner, outer.clone());
    act(&mut runner, amount.clone());
    act(&mut runner, inner.clone());
    let chain = [inner, outer.clone()];
    assert_eq!(
        suspended(runner.state()),
        chain,
        "reach: the Prism's window stands inside the Pools'"
    );
    let altar_entries = sacrifice_to_altar(&mut runner, altar, bears);
    act(&mut runner, color(ManaType::Red));
    assert_eq!(
        suspended(runner.state()),
        chain,
        "reach: one mana of the Prism's {{2}}: its window stands"
    );
    assert_eq!(pool(runner.state()), [(ManaType::Red, 1)]);

    act(&mut runner, GameAction::CancelCast);

    let mut answers = Vec::new();
    for _ in 0..4 {
        if at_priority(runner.state()) {
            break;
        }
        let Some(answer) = legal_actions(runner.state())
            .into_iter()
            .find(|action| !matches!(action, GameAction::CancelCast))
        else {
            break;
        };
        act(&mut runner, answer.clone());
        answers.push(answer);
    }
    let state = runner.state();
    assert!(
        at_priority(state),
        "the Pools' activation went on: {:?}",
        state.waiting_for
    );
    assert_eq!(
        state.objects[&pools]
            .counters(Reader::Outside)
            .get(&storage),
        Some(&1)
    );
    assert_eq!(pool_total(state), 1);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
    assert!(!state.objects[&prism].tapped);
    let mut expected = vec![
        outer,
        amount,
        altar_entries[0].clone(),
        altar_entries[1].clone(),
        color(ManaType::Red),
    ];
    expected.extend(answers);
    assert_eq!(trace(state), expected);
}

/// The Lens's own tap funds one mana of the Prism nested in the window of the Lens's "{1}, {T}",
/// submitted directly. Cancelling the Prism leaves the Lens's suspended ability unpayable
/// (CR 118.3), so it is reversed with it; the Lens's completed tap stands (CR 734.1).
#[test]
fn an_inner_cancel_reverses_an_outer_activation_it_leaves_unpayable() {
    let Some((mut runner, ids)) = traced(&[
        "Phyrexian Altar",
        "Grizzly Bears",
        "Prismatic Lens",
        "Celestial Prism",
    ]) else {
        return;
    };
    let (lens, prism) = (ids[2], ids[3]);
    let lens_costed = composite_costed(runner.state(), lens);
    let lens_tap = tap_costed(runner.state(), lens);
    let prism_costed = composite_costed(runner.state(), prism);
    act(&mut runner, lens_costed.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&lens_costed),
        "reach: the Lens's window"
    );
    act(&mut runner, prism_costed.clone());
    let chain = [prism_costed, lens_costed];
    assert_eq!(
        suspended(runner.state()),
        chain,
        "reach: the Prism's window stands inside the Lens's"
    );
    act(&mut runner, lens_tap.clone());
    let state = runner.state();
    assert!(
        suspended(state) == chain
            && pool(state) == [(ManaType::Colorless, 1)]
            && state.objects[&lens].tapped,
        "reach: one mana of the Prism's {{2}}: its window stands: {:?}",
        state.waiting_for
    );

    act(&mut runner, GameAction::CancelCast);

    let state = runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Colorless, 1)]);
    assert!(state.objects[&lens].tapped && !state.objects[&prism].tapped);
    assert_eq!(trace(state), [lens_tap]);
}

/// The index among `holder`'s abilities of its copy of `of`'s first ability.
fn granted(state: &GameState, holder: ObjectId, of: ObjectId) -> usize {
    // CR 113.2c + CR 201.5a: the donated copy carries the provider's
    // incarnation stamp, so stamp the donor's printed ability before resolving
    // the index. The payment-window state machine itself is untouched.
    let mut ability = state.objects[&of].abilities[0].clone();
    ability.granting_object = Some(ObjectIncarnationRef::from_object(&state.objects[&of]));
    state.objects[&holder]
        .abilities
        .iter()
        .position(|held| held == &ability)
        .expect("the granted ability")
}

struct MimicBoard {
    runner: GameRunner,
    marvin: ObjectId,
    /// The index Marvin's "{2}" ability was activated at.
    begun_at: usize,
    /// The index it has since Rishkar left.
    moved_to: usize,
    /// The Altar's completed activation.
    altar_entries: Vec<GameAction>,
}

/// Marvin, Murderous Mimic: "Marvin has all activated abilities of creatures you control that
/// don't have the same name as this creature." Rishkar, Peema Renegade: "Each creature you
/// control with a counter on it has "{T}: Add {G}."" Bog Initiate: "{1}: Add {B}." Marvin's copy
/// of Prismite's "{2}: Add one mana of any color." is suspended at its window when Rishkar is
/// sacrificed to Phyrexian Altar, so Rishkar's ability leaves Marvin and Marvin's other abilities
/// each move down one.
fn mimic_board_after_rishkar_leaves() -> Option<MimicBoard> {
    let (mut runner, ids) = traced(&[
        "Rishkar, Peema Renegade",
        "Prismite",
        "Bog Initiate",
        "Marvin, Murderous Mimic",
        "Phyrexian Altar",
    ])?;
    let (rishkar, prismite, initiate, marvin, altar) = (ids[0], ids[1], ids[2], ids[3], ids[4]);
    runner
        .state_mut()
        .objects
        .get_mut(&marvin)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 1);
    engine::game::layers::evaluate_layers(runner.state_mut());
    let begun_at = granted(runner.state(), marvin, prismite);
    let begun = GameAction::ActivateAbility {
        source_id: marvin,
        ability_index: begun_at,
        payment_mode: CastPaymentMode::Auto,
    };
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&begun),
        "reach: Marvin's {{2}} opens its payment window"
    );
    let mut altar_entries = sacrifice_to_altar(&mut runner, altar, rishkar).to_vec();
    act(&mut runner, color(ManaType::Red));
    altar_entries.push(color(ManaType::Red));
    let state = runner.state();
    let moved_to = granted(state, marvin, prismite);
    assert!(
        state.objects[&rishkar].zone == Zone::Graveyard
            && suspended(state) == [begun]
            && moved_to + 1 == begun_at
            && granted(state, marvin, initiate) == begun_at,
        "reach: Rishkar's ability left Marvin inside the standing window: {:?}",
        state.waiting_for
    );
    Some(MimicBoard {
        runner,
        marvin,
        begun_at,
        moved_to,
        altar_entries,
    })
}

/// CR 605.3c names the ability, wherever it now sits among its source's abilities.
#[test]
fn a_suspended_mana_ability_cannot_be_activated_again_where_it_has_moved() {
    let Some(mut board) = mimic_board_after_rishkar_leaves() else {
        return;
    };
    let moved = GameAction::ActivateAbility {
        source_id: board.marvin,
        ability_index: board.moved_to,
        payment_mode: CastPaymentMode::Auto,
    };

    assert_refused(&mut board.runner, &moved);
}

/// Bog Initiate's ability, now where the suspended one was activated, is another ability
/// (CR 605.3c); cancelling afterwards withdraws the suspended "{2}" alone (CR 734.1).
#[test]
fn another_ability_where_the_suspended_one_was_is_activated_and_survives_its_cancel() {
    let Some(mut board) = mimic_board_after_rishkar_leaves() else {
        return;
    };
    let other = GameAction::ActivateAbility {
        source_id: board.marvin,
        ability_index: board.begun_at,
        payment_mode: CastPaymentMode::Auto,
    };

    act(&mut board.runner, other.clone());

    let state = board.runner.state();
    assert!(
        suspended(state).len() == 1 && pool(state) == [(ManaType::Black, 1)],
        "the Altar's mana paid for {{B}} and the window stands: {:?}",
        state.waiting_for
    );

    act(&mut board.runner, GameAction::CancelCast);

    let state = board.runner.state();
    assert!(at_priority(state), "{:?}", state.waiting_for);
    assert_eq!(pool(state), [(ManaType::Black, 1)]);
    let mut completed = board.altar_entries;
    completed.push(other);
    assert_eq!(trace(state), completed);
}

/// Two Prismites give Marvin two "{2}: Add one mana of any color." abilities, each functioning
/// independently (CR 113.2c); the engine keeps one of equal granted abilities, so Marvin's list is
/// set by hand to what its text gives. One being suspended leaves the other to be activated.
#[test]
fn an_identical_second_ability_is_activated_while_the_first_is_suspended() {
    let Some((mut runner, ids)) = traced(&[
        "Prismite",
        "Prismite",
        "Marvin, Murderous Mimic",
        "Phyrexian Altar",
    ]) else {
        return;
    };
    let (prismite, marvin) = (ids[0], ids[2]);
    engine::game::layers::evaluate_layers(runner.state_mut());
    let twin = runner.state().objects[&prismite].abilities[0].clone();
    runner
        .state_mut()
        .objects
        .get_mut(&marvin)
        .unwrap()
        .abilities = vec![twin.clone(), twin].into();
    let [first, second] = [0, 1].map(|ability_index| GameAction::ActivateAbility {
        source_id: marvin,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    });
    act(&mut runner, first.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&first),
        "reach: the first {{2}} opens its payment window"
    );

    act(&mut runner, second.clone());

    assert_eq!(
        suspended(runner.state()),
        [second.clone(), first.clone()],
        "the second {{2}} opens its window inside the first's"
    );
    assert_refused(&mut runner, &first);
    assert_refused(&mut runner, &second);

    act(&mut runner, GameAction::CancelCast);

    let state = runner.state();
    assert_eq!(suspended(state), std::slice::from_ref(&first));
    assert_eq!(trace(state), [first]);
    assert_eq!(state.objects[&marvin].abilities.len(), 2);
}

/// Prismite ("{2}: Add one mana of any color.") with `other` as the only other mana source, and
/// a Grizzly Bears beside it and in hand.
fn prismite_board(other: &str) -> Option<(GameRunner, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    scenario.add_real_card(P0, other, Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    Some((scenario.build(), prismite))
}

/// Activates Prismite's {2} ability and requires the engine to refuse it: no payment window, no
/// mana, and every object where it stood.
fn assert_no_window_for(runner: &mut GameRunner, prismite: ObjectId) {
    let begun = mana_costed(runner.state(), prismite);
    let zones = |state: &GameState| {
        let mut zones: Vec<(ObjectId, Zone, bool)> = state
            .objects
            .values()
            .map(|obj| (obj.id, obj.zone, obj.tapped))
            .collect();
        zones.sort_by_key(|(id, ..)| *id);
        zones
    };
    let before = zones(runner.state());
    assert!(
        runner.act(begun.clone()).is_err(),
        "{begun:?} is refused: {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no window stands: {:?}",
        runner.state().waiting_for
    );
    assert!(suspended(runner.state()).is_empty(), "nothing is suspended");
    assert_eq!(pool_total(runner.state()), 0, "no mana was made");
    assert_eq!(zones(runner.state()), before, "nothing moved or tapped");
}

/// CR 304.5 + CR 605.3a (#10190 sixth review): the window Prismite's {2} would open is not
/// priority, so Lion's Eye Diamond ("Discard your hand, Sacrifice this artifact: Add three mana of
/// any one color. Activate only as an instant.") can't be activated in it, even though P0 holds
/// priority as Prismite is activated. With the Diamond as the only other source, no window opens
/// and the activation is refused.
#[test]
fn lions_eye_diamond_opens_no_window_for_prismite() {
    let Some((mut runner, prismite)) = prismite_board("Lion's Eye Diamond") else {
        return;
    };
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: P0 holds priority"
    );
    assert_no_window_for(&mut runner, prismite);
}

/// CR 106.6 (#10190 sixth review): Food Chain's mana ("Spend this mana only to cast creature
/// spells.") can't pay Prismite's {2}, so no window opens for it and the activation is refused.
/// Grand Architect's artifact-only mana can, so its window opens
/// (`a_suspended_mana_ability_cannot_be_activated_again`).
#[test]
fn food_chain_opens_no_window_for_prismite() {
    let Some((mut runner, prismite)) = prismite_board("Food Chain") else {
        return;
    };
    assert_no_window_for(&mut runner, prismite);
}

/// CR 605.3a (#10190 sixth review): the positive control of the two refusals above. Grand
/// Architect ("Tap an untapped blue creature you control: Add {C}{C}. Spend this mana only to
/// cast artifact spells or activate abilities of artifacts.") can pay Prismite's {2}, so the window
/// opens and settles with Prismite's color.
#[test]
fn grand_architect_opens_prismites_window() {
    let Some((mut runner, prismite)) = prismite_board("Grand Architect") else {
        return;
    };
    let architect = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Grand Architect")
        .expect("the Architect");
    let begun = mana_costed(runner.state(), prismite);
    act(&mut runner, begun.clone());
    assert_eq!(
        suspended(runner.state()),
        std::slice::from_ref(&begun),
        "Prismite's {{2}} opens its payment window"
    );
    tap_architect(&mut runner, architect);
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        1
    );
}

const QUICKSILVER_ELEMENTAL: &str = "{U}: This creature gains all activated abilities of target creature until end of turn. (If any of the abilities use that creature's name, use this creature's name instead.)\nYou may spend blue mana as though it were mana of any color to pay the activation costs of this creature's abilities.";

#[test]
fn quicksilver_elemental_pays_only_its_own_activation_with_blue() {
    use engine::game::casting::{activated_ability_definitions, can_activate_ability_now};
    use engine::types::mana::ManaUnit;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let dragon = scenario
        .add_creature_from_oracle(
            P0,
            "Shivan Dragon",
            5,
            5,
            "Flying\n{R}: This creature gets +1/+0 until end of turn.",
        )
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, elemental, false, vec![])],
    );
    let mut runner = scenario.build();
    let copy_index = ability(runner.state(), elemental, false);
    let dragon_index = ability(runner.state(), dragon, false);
    runner
        .activate(elemental, copy_index)
        .target_object(dragon)
        .resolve();
    assert!(runner.state().stack.is_empty());
    assert_eq!(pool_total(runner.state()), 0);
    let acquired = activated_ability_definitions(runner.state(), elemental)
        .into_iter()
        .find(|(idx, def)| *idx != copy_index && def.kind == AbilityKind::Activated)
        .expect("Dragon's activation was granted to the Elemental")
        .0;
    let _ = runner
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Green, elemental, false, vec![]));
    assert!(!can_activate_ability_now(
        runner.state(),
        P0,
        elemental,
        acquired
    ));
    assert_refused(
        &mut runner,
        &GameAction::ActivateAbility {
            source_id: elemental,
            ability_index: acquired,
            payment_mode: CastPaymentMode::Auto,
        },
    );

    let _ = runner
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Blue, elemental, false, vec![]));
    assert!(!can_activate_ability_now(
        runner.state(),
        P0,
        dragon,
        dragon_index
    ));
    assert_refused(
        &mut runner,
        &GameAction::ActivateAbility {
            source_id: dragon,
            ability_index: dragon_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let mut dragon_control = GameRunner::from_state(runner.state().clone());
    add_test_mana(&mut dragon_control, P0, dragon, &[ManaType::Red]);
    dragon_control.activate(dragon, dragon_index).resolve();
    assert_eq!(pool(dragon_control.state()), pool(runner.state()));
    assert_eq!(
        dragon_control.state().objects[&dragon].power(Reader::Outside),
        Some(6)
    );
    assert!(dragon_control.state().stack.is_empty() && at_priority(dragon_control.state()));

    assert!(can_activate_ability_now(
        runner.state(),
        P0,
        elemental,
        acquired
    ));
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: elemental,
            ability_index: acquired,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let pip = |color| {
        runner.state().players[P0.0 as usize]
            .mana_pool
            .units()
            .find(|unit| unit.color == color)
            .expect("the seeded mana is in the pool")
            .pip_id
    };
    let blue = pip(ManaType::Blue);
    let green = pip(ManaType::Green);
    assert_refused(&mut runner, &GameAction::SpendPoolMana { pip_id: green });
    act(&mut runner, GameAction::SpendPoolMana { pip_id: blue });
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().stack.len(), 1);
    while !runner.state().stack.is_empty() {
        act(&mut runner, GameAction::PassPriority);
    }
    assert!(at_priority(runner.state()));
    assert_eq!(
        runner.state().objects[&elemental].power(Reader::Outside),
        Some(4)
    );
    assert_eq!(
        runner.state().objects[&dragon].power(Reader::Outside),
        Some(5)
    );
    let pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(pool.total(), 1);
    assert_eq!(pool.count_where(|unit| unit.color == ManaType::Green), 1);
}

#[test]
fn quicksilver_elemental_counts_each_flexible_mana_unit_once() {
    use engine::game::casting::{activated_ability_definitions, can_activate_ability_now};
    use engine::types::mana::ManaUnit;

    for (wider_concession, auto_tap) in [(false, false), (true, false), (false, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let elemental = scenario
            .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
            .id();
        let donor = scenario
            .add_creature_from_oracle(
                P0,
                "Jetmir's Fixer",
                2,
                2,
                "{R}{G}: This creature gets +1/+1 until end of turn. If mana from a Treasure was spent to activate this ability, put a +1/+1 counter on this creature instead.",
            )
            .with_subtypes(vec!["Cat", "Warrior"])
            .with_color(vec![ManaColor::Red, ManaColor::Green])
            .id();
        if wider_concession {
            scenario.add_artifact_from_oracle(
                P0,
                "Chromatic Orrery",
                "You may spend mana as though it were mana of any color.",
            );
        }
        let island = auto_tap.then(|| scenario.add_basic_land(P0, ManaColor::Blue));
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Blue, elemental, false, vec![])],
        );
        let mut runner = scenario.build();
        let copy_index = ability(runner.state(), elemental, false);
        runner
            .activate(elemental, copy_index)
            .target_object(donor)
            .resolve();
        assert_eq!(pool_total(runner.state()), 0);
        let acquired = activated_ability_definitions(runner.state(), elemental)
            .into_iter()
            .find(|(idx, def)| *idx != copy_index && def.kind == AbilityKind::Activated)
            .expect("the two-color activation was granted to the Elemental")
            .0;

        for color in [ManaType::Blue, ManaType::Black] {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(color, elemental, false, vec![]));
        }
        assert_eq!(
            can_activate_ability_now(runner.state(), P0, elemental, acquired),
            wider_concession || auto_tap,
            "the floating blue mana needs either the wider concession or another blue source"
        );
        if !wider_concession && !auto_tap {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(ManaType::Blue, elemental, false, vec![]));
        }
        let outcome = runner.activate(elemental, acquired).resolve();
        outcome.assert_power_toughness(elemental, 4, 5);
        assert!(outcome.state().stack.is_empty());
        let expected = if wider_concession {
            vec![]
        } else {
            vec![(ManaType::Black, 1)]
        };
        assert_eq!(pool(outcome.state()), expected);
        if let Some(island) = island {
            assert!(outcome.state().objects[&island].tapped);
        }
    }
}

fn add_goldhound(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(
            P0,
            "Goldhound",
            1,
            1,
            "First strike\nMenace (This creature can't be blocked except by two or more creatures.)\n{T}, Sacrifice this creature: Add one mana of any color.",
        )
        .as_artifact_creature()
        .with_subtypes(vec!["Treasure", "Dog"])
        .with_color(vec![ManaColor::Red])
        .id()
}

fn mana_pip_from(state: &GameState, source: ObjectId) -> engine::types::mana::ManaPipId {
    state.players[P0.0 as usize]
        .mana_pool
        .units()
        .find(|unit| unit.source_id == source)
        .expect("source produced a pool unit")
        .pip_id
}

struct QuicksilverFixer {
    runner: GameRunner,
    elemental: ObjectId,
    acquired: usize,
    island: ObjectId,
    mountain: ObjectId,
    goldhound: Option<ObjectId>,
}

fn add_quicksilver_fixer(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let fixer = scenario
        .add_creature_from_oracle(
            P0,
            "Jetmir's Fixer",
            2,
            2,
            "{R}{G}: This creature gets +1/+1 until end of turn. If mana from a Treasure was spent to activate this ability, put a +1/+1 counter on this creature instead.",
        )
        .with_subtypes(vec!["Cat", "Warrior"])
        .with_color(vec![ManaColor::Red, ManaColor::Green])
        .id();
    (elemental, fixer)
}

fn copy_quicksilver_ability(
    runner: &mut GameRunner,
    elemental: ObjectId,
    target: ObjectId,
) -> usize {
    use engine::game::casting::activated_ability_definitions;

    let copy_index = ability(runner.state(), elemental, false);
    runner
        .activate(elemental, copy_index)
        .target_object(target)
        .resolve();
    assert_eq!(pool_total(runner.state()), 0);
    activated_ability_definitions(runner.state(), elemental)
        .into_iter()
        .find(|(index, definition)| {
            *index != copy_index && definition.kind == AbilityKind::Activated
        })
        .expect("the target's ability was granted")
        .0
}

fn quicksilver_fixer(include_goldhound: bool) -> QuicksilverFixer {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (elemental, fixer) = add_quicksilver_fixer(&mut scenario);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let goldhound = include_goldhound.then(|| add_goldhound(&mut scenario));
    let mut runner = scenario.build();
    add_test_mana(&mut runner, P0, elemental, &[ManaType::Blue]);
    let acquired = copy_quicksilver_ability(&mut runner, elemental, fixer);
    QuicksilverFixer {
        runner,
        elemental,
        acquired,
        island,
        mountain,
        goldhound,
    }
}

#[test]
fn quicksilver_elemental_auto_assigns_island_blue_to_green() {
    let QuicksilverFixer {
        mut runner,
        elemental,
        acquired,
        island,
        mountain,
        ..
    } = quicksilver_fixer(false);
    let tap_island = land_tap(runner.state(), island).expect("Island can produce blue");
    act(&mut runner, tap_island);
    assert_eq!(pool(runner.state()), vec![(ManaType::Blue, 1)]);
    let activation = GameAction::ActivateAbility {
        source_id: elemental,
        ability_index: acquired,
        payment_mode: CastPaymentMode::Auto,
    };
    // CR 609.4b: blue can cover green while the Mountain covers red.
    assert!(legal_actions(runner.state()).contains(&activation));
    act(&mut runner, activation);
    assert!(runner.state().objects[&mountain].tapped);
    assert_eq!(pool_total(runner.state()), 0);
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&elemental].power(Reader::Outside),
        Some(4)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn quicksilver_elemental_manual_payment_keeps_the_pinned_treasure() {
    let QuicksilverFixer {
        mut runner,
        elemental,
        acquired,
        island,
        mountain,
        goldhound,
    } = quicksilver_fixer(true);
    let goldhound = goldhound.expect("the manual fixture includes a Goldhound");
    for land in [island, mountain] {
        let tap = land_tap(runner.state(), land).expect("the land can produce mana");
        act(&mut runner, tap);
    }
    activate(&mut runner, goldhound, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    act(&mut runner, color(ManaType::Red));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .units()
            .map(|unit| unit.source_id)
            .collect::<Vec<_>>(),
        [island, mountain, goldhound],
    );

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: elemental,
            ability_index: acquired,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    for source in [island, goldhound] {
        let pip_id = mana_pip_from(runner.state(), source);
        act(&mut runner, GameAction::SpendPoolMana { pip_id });
    }
    let mountain_red = mana_pip_from(runner.state(), mountain);
    act(&mut runner, GameAction::PassPriority);
    // CR 118.3a + CR 609.4b: the pinned Treasure red actually pays red.
    assert!(runner.state().players[0]
        .mana_pool
        .contains_pip(mountain_red));
    assert_eq!(pool_total(runner.state()), 1);
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&elemental]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn quicksilver_elemental_auto_uses_both_boilerworks_units() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (elemental, fixer) = add_quicksilver_fixer(&mut scenario);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let boilerworks = scenario
        .add_land_from_oracle(
            P0,
            "Izzet Boilerworks",
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {U}{R}.",
        )
        .id();
    let goldhound = add_goldhound(&mut scenario);
    let mut runner = scenario.build();
    let tap_island = land_tap(runner.state(), island).expect("Island can produce blue");
    act(&mut runner, tap_island);
    let acquired = copy_quicksilver_ability(&mut runner, elemental, fixer);
    assert!(runner.state().objects[&island].tapped);
    assert!(!runner.state().objects[&boilerworks].tapped);
    assert!(!runner.state().objects[&goldhound].tapped);

    let activation = GameAction::ActivateAbility {
        source_id: elemental,
        ability_index: acquired,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(legal_actions(runner.state()).contains(&activation));
    act(&mut runner, activation);
    assert!(runner.state().objects[&boilerworks].tapped);
    assert!(runner.state().battlefield.contains(&goldhound));
    assert!(!runner.state().objects[&goldhound].tapped);
    assert_eq!(pool_total(runner.state()), 0);
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&elemental].power(Reader::Outside),
        Some(4)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn quicksilver_elemental_auto_reserves_aqueduct_blue_for_green() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (elemental, fixer) = add_quicksilver_fixer(&mut scenario);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let aqueduct = scenario
        .add_land_from_oracle(
            P0,
            "Dimir Aqueduct",
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {U}{B}.",
        )
        .id();
    let mut runner = scenario.build();
    let tap_island = land_tap(runner.state(), island).expect("Island can produce blue");
    act(&mut runner, tap_island);
    let acquired = copy_quicksilver_ability(&mut runner, elemental, fixer);
    assert!(runner.state().objects[&island].tapped);
    assert!(!runner.state().objects[&aqueduct].tapped);
    assert!(!runner.state().objects[&mountain].tapped);

    let activation = GameAction::ActivateAbility {
        source_id: elemental,
        ability_index: acquired,
        payment_mode: CastPaymentMode::Auto,
    };
    // CR 609.4b: Aqueduct's blue can pay for green while Mountain pays for red.
    assert!(
        legal_actions(runner.state()).contains(&activation),
        "Auto should offer the acquired pump with Aqueduct and Mountain"
    );
    act(&mut runner, activation);
    assert!(runner.state().objects[&aqueduct].tapped);
    assert!(runner.state().objects[&mountain].tapped);
    assert_eq!(pool(runner.state()), vec![(ManaType::Black, 1)]);
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&elemental].power(Reader::Outside),
        Some(4)
    );
    assert_eq!(
        runner.state().objects[&elemental].toughness(Reader::Outside),
        Some(5)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn quicksilver_elemental_manual_spends_pinned_pair_on_tazri_hybrid() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let tazri = scenario
        .add_creature_from_oracle(
            P0,
            "Tazri, Beacon of Unity",
            4,
            6,
            "This spell costs {1} less to cast for each creature in your party.\n{2/U}{2/B}{2/R}{2/G}: Look at the top six cards of your library. You may reveal up to two Cleric, Rogue, Warrior, Wizard, and/or Ally cards from among them and put them into your hand. Put the rest on the bottom of your library in a random order.",
        )
        .id();
    let copy_island = scenario.add_basic_land(P0, ManaColor::Blue);
    let islands: [_; 4] = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::Blue));
    let ring = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .id();
    let mut runner = scenario.build();

    let tap_island = land_tap(runner.state(), copy_island).expect("Island can produce blue");
    act(&mut runner, tap_island);
    let acquired = copy_quicksilver_ability(&mut runner, elemental, tazri);
    for island in islands {
        let tap = land_tap(runner.state(), island).expect("Island can produce blue");
        act(&mut runner, tap);
    }
    activate(&mut runner, ring, true);
    assert_eq!(
        pool(runner.state()),
        vec![(ManaType::Blue, 4), (ManaType::Colorless, 2)]
    );
    let pins: Vec<_> = runner.state().players[0]
        .mana_pool
        .units()
        .filter(|unit| unit.source_id == ring)
        .map(|unit| unit.pip_id)
        .collect();
    assert_eq!(pins.len(), 2);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: elemental,
            ability_index: acquired,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    for &pip_id in &pins {
        act(&mut runner, GameAction::SpendPoolMana { pip_id });
    }
    assert_eq!(
        runner
            .state()
            .pending_cast
            .as_ref()
            .expect("the activation is awaiting payment")
            .pinned_pool_units,
        pins,
    );
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(pins
        .iter()
        .all(|&pip| !runner.state().players[0].mana_pool.contains_pip(pip)));
    assert_eq!(pool(runner.state()), vec![(ManaType::Blue, 1)]);
}

const MASKWOOD_NEXUS: &str = "Creatures you control are every creature type. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.\n{3}, {T}: Create a 2/2 blue Shapeshifter creature token with changeling. (It is every creature type.)";
const GRELL_PHILOSOPHER: &str = "Aberrant Tinkering — When this creature enters and at the beginning of your upkeep, each Horror you control gains all activated abilities of target artifact an opponent controls until end of turn. You may spend blue mana as though it were mana of any color to activate those abilities.";
const FIRE_NATION_TURRET: &str = "At the beginning of combat on your turn, up to one target creature gets +2/+0 and gains firebending 2 until end of turn.\n{R}: Put a charge counter on this artifact.\nRemove fifty charge counters from this artifact: It deals 50 damage to any target.";
const TRANSMOGRANT_ALTAR: &str = "{B}, {T}, Sacrifice a creature: Add {C}{C}{C}.\n{2}, {T}, Sacrifice a creature: Create a 3/3 colorless Zombie artifact creature token. Activate only as a sorcery.";

fn grell_in_hand(scenario: &mut GameScenario) -> ObjectId {
    use engine::types::mana::{ManaCost, ManaCostShard};

    scenario
        .add_creature_to_hand_from_oracle(P0, "Grell Philosopher", 1, 4, GRELL_PHILOSOPHER)
        .with_subtypes(vec!["Horror", "Wizard"])
        .from_oracle_text(GRELL_PHILOSOPHER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id()
}

fn add_test_mana(
    runner: &mut GameRunner,
    player: engine::types::PlayerId,
    source: ObjectId,
    types: &[ManaType],
) {
    use engine::types::mana::ManaUnit;
    for &kind in types {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(kind, source, false, vec![]));
    }
}

fn cast_grell_and_target(runner: &mut GameRunner, grell: ObjectId, donor: ObjectId) {
    use engine::types::ability::TargetRef;

    add_test_mana(
        runner,
        P0,
        grell,
        &[ManaType::Blue, ManaType::Colorless, ManaType::Colorless],
    );
    let card_id = runner.state().objects[&grell].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: grell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donor)),
        },
    );
    runner.pass_both_players();
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn grell_manual_payment_view_keeps_krajs_announced_altar_grant() {
    use engine::game::derived_views::derive_filtered_views;
    use engine::game::scenario::P1;
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::ability::TargetRef;
    use engine::types::mana::ManaCost;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kraj = scenario
        .add_creature_from_oracle(
            P0,
            "Experiment Kraj",
            4,
            6,
            "Experiment Kraj has all activated abilities of each other creature with a +1/+1 counter on it.\n{T}: Put a +1/+1 counter on target creature.",
        )
        .as_legendary()
        .with_subtypes(vec!["Ooze", "Mutant"])
        .with_color(vec![ManaColor::Green, ManaColor::Blue])
        .id();
    let goldhounds = [add_goldhound(&mut scenario), add_goldhound(&mut scenario)];
    let cantor = scenario
        .add_creature_from_oracle(
            P0,
            "Wild Cantor",
            1,
            1,
            "({R/G} can be paid with either {R} or {G}.)\nSacrifice this creature: Add one mana of any color.",
        )
        .with_subtypes(vec!["Human", "Druid"])
        .with_color(vec![ManaColor::Red, ManaColor::Green])
        .id();
    let mana_sources = [goldhounds[0], goldhounds[1], cantor];
    for source in mana_sources {
        scenario.with_counter(source, CounterType::Plus1Plus1, 1);
    }
    let changeling = scenario
        .add_creature(P0, "Amoeboid Changeling", 1, 1)
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text_with_keywords(
            &["Changeling"],
            "{T}: Target creature gains all creature types until end of turn.\n{T}: Target creature loses all creature types until end of turn.",
        )
        .id();
    let grell = grell_in_hand(&mut scenario);
    let altar = scenario
        .add_artifact_from_oracle(P1, "Transmogrant Altar", TRANSMOGRANT_ALTAR)
        .id();
    scenario.add_artifact_from_oracle(P1, "Fire Nation Turret", FIRE_NATION_TURRET);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        ["Dog", "Horror", "Mutant", "Ooze", "Treasure", "Wizard"]
            .map(str::to_owned)
            .to_vec();

    // CR 613.8a: give Kraj the Horror type without giving it to the countered
    // donors, so Kraj's copied abilities do not depend on Grell's grant.
    activate(&mut runner, changeling, false);
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(kraj)),
        },
    );
    runner.pass_both_players();
    cast_grell_and_target(&mut runner, grell, altar);

    let ability_index = runner.state().objects[&kraj]
        .abilities
        .iter()
        .position(|definition| {
            is_mana_ability(definition) && definition.activation_mana_spend_concession.is_some()
        })
        .expect("Kraj gained the Altar mana ability");
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: kraj,
            ability_index,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost { player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, .. }
            if choices.contains(&grell)
    ));
    act(&mut runner, GameAction::SelectCards { cards: vec![grell] });
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaAbilityManaPayment { player: P0, .. }
    ));
    for source in mana_sources {
        activate(&mut runner, source, true);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player: P0, .. }
        ));
        act(&mut runner, color(ManaType::Blue));
        assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { player: P0, .. }
        ));
    }
    assert!(runner.state().objects[&kraj]
        .abilities
        .get(ability_index)
        .is_none_or(|definition| definition.activation_mana_spend_concession.is_none()));
    let pip_id = mana_pip_from(runner.state(), goldhounds[0]);
    act(&mut runner, GameAction::SpendPoolMana { pip_id });

    // CR 611.2c + CR 605.3b: the grant survives the slot change during payment.
    let filtered = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::ManaAbilityManaPayment {
        pending_mana_ability,
        ..
    } = &filtered.waiting_for
    else {
        panic!("the filtered state must retain the payment window");
    };
    assert!(pending_mana_ability.granted_activation_payment.is_none());
    let views = derive_filtered_views(runner.state(), &filtered, Some(P0));
    assert_eq!(views.pending_payment_remaining, Some(ManaCost::NoCost));
    let opponent = filter_state_for_viewer(runner.state(), P1);
    let views = derive_filtered_views(runner.state(), &opponent, Some(P1));
    assert_eq!(views.pending_payment_remaining, None);
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().objects[&grell].zone, Zone::Graveyard);
    assert_eq!(
        pool(runner.state()),
        vec![(ManaType::Blue, 2), (ManaType::Colorless, 3)]
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn grell_philosopher_rechecks_restricted_mana_after_nexus_leaves() {
    use engine::game::scenario::P1;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_color(vec![ManaColor::Green])
        .id();
    let nexus = scenario
        .add_artifact_from_oracle(P0, "Maskwood Nexus", MASKWOOD_NEXUS)
        .id();
    let smokebraider = scenario
        .add_creature_from_oracle(
            P0,
            "Smokebraider",
            1,
            1,
            "{T}: Add two mana in any combination of colors. Spend this mana only to cast Elemental spells or activate abilities of Elementals.",
        )
        .with_subtypes(vec!["Elemental", "Shaman"])
        .with_color(vec![ManaColor::Red])
        .id();
    let ironworks = scenario
        .add_artifact_from_oracle(
            P0,
            "Krark-Clan Ironworks",
            "Sacrifice an artifact: Add {C}{C}.",
        )
        .id();
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let grell = grell_in_hand(&mut scenario);
    let turret = scenario
        .add_artifact_from_oracle(P1, "Fire Nation Turret", FIRE_NATION_TURRET)
        .id();

    let altar = scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", "Sacrifice a creature: Add {C}{C}.")
        .id();

    scenario.add_artifact_from_oracle(P1, "Transmogrant Altar", TRANSMOGRANT_ALTAR);
    let mut runner = scenario.build();
    // Keep Island out of the auto-tapper until the test supplies its mana.
    set_tapped(&mut runner, island);
    runner.state_mut().all_creature_types = ["Bear", "Elemental", "Horror", "Shaman", "Wizard"]
        .map(str::to_owned)
        .to_vec();
    cast_grell_and_target(&mut runner, grell, turret);
    let ability_index = ability(runner.state(), bears, false);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: bears,
            ability_index,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    activate(&mut runner, smokebraider, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor {
            player: P0,
            choice: engine::types::game_state::ManaChoicePrompt::AnyCombination { count: 2, .. },
            ..
        }
    ));
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(vec![ManaType::Blue, ManaType::Blue]),
            count: 1,
        },
    );
    let smokebraider_blue = runner.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .find(|unit| unit.source_id == smokebraider && unit.color == ManaType::Blue)
        .expect("Smokebraider's blue mana");
    assert!(!smokebraider_blue.restrictions.is_empty());
    let restricted_pip = smokebraider_blue.pip_id;
    act(
        &mut runner,
        GameAction::SpendPoolMana {
            pip_id: restricted_pip,
        },
    );

    let mut nexus_present = GameRunner::from_state(runner.state().clone());
    act(&mut nexus_present, GameAction::PassPriority);
    assert_eq!(nexus_present.state().stack.len(), 1);
    assert!(!nexus_present.state().players[P0.0 as usize]
        .mana_pool
        .contains_pip(restricted_pip));

    // CR 608.2h: this sibling leaves the battlefield while still an Elemental.
    let mut departed = GameRunner::from_state(runner.state().clone());
    assert!(departed.state().objects[&bears]
        .card_types
        .subtypes
        .iter()
        .any(|ty| ty == "Elemental"));
    activate(&mut departed, altar, true);
    assert!(matches!(
        &departed.state().waiting_for,
        WaitingFor::PayCost { player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, .. }
            if choices.contains(&bears)
    ));
    act(
        &mut departed,
        GameAction::SelectCards { cards: vec![bears] },
    );
    assert_eq!(departed.state().objects[&bears].zone, Zone::Graveyard);

    for (runner, expected_restricted_debit) in [(&mut runner, false), (&mut departed, true)] {
        activate(runner, ironworks, true);
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, .. }
                if choices.contains(&nexus)
        ));
        act(runner, GameAction::SelectCards { cards: vec![nexus] });
        assert_eq!(runner.state().objects[&nexus].zone, Zone::Graveyard);
        let WaitingFor::ManaPayment { player: P0, .. } = runner.state().waiting_for else {
            panic!("nested mana ability must return to the original payment");
        };
        assert!(runner
            .state()
            .pending_cast
            .as_ref()
            .unwrap()
            .pinned_pool_units
            .contains(&restricted_pip));
        assert!(!runner.state().objects[&bears]
            .card_types
            .subtypes
            .iter()
            .any(|ty| ty == "Elemental"));

        // CR 106.6 + CR 609.4b: the concession changes which color can pay.
        // Smokebraider's restriction still reads the source's subtype.
        if !expected_restricted_debit {
            let fresh_pip = runner.state().players[P0.0 as usize]
                .mana_pool
                .units()
                .find(|unit| unit.source_id == smokebraider && unit.pip_id != restricted_pip)
                .expect("Smokebraider's other blue pip remains unpinned")
                .pip_id;
            assert_refused(runner, &GameAction::SpendPoolMana { pip_id: fresh_pip });
            assert_refused(runner, &GameAction::PassPriority);
            assert!(runner.state().players[P0.0 as usize]
                .mana_pool
                .contains_pip(restricted_pip));
        }
        add_test_mana(runner, P0, island, &[ManaType::Blue]);
        let unrestricted_pip = mana_pip_from(runner.state(), island);
        act(runner, GameAction::PassPriority);
        assert_eq!(runner.state().stack.len(), 1);
        let pool = &runner.state().players[P0.0 as usize].mana_pool;
        assert_eq!(
            pool.contains_pip(restricted_pip),
            !expected_restricted_debit
        );
        assert_eq!(
            pool.contains_pip(unrestricted_pip),
            expected_restricted_debit
        );
        assert_eq!(
            pool.count_where(|unit| unit.source_id == smokebraider),
            if expected_restricted_debit { 1 } else { 2 }
        );
        runner.pass_both_players();
        if !expected_restricted_debit {
            // CR 611.2c: the Bears retain the grant after ceasing to be a Horror.
            assert_eq!(
                runner.state().objects[&bears]
                    .counters(Reader::Outside)
                    .get(&CounterType::Generic("charge".into())),
                Some(&1)
            );
        }
        assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
    }
}

#[test]
fn grell_philosopher_concession_follows_ordinary_and_inline_granted_abilities() {
    use engine::game::casting::{activated_ability_definitions, can_activate_ability_now};
    use engine::game::scenario::P1;
    use engine::types::ability::Effect;
    use engine::types::mana::{ManaCost, ManaCostShard};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let horror = scenario
        .add_creature_from_oracle(
            P0,
            "Fetid Horror",
            1,
            2,
            "{B}: This creature gets +1/+1 until end of turn.",
        )
        .with_subtypes(vec!["Shade", "Horror"])
        .id();
    let grell = grell_in_hand(&mut scenario);
    let second = grell_in_hand(&mut scenario);
    let turret = scenario
        .add_artifact_from_oracle(P1, "Fire Nation Turret", FIRE_NATION_TURRET)
        .id();
    let altar = scenario
        .add_artifact_from_oracle(P1, "Transmogrant Altar", TRANSMOGRANT_ALTAR)
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_library_top(P1, &["Island"]);
    let mut runner = scenario.build();
    let native = ability(runner.state(), horror, false);
    cast_grell_and_target(&mut runner, grell, turret);
    cast_grell_and_target(&mut runner, second, altar);
    let definitions = activated_ability_definitions(runner.state(), horror);
    let turret_index = definitions
        .iter()
        .find(|(_, def)| matches!(def.effect.as_ref(), Effect::PutCounter { .. }))
        .expect("Turret counter ability granted")
        .0;
    let altar_index = ability(runner.state(), horror, true);
    assert!(
        definitions.iter().any(|(_, def)| def
            .description
            .as_deref()
            .is_some_and(|text| text.contains("Zombie"))),
        "Altar's second ability is also installed"
    );

    let activation = |ability_index| GameAction::ActivateAbility {
        source_id: horror,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    };
    add_test_mana(&mut runner, P0, horror, &[ManaType::Green]);
    assert_refused(&mut runner, &activation(turret_index));
    let mut green_only = GameRunner::from_state(runner.state().clone());
    act(
        &mut green_only,
        GameAction::ActivateAbility {
            source_id: horror,
            ability_index: altar_index,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(
        matches!(&green_only.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, ..
    } if choices.contains(&grell))
    );
    act(
        &mut green_only,
        GameAction::SelectCards { cards: vec![grell] },
    );
    assert!(matches!(
        green_only.state().waiting_for,
        WaitingFor::ManaAbilityManaPayment { player: P0, .. }
    ));
    let green_pip = green_only.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .next()
        .expect("green is in the pool")
        .pip_id;
    assert_refused(
        &mut green_only,
        &GameAction::SpendPoolMana { pip_id: green_pip },
    );
    assert_refused(&mut green_only, &GameAction::PassPriority);
    assert_eq!(green_only.state().objects[&grell].zone, Zone::Battlefield);

    add_test_mana(&mut runner, P0, horror, &[ManaType::Blue, ManaType::Blue]);
    assert_refused(&mut runner, &activation(native));
    let mut native_control = GameRunner::from_state(runner.state().clone());
    add_test_mana(&mut native_control, P0, horror, &[ManaType::Black]);
    native_control.activate(horror, native).resolve();
    assert_eq!(pool(native_control.state()), pool(runner.state()));
    assert_eq!(
        native_control.state().objects[&horror].power(Reader::Outside),
        Some(2)
    );
    assert_eq!(
        native_control.state().objects[&horror].toughness(Reader::Outside),
        Some(3)
    );
    assert!(native_control.state().stack.is_empty() && at_priority(native_control.state()));

    let mut spell_attempt = GameRunner::from_state(runner.state().clone());
    let bolt_card_id = spell_attempt.state().objects[&bolt].card_id;
    act(
        &mut spell_attempt,
        GameAction::CastSpell {
            object_id: bolt,
            card_id: bolt_card_id,
            targets: vec![second],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    if matches!(
        spell_attempt.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut spell_attempt,
            GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Object(second)),
            },
        );
    }
    assert!(matches!(
        spell_attempt.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let blue_pip = spell_attempt.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .find(|unit| unit.color == ManaType::Blue)
        .expect("blue is in the pool")
        .pip_id;
    assert_refused(
        &mut spell_attempt,
        &GameAction::SpendPoolMana { pip_id: blue_pip },
    );
    assert!(can_activate_ability_now(
        runner.state(),
        P0,
        horror,
        turret_index,
    ));
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: horror,
            ability_index: turret_index,
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let blue_pip = runner.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .find(|unit| unit.color == ManaType::Blue)
        .expect("blue is available for the manual payment")
        .pip_id;
    act(&mut runner, GameAction::SpendPoolMana { pip_id: blue_pip });
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&horror]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".into())),
        Some(&1)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));

    // The first grant survives sacrificing its producer as a cost of the second.
    assert!(can_activate_ability_now(
        runner.state(),
        P0,
        horror,
        altar_index
    ));
    act(&mut runner, activation(altar_index));
    assert!(matches!(&runner.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, ..
    } if choices.contains(&grell)));
    act(&mut runner, GameAction::SelectCards { cards: vec![grell] });
    assert_eq!(runner.state().objects[&grell].zone, Zone::Graveyard);
    let pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(
        pool.count_where(|unit| unit.color == ManaType::Colorless),
        3
    );
    assert_eq!(pool.count_where(|unit| unit.color == ManaType::Blue), 0);
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));

    add_test_mana(&mut runner, P0, horror, &[ManaType::Blue]);
    runner.activate(horror, turret_index).resolve();
    assert_eq!(
        runner.state().objects[&horror]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".into())),
        Some(&2)
    );

    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner.declare_attackers(&[]).expect("skip combat");
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    runner.pass_both_players();
    assert_ne!(
        runner.state().active_player,
        P0,
        "the granting turn reached cleanup"
    );
    assert_eq!(
        activated_ability_definitions(runner.state(), horror).len(),
        1
    );
}

#[test]
fn grell_philosopher_does_not_enroll_an_identical_grant_from_another_source() {
    use engine::game::casting::{activated_ability_definitions, can_activate_ability_now};
    use engine::game::scenario::P1;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P0, "Maskwood Nexus", MASKWOOD_NEXUS);
    let kraj = scenario.add_creature_from_oracle(P0, "Experiment Kraj", 4, 6,
        "Experiment Kraj has all activated abilities of each other creature with a +1/+1 counter on it.\n{T}: Put a +1/+1 counter on target creature.")
        .with_subtypes(vec!["Ooze", "Mutant"])
        .id();
    let donor = scenario.add_creature_from_oracle(P1, "Furnace Hellkite", 5, 5,
        "Affinity for artifacts (This spell costs {1} less to cast for each artifact you control.)\nFlying\n{R}: This creature gets +1/+0 until end of turn.")
        .as_artifact_creature()
        .with_subtypes(vec!["Dragon"])
        .id();
    scenario.with_counter(donor, CounterType::Plus1Plus1, 1);
    scenario.add_artifact_from_oracle(P1, "Transmogrant Altar", TRANSMOGRANT_ALTAR);
    let grell = grell_in_hand(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Horror", "Mutant", "Ooze", "Wizard"]
        .map(str::to_owned)
        .to_vec();
    cast_grell_and_target(&mut runner, grell, donor);
    assert!(runner.state().objects[&kraj]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Horror"));
    let copies: Vec<_> = activated_ability_definitions(runner.state(), kraj)
        .into_iter()
        .filter(|(_, def)| {
            def.description
                .as_deref()
                .is_some_and(|text| text.contains("gets +1/+0"))
        })
        .collect();
    assert_eq!(
        copies.len(),
        2,
        "both identical grant bodies remain addressable"
    );
    let (qualified, unqualified): (Vec<_>, Vec<_>) = copies
        .into_iter()
        .partition(|(_, def)| def.activation_mana_spend_concession.is_some());
    assert_eq!(qualified.len(), 1);
    assert_eq!(unqualified.len(), 1);
    let qualified = qualified[0].0;
    let unqualified = unqualified[0].0;
    add_test_mana(&mut runner, P0, kraj, &[ManaType::Blue]);
    assert!(!can_activate_ability_now(
        runner.state(),
        P0,
        kraj,
        unqualified
    ));
    assert_refused(
        &mut runner,
        &GameAction::ActivateAbility {
            source_id: kraj,
            ability_index: unqualified,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let mut unqualified_control = GameRunner::from_state(runner.state().clone());
    add_test_mana(&mut unqualified_control, P0, kraj, &[ManaType::Red]);
    unqualified_control.activate(kraj, unqualified).resolve();
    assert_eq!(pool(unqualified_control.state()), pool(runner.state()));
    assert_eq!(
        unqualified_control.state().objects[&kraj].power(Reader::Outside),
        Some(5)
    );
    assert!(
        unqualified_control.state().stack.is_empty() && at_priority(unqualified_control.state())
    );

    runner.activate(kraj, qualified).resolve();
    assert_eq!(
        runner.state().objects[&kraj].power(Reader::Outside),
        Some(5)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}

#[test]
fn grell_philosopher_concession_keeps_the_original_beneficiary_after_control_changes() {
    use engine::game::casting::can_activate_ability_now;
    use engine::game::scenario::P1;
    use engine::types::mana::{ManaCost, ManaCostShard};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let horror = scenario
        .add_creature_from_oracle(
            P0,
            "Fetid Horror",
            1,
            2,
            "{B}: This creature gets +1/+1 until end of turn.",
        )
        .with_subtypes(vec!["Shade", "Horror"])
        .id();
    let grell = grell_in_hand(&mut scenario);
    let turret = scenario
        .add_artifact_from_oracle(P1, "Fire Nation Turret", FIRE_NATION_TURRET)
        .id();
    scenario.add_artifact_from_oracle(P1, "Transmogrant Altar", TRANSMOGRANT_ALTAR);
    let turn_against = scenario.add_spell_to_hand_from_oracle(
        P1,
        "Turn Against",
        true,
        "Devoid (This card has no color.)\nGain control of target creature until end of turn. Untap that creature. It gains haste until end of turn.",
    ).with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 4,
    }).id();
    let path = scenario
        .add_land_from_oracle(
            P0,
            "Homeward Path",
            "{T}: Add {C}.\n{T}: Each player gains control of all creatures they own.",
        )
        .id();
    let mut runner = scenario.build();
    cast_grell_and_target(&mut runner, grell, turret);
    let incarnation = runner.state().objects[&horror].incarnation;
    let grant_index = runner.state().objects[&horror]
        .abilities
        .iter()
        .position(|def| {
            matches!(
                def.effect.as_ref(),
                engine::types::ability::Effect::PutCounter { .. }
            )
        })
        .expect("Turret's colored activation");
    act(&mut runner, GameAction::PassPriority);
    add_test_mana(
        &mut runner,
        P1,
        turn_against,
        &[
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(turn_against).target_object(horror).resolve();
    assert_eq!(runner.state().objects[&horror].controller, P1);
    assert_eq!(runner.state().objects[&horror].incarnation, incarnation);
    act(&mut runner, GameAction::PassPriority);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    add_test_mana(&mut runner, P1, horror, &[ManaType::Blue]);
    assert!(!can_activate_ability_now(
        runner.state(),
        P1,
        horror,
        grant_index
    ));
    assert_refused(
        &mut runner,
        &GameAction::ActivateAbility {
            source_id: horror,
            ability_index: grant_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    add_test_mana(&mut runner, P1, horror, &[ManaType::Red]);
    runner.activate(horror, grant_index).resolve();
    assert_eq!(
        runner.state().objects[&horror]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".into())),
        Some(&1)
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let return_index = ability(runner.state(), path, false);
    runner.activate(path, return_index).resolve();
    assert_eq!(runner.state().objects[&horror].controller, P0);
    assert_eq!(runner.state().objects[&horror].incarnation, incarnation);
    add_test_mana(&mut runner, P0, horror, &[ManaType::Blue]);
    runner.activate(horror, grant_index).resolve();
    assert_eq!(
        runner.state().objects[&horror]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".into())),
        Some(&2)
    );
    assert!(runner.state().stack.is_empty() && at_priority(runner.state()));
}
