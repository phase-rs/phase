//! Issue #9006: Halo Fountain's "Untap <count> tapped ..." activation costs.
//!
//! Verbatim Oracle text (Scryfall SNC / MTGJSON AtomicCards 5.3.0+20261216):
//! - Halo Fountain: `{W}, {T}, Untap a tapped creature you control: Create a
//!   1/1 green and white Citizen creature token.` / `{W}{W}, {T}, Untap two
//!   tapped creatures you control: Draw a card.` / `{W}{W}{W}{W}{W}, {T},
//!   Untap fifteen tapped creatures you control: You win the game.`
//! - Crackleburr: `{U/R}{U/R}, {T}, Tap two untapped red creatures you control:
//!   This creature deals 3 damage to any target.` / `{U/R}{U/R}, {Q}, Untap two
//!   tapped blue creatures you control: Return target creature to its owner's
//!   hand. ({Q} is the untap symbol.)`
//! - Blossombind: `Enchant creature / When this Aura enters, tap enchanted
//!   creature. / Enchanted creature can't become untapped and can't have
//!   counters put on it.`
//! - Springleaf Drum: `{T}, Tap an untapped creature you control: Add one mana
//!   of any color.`
//! - Avacyn's Pilgrim: `{T}: Add {W}.`

use engine::ai_support::legal_actions;
use engine::game::cost_payability::AbilityCostPayability;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, ControllerRef, TapCreaturesRequirement, TapStateChange, TargetFilter, TargetRef,
    TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HALO_ORACLE: &str = "{W}, {T}, Untap a tapped creature you control: Create a 1/1 green and white Citizen creature token.\n{W}{W}, {T}, Untap two tapped creatures you control: Draw a card.\n{W}{W}{W}{W}{W}, {T}, Untap fifteen tapped creatures you control: You win the game.";
const CRACKLEBURR_ORACLE: &str = "{U/R}{U/R}, {T}, Tap two untapped red creatures you control: This creature deals 3 damage to any target.\n{U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return target creature to its owner's hand. ({Q} is the untap symbol.)";
const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";
const SPRINGLEAF_DRUM_ORACLE: &str =
    "{T}, Tap an untapped creature you control: Add one mana of any color.";
const AVACYN_PILGRIM_ORACLE: &str = "{T}: Add {W}.";
const LLANOWAR_ELVES_ORACLE: &str = "{T}: Add {G}.";
const PRINCESS_LUCREZIA_ORACLE: &str = "{T}: Add {U}.";
const APPRENTICE_WIZARD_ORACLE: &str = "{U}, {T}: Add {C}{C}{C}.";

fn white_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
        .collect()
}

fn blue_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
        .collect()
}

fn tap(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

fn tapped(state: &GameState, id: ObjectId) -> bool {
    state.objects[&id].tapped
}

fn offers(runner: &GameRunner, source: ObjectId, ability_index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: index,
                ..
            } if *source_id == source && *index == ability_index
        )
    })
}

fn add_halo(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Halo Fountain", HALO_ORACLE)
        .id()
}

fn add_creatures(scenario: &mut GameScenario, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|i| {
            scenario
                .add_creature(P0, &format!("Creature {i}"), 1, 1)
                .id()
        })
        .collect()
}

fn add_crackleburr(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Crackleburr", 2, 2, CRACKLEBURR_ORACLE)
        .with_subtypes(vec!["Elemental"])
        .with_color(vec![ManaColor::Blue, ManaColor::Red])
        .id()
}

fn add_blue_creature(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_creature(P0, name, 2, 2)
        .with_color(vec![ManaColor::Blue])
        .id()
}

fn citizen_count(runner: &GameRunner) -> usize {
    citizen_count_from_state(runner.state())
}

fn citizen_count_from_state(state: &engine::types::game_state::GameState) -> usize {
    state
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.name == "Citizen")
        .count()
}

fn resolve_priority(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority pass is accepted");
    }
    assert!(runner.state().stack.is_empty(), "stack resolved");
}

// ── R6: Halo Fountain end-to-end ───────────────────────────────────────────

#[test]
fn halo_fountain_untap_cost_creates_token() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let creature = add_creatures(&mut scenario, 1)[0];
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    tap(&mut runner, creature);
    assert!(offers(&runner, halo, 0), "Halo's first ability is offered");

    let outcome = runner.activate(halo, 0).pay_with(&[creature]).resolve();

    assert!(
        !tapped(runner.state(), creature),
        "CR 701.26b: the tapped creature untapped to pay the cost"
    );
    assert!(
        tapped(runner.state(), halo),
        "the {{T}} source paid its own cost"
    );
    let token = outcome
        .find_object(|obj| obj.is_token && obj.name == "Citizen")
        .expect("Halo Fountain created a Citizen token");
    let token_ref = &outcome.state().objects[&token];
    assert!(token_ref.zone == Zone::Battlefield);
    assert!(token_ref.color.contains(&ManaColor::Green));
    assert!(token_ref.color.contains(&ManaColor::White));
    assert_eq!(token_ref.power(Reader::Ability), Some(1));
    assert_eq!(token_ref.toughness(Reader::Ability), Some(1));
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
}

#[test]
fn halo_fountain_untap_two_draws() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let creatures = add_creatures(&mut scenario, 2);
    scenario.with_library_top(P0, &["Drawn Card"]);
    scenario.with_mana_pool(P0, white_mana(2));
    let mut runner = scenario.build();
    for &id in &creatures {
        tap(&mut runner, id);
    }
    let library_before = runner.state().players[0].library.len();
    let hand_before = runner.state().players[0].hand.len();
    assert!(offers(&runner, halo, 1), "Halo's second ability is offered");

    let outcome = runner.activate(halo, 1).pay_with(&creatures).resolve();

    assert!(creatures.iter().all(|&id| !tapped(runner.state(), id)));
    assert_eq!(
        outcome.state().players[0].hand.len(),
        hand_before + 1,
        "Halo's second ability drew a card"
    );
    assert_eq!(outcome.state().players[0].library.len(), library_before - 1);
}

#[test]
fn halo_fountain_untap_fifteen_wins() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let creatures = add_creatures(&mut scenario, 15);
    scenario.with_mana_pool(P0, white_mana(5));
    let mut runner = scenario.build();
    for &id in &creatures {
        tap(&mut runner, id);
    }
    assert!(offers(&runner, halo, 2), "Halo's third ability is offered");

    let outcome = runner.activate(halo, 2).pay_with(&creatures).resolve();

    assert!(
        matches!(
            &outcome.state().waiting_for,
            WaitingFor::GameOver { winner: Some(winner) } if *winner == P0
        ),
        "Halo's third ability wins the game, got {:?}",
        outcome.state().waiting_for
    );
    assert!(creatures.iter().all(|&id| !tapped(outcome.state(), id)));
}

#[test]
fn halo_fountain_count_thresholds_are_exact_and_untapped_excluded() {
    // 1 tapped creature: only the count-1 ability is offered.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let one = add_creatures(&mut scenario, 1);
    let untapped = add_creatures(&mut scenario, 1)[0];
    scenario.with_mana_pool(P0, white_mana(5));
    let mut runner = scenario.build();
    tap(&mut runner, one[0]);
    assert!(offers(&runner, halo, 0));
    assert!(!offers(&runner, halo, 1), "1 tapped cannot pay 'Untap two'");
    assert!(
        !offers(&runner, halo, 2),
        "1 tapped cannot pay 'Untap fifteen'"
    );

    // With two tapped creatures, the count-2 ability is offered and its
    // choice list excludes the untapped creature.
    let mut board = GameScenario::new();
    board.at_phase(Phase::PreCombatMain);
    let halo2 = add_halo(&mut board);
    let pair = add_creatures(&mut board, 2);
    let untapped2 = add_creatures(&mut board, 1)[0];
    board.with_mana_pool(P0, white_mana(2));
    let mut runner2 = board.build();
    for &id in &pair {
        tap(&mut runner2, id);
    }
    let result = runner2
        .act(GameAction::ActivateAbility {
            source_id: halo2,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("count-2 activation accepted");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        choices,
        count,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Untap PayCost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*count, 2);
    assert!(choices.contains(&pair[0]) && choices.contains(&pair[1]));
    assert!(
        !choices.contains(&untapped2),
        "only tapped creatures are offered"
    );
    assert!(runner2
        .act(GameAction::SelectCards {
            cards: vec![untapped2],
        })
        .is_err());
    let _ = untapped;

    // 14 tapped cannot pay fifteen; 15 can.
    let mut board2 = GameScenario::new();
    board2.at_phase(Phase::PreCombatMain);
    let halo3 = add_halo(&mut board2);
    let fourteen = add_creatures(&mut board2, 14);
    board2.with_mana_pool(P0, white_mana(5));
    let mut runner3 = board2.build();
    for &id in &fourteen {
        tap(&mut runner3, id);
    }
    assert!(offers(&runner3, halo3, 0));
    assert!(offers(&runner3, halo3, 1));
    assert!(
        !offers(&runner3, halo3, 2),
        "14 tapped cannot pay 'Untap fifteen'"
    );
}

#[test]
fn halo_fountain_manual_mana_before_cost_can_untap_mana_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let pilgrim = scenario
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    let mut runner = scenario.build();
    assert!(!tapped(runner.state(), pilgrim));
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "Avacyn's Pilgrim is a legal CR 601.2g route; legal actions: {actions:?}"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("CR 601.2g: manual activation with a mana-window route is accepted");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "manual activation opens the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
    assert!(runner.state().stack.is_empty());

    runner
        .act(GameAction::ActivateAbility {
            source_id: pilgrim,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Avacyn's Pilgrim for its {W} during the mana window");
    assert!(tapped(runner.state(), pilgrim));
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the manual mana payment");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "after the mana window the Untap cost prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&pilgrim),
        "the creature tapped for mana is now a legal untap choice"
    );

    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![pilgrim],
        })
        .expect("select the tapped mana creature to untap for the cost");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == pilgrim)
        ),
        "paying the untap cost emits PermanentUntapped"
    );
    assert!(!tapped(runner.state(), pilgrim));
    assert!(tapped(runner.state(), halo));
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "the token was created");
}

#[test]
fn halo_fountain_manual_without_mana_route_is_rejected_and_not_offered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    // No tapped creature, no creature mana ability: the mana window cannot
    // produce a legal untap selection.
    scenario.add_creature(P0, "Vanilla Bear", 2, 2);
    let mut runner = scenario.build();
    assert!(
        !legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "manual activation must not be offered without a legal tap-for-mana route"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct manual activation is rejected without a legal route"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
}

#[test]
fn halo_fountain_manual_wrong_color_mana_dork_is_rejected_and_not_offered() {
    // CR 118.3 + CR 601.2g: Llanowar Elves taps for {G}, never the {W} Halo's
    // first ability requires, so the mana window cannot pay the cost even
    // though tapping the Elf would produce a tapped creature to untap.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE);
    let mut runner = scenario.build();
    let actions = legal_actions(runner.state());
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "a green-only mana dork is not a CR 601.2g route for Halo's {{W}} cost; legal actions: {actions:?}"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct manual activation is rejected with only a wrong-color mana dork"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));

    // Paired positive on the same board shape with a white-producing dork.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let halo_positive = add_halo(&mut positive);
    positive.add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE);
    let mut positive_runner = positive.build();
    assert!(
        offers(&positive_runner, halo_positive, 0),
        "the white-producing Avacyn's Pilgrim route is offered"
    );
    let result = positive_runner
        .act(GameAction::ActivateAbility {
            source_id: halo_positive,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("white-producing route opens the manual mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
}

#[test]
fn halo_fountain_manual_tapped_source_route_is_rejected_and_not_offered() {
    // CR 107.5 + CR 118.3: Halo Fountain's `{T}` cost needs an untapped source,
    // so an untapped Avacyn's Pilgrim does not turn a tapped Halo into a legal
    // CR 601.2g Manual route.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE);
    let mut runner = scenario.build();
    tap(&mut runner, halo);
    let actions = legal_actions(runner.state());
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "a tapped Halo Fountain is not offered a Manual activation; legal actions: {actions:?}"
    );
    assert!(
        !offers(&runner, halo, 0),
        "a tapped Halo Fountain's first ability is not offered"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct Manual activation of a tapped Halo Fountain is rejected"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));

    // Paired positive: the same board with Halo untapped offers Manual and
    // opens the CR 601.2g ManaPayment window.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let halo_positive = add_halo(&mut positive);
    positive.add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE);
    let mut positive_runner = positive.build();
    assert!(offers(&positive_runner, halo_positive, 0));
    let result = positive_runner
        .act(GameAction::ActivateAbility {
            source_id: halo_positive,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("untapped Halo Fountain with a white dork accepts Manual activation");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
}

#[test]
fn halo_fountain_manual_springleaf_drum_route_taps_creature_for_untap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let drum = scenario
        .add_artifact_from_oracle(P0, "Springleaf Drum", SPRINGLEAF_DRUM_ORACLE)
        .id();
    let creature = add_creatures(&mut scenario, 1)[0];
    let mut runner = scenario.build();
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "Springleaf Drum's composite tap cost is a legal CR 601.2g route; legal actions: {actions:?}"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual Halo activation opens the mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
    let drum_actions = legal_actions(runner.state());
    assert!(
        drum_actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, .. } if *source_id == drum
        )),
        "Springleaf Drum is activatable during the mana window"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Springleaf Drum, tapping a creature");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Tap,
                ..
            },
        choices,
        count,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Springleaf Drum's tap-creature cost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*count, 1);
    assert!(
        choices.contains(&creature),
        "the creature is a legal Springleaf Drum tap cost choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("select the creature for the Drum tap cost");
    let WaitingFor::ChooseManaColor {
        choice: engine::types::game_state::ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Springleaf Drum's any-color prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(options.contains(&ManaType::White));
    assert!(tapped(runner.state(), drum), "Drum paid its own {{T}}");
    assert!(
        tapped(runner.state(), creature),
        "the creature was tapped for Drum"
    );
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("choose white mana from the Drum");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "after Drum produces white mana the Halo mana window resumes, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1,
        "Springleaf Drum produced the white mana Halo's cost needs"
    );
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the manual Halo mana payment");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "after the mana window Halo's Untap cost prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&creature),
        "the creature tapped for the Drum is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("select the creature to untap for Halo's cost");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == creature)
        ),
        "paying the untap cost emits PermanentUntapped"
    );
    assert!(!tapped(runner.state(), creature), "the creature untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "Halo's ability reached the stack at priority, got {:?}",
        result.waiting_for
    );
    resolve_priority(&mut runner);
    assert!(runner.state().stack.is_empty(), "the stack is empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution returned to priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_mana_cost_tapper_route_untaps_wizard() {
    // CR 601.2g: Apprentice Wizard's mana ability itself costs {U}, so the
    // legal window route is tap Island for {U}, pay {U} to tap the Wizard for
    // {C}{C}{C}, then pay Halo's {W}/{T}/Untap costs and untap the now-tapped
    // Wizard. Tapping the Island first does not increase the untap-eligible set.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let wizard = scenario
        .add_creature_from_oracle(P0, "Apprentice Wizard", 0, 1, APPRENTICE_WIZARD_ORACLE)
        .id();
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, payment_mode: CastPaymentMode::Manual }
                if *source_id == halo
        )),
        "Apprentice Wizard's mana-cost tap ability is a legal CR 601.2g route; legal actions: {actions:?}"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual Halo activation opens the mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );

    runner
        .act(GameAction::ActivateAbility {
            source_id: island,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Island for {U} during the mana window");
    assert!(tapped(runner.state(), island));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        1,
        "the Island produced {{U}}"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: wizard,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("pay {U} to activate Apprentice Wizard's {U}, {T} mana ability");
    assert!(
        tapped(runner.state(), wizard),
        "Apprentice Wizard tapped as its mana ability's {{T}} cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        0,
        "the {{U}} was spent on Apprentice Wizard's cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        3,
        "Apprentice Wizard produced three colorless mana"
    );

    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the manual Halo mana payment");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "after the mana window Halo's Untap cost prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&wizard),
        "the Wizard tapped for mana is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![wizard],
        })
        .expect("select the Wizard to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == wizard)
    ));
    assert!(!tapped(runner.state(), wizard), "the Wizard untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert!(
        tapped(runner.state(), plains),
        "the Plains paid Halo's {{W}} cost during the window"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        3,
        "the Wizard's unused colorless mana remains in the pool"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

// ── R5: stun-counter replacement and prevented untap ───────────────────────

#[test]
fn halo_fountain_stun_counter_selected_creature_removes_counter_and_pays() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let creature = add_creatures(&mut scenario, 1)[0];
    scenario.with_counter(creature, CounterType::Stun, 1);
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    tap(&mut runner, creature);
    assert!(
        offers(&runner, halo, 0),
        "stun counter creature is still a legal untap choice"
    );

    let outcome = runner.activate(halo, 0).pay_with(&[creature]).resolve();

    assert!(
        tapped(outcome.state(), creature),
        "CR 122.1d: stun counter replaces the untap, so the creature stays tapped"
    );
    assert_eq!(
        outcome.state().objects[&creature]
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0),
        0,
        "one stun counter was removed instead"
    );
    assert!(
        !outcome.events().iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == creature)
        ),
        "a replaced untap emits no PermanentUntapped for the creature"
    );
    assert_eq!(
        citizen_count_from_state(outcome.state()),
        1,
        "the ability still paid and resolved"
    );
}

#[test]
fn halo_fountain_prevented_candidate_not_offered_and_no_partial_payment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let warded = add_creatures(&mut scenario, 1)[0];
    let aura = scenario
        .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
        .id();
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    tap(&mut runner, warded);
    runner
        .state_mut()
        .objects
        .get_mut(&warded)
        .unwrap()
        .attachments
        .push(aura);
    runner
        .state_mut()
        .objects
        .get_mut(&aura)
        .unwrap()
        .attached_to = Some(warded.into());
    engine::game::layers::flush_layers(runner.state_mut());

    assert!(
        !offers(&runner, halo, 0),
        "CR 614.17b: a creature that can't become untapped is not a cost resource"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "the activation with no legal untap choice is rejected"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "no partial payment"
    );
    assert!(!tapped(runner.state(), halo), "Halo's {{T}} was not paid");

    // Paired positive on the same board shape without the prevention Aura.
    let mut okay = GameScenario::new();
    okay.at_phase(Phase::PreCombatMain);
    let halo_ok = add_halo(&mut okay);
    let plain = add_creatures(&mut okay, 1)[0];
    okay.with_mana_pool(P0, white_mana(1));
    let mut runner_ok = okay.build();
    tap(&mut runner_ok, plain);
    assert!(
        offers(&runner_ok, halo_ok, 0),
        "plain tapped creature is offered"
    );
    let outcome = runner_ok.activate(halo_ok, 0).pay_with(&[plain]).resolve();
    assert!(!tapped(outcome.state(), plain));
    assert_eq!(citizen_count_from_state(outcome.state()), 1);
}

// ── R7: Crackleburr end-to-end ─────────────────────────────────────────────

#[test]
fn crackleburr_q_requires_two_other_tapped_blue_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let blue_a = add_blue_creature(&mut scenario, "Blue A");
    let blue_b = add_blue_creature(&mut scenario, "Blue B");
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    tap(&mut runner, crackleburr);
    tap(&mut runner, blue_a);
    assert!(
        !offers(&runner, crackleburr, 1),
        "only one other tapped blue creature cannot pay 'Untap two'"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: crackleburr,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "the {{Q}} ability is rejected with one other tapped blue creature"
    );
    // Paired positive: tapping the second other blue creature makes it offered.
    tap(&mut runner, blue_b);
    assert!(
        offers(&runner, crackleburr, 1),
        "two other tapped blue creatures satisfy the Untap cost"
    );
}

#[test]
fn crackleburr_q_manual_untapped_source_route_is_rejected_and_not_offered() {
    // CR 107.6 + CR 118.3: Crackleburr's `{Q}` cost needs a tapped source, so a
    // blue mana dork that could become the second tapped blue creature does not
    // make an untapped Crackleburr a legal CR 601.2g Manual route.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let tapped_blue = add_blue_creature(&mut scenario, "Tapped Blue");
    scenario
        .add_creature_from_oracle(P0, "Princess Lucrezia", 1, 1, PRINCESS_LUCREZIA_ORACLE)
        .with_color(vec![ManaColor::Blue]);
    scenario.add_creature(P1, "Return Me", 2, 2);
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    tap(&mut runner, tapped_blue);
    let actions = legal_actions(runner.state());
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 1, payment_mode: CastPaymentMode::Manual }
                if *source_id == crackleburr
        )),
        "an untapped Crackleburr is not offered a Manual {{Q}} activation; legal actions: {actions:?}"
    );
    assert!(
        !offers(&runner, crackleburr, 1),
        "an untapped Crackleburr's {{Q}} ability is not offered"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: crackleburr,
                ability_index: 1,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct Manual activation of an untapped Crackleburr {{Q}} ability is rejected"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));

    // Paired positive: tapping Crackleburr satisfies `{Q}`, so the same blue
    // mana dork + pool route is a legal Manual activation.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let crackleburr_positive = add_crackleburr(&mut positive);
    let tapped_blue_positive = add_blue_creature(&mut positive, "Tapped Blue");
    positive
        .add_creature_from_oracle(P0, "Princess Lucrezia", 1, 1, PRINCESS_LUCREZIA_ORACLE)
        .with_color(vec![ManaColor::Blue]);
    positive.add_creature(P1, "Return Me", 2, 2);
    positive.with_mana_pool(P0, blue_mana(2));
    let mut positive_runner = positive.build();
    tap(&mut positive_runner, crackleburr_positive);
    tap(&mut positive_runner, tapped_blue_positive);
    let actions = legal_actions(positive_runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 1, payment_mode: CastPaymentMode::Manual }
                if *source_id == crackleburr_positive
        )),
        "a tapped Crackleburr with a blue mana-dork route is offered Manual; legal actions: {actions:?}"
    );
    let result = positive_runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr_positive,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("tapped Crackleburr with a blue mana route accepts Manual activation");
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::ManaPayment { .. }
        ),
        "expected target selection or the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
}

#[test]
fn crackleburr_q_ability_untaps_two_other_blue_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let blue_a = add_blue_creature(&mut scenario, "Blue A");
    let blue_b = add_blue_creature(&mut scenario, "Blue B");
    let untapped_blue = add_blue_creature(&mut scenario, "Blue C");
    let target = scenario.add_creature(P1, "Return Me", 2, 2).id();
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    tap(&mut runner, crackleburr);
    tap(&mut runner, blue_a);
    tap(&mut runner, blue_b);
    assert!(
        offers(&runner, crackleburr, 1),
        "{{Q}} ability offered with source tapped and two other blue creatures"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Crackleburr's {{Q}} ability activates");
    let mut waiting = result.waiting_for;
    if matches!(&waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the return target")
            .waiting_for;
    }
    if matches!(&waiting, WaitingFor::ManaPayment { .. }) {
        waiting = runner
            .act(GameAction::PassPriority)
            .expect("pay Crackleburr's mana")
            .waiting_for;
    }
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        choices,
        ..
    } = &waiting
    else {
        panic!("expected the Untap cost prompt, got {waiting:?}");
    };
    assert!(choices.contains(&blue_a) && choices.contains(&blue_b));
    assert!(
        !choices.contains(&crackleburr),
        "the {{Q}} source is excluded from the untap selection"
    );
    assert!(
        !choices.contains(&untapped_blue),
        "only tapped blue creatures are offered"
    );
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![crackleburr],
            })
            .is_err(),
        "selecting the {{Q}} source for the untap leg is rejected"
    );

    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![blue_a, blue_b],
        })
        .expect("select two other tapped blue creatures");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == blue_a)
    ));
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == blue_b)
    ));
    resolve_priority(&mut runner);
    assert!(
        !tapped(runner.state(), crackleburr),
        "the {{Q}} source untapped as its symbol cost"
    );
    assert!(!tapped(runner.state(), blue_a));
    assert!(!tapped(runner.state(), blue_b));
    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Hand,
        "the return effect resolved to its owner's hand"
    );
}

#[test]
fn crackleburr_tap_ability_still_deals_three() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let red_a = scenario
        .add_creature(P0, "Red A", 1, 1)
        .with_color(vec![ManaColor::Red])
        .id();
    let red_b = scenario
        .add_creature(P0, "Red B", 1, 1)
        .with_color(vec![ManaColor::Red])
        .id();
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    assert!(offers(&runner, crackleburr, 0));

    let outcome = runner
        .activate(crackleburr, 0)
        .target_player(P1)
        .pay_with(&[red_a, red_b])
        .resolve();

    assert!(tapped(outcome.state(), red_a));
    assert!(tapped(outcome.state(), red_b));
    assert_eq!(
        outcome.life_delta(P1),
        -3,
        "Crackleburr dealt 3 damage to P1"
    );
}

#[test]
fn crackleburr_q_source_state_and_summoning_sickness_gate() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let blue_a = add_blue_creature(&mut scenario, "Blue A");
    let blue_b = add_blue_creature(&mut scenario, "Blue B");
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    tap(&mut runner, blue_a);
    tap(&mut runner, blue_b);
    // Source untapped: {Q} cannot be paid (ruling 3 / CR 107.6).
    assert!(!offers(&runner, crackleburr, 1));
    assert!(runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    // Source tapped but summoning-sick: still refused (CR 302.6).
    tap(&mut runner, crackleburr);
    runner
        .state_mut()
        .objects
        .get_mut(&crackleburr)
        .unwrap()
        .summoning_sick = true;
    assert!(!offers(&runner, crackleburr, 1));
    // Paired positive: tapped, non-sick source with two other tapped blue.
    runner
        .state_mut()
        .objects
        .get_mut(&crackleburr)
        .unwrap()
        .summoning_sick = false;
    assert!(offers(&runner, crackleburr, 1));
}

#[test]
fn crackleburr_q_targeted_auto_pays_mana_before_untap_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let blue_a = add_blue_creature(&mut scenario, "Blue A");
    let blue_b = add_blue_creature(&mut scenario, "Blue B");
    let island_a = scenario.add_basic_land(P0, ManaColor::Blue);
    let island_b = scenario.add_basic_land(P0, ManaColor::Blue);
    let target = scenario.add_creature(P1, "Return Me", 2, 2).id();
    let mut runner = scenario.build();
    tap(&mut runner, crackleburr);
    tap(&mut runner, blue_a);
    tap(&mut runner, blue_b);
    assert!(offers(&runner, crackleburr, 1));

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("targeted {{Q}} activation is accepted");
    let mut waiting = result.waiting_for;
    if matches!(&waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose target")
            .waiting_for;
    }
    if matches!(&waiting, WaitingFor::ManaPayment { .. }) {
        waiting = runner
            .act(GameAction::PassPriority)
            .expect("pay mana")
            .waiting_for;
    }
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Untap,
                ..
            },
        ..
    } = &waiting
    else {
        panic!("targeted Auto activation must reach the Untap prompt, got {waiting:?}");
    };
    // At the moment the Untap prompt is surfaced, the non-empty mana leg has
    // already been paid: the two Islands are tapped (or the pool was debited).
    assert!(
        tapped(runner.state(), island_a) && tapped(runner.state(), island_b),
        "CR 601.2g: mana payment precedes the Untap cost prompt in targeted Auto mode"
    );
}

#[test]
fn benthic_cost_eligibility_is_opponent_land_only() {
    // R4 building-block coverage of the opponent-land filter. This exercises
    // the shared cost/candidate authority directly on the verbatim-parsed typed
    // Benthic cost rather than a synthetic filter; Benthic's effect lowering
    // and runtime referent behavior are covered by
    // `benthic_explorers_that_land_mana`.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let benthic = scenario
        .add_creature_from_oracle(
            P0,
            "Benthic Explorers",
            2,
            4,
            "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.",
        )
        .id();
    let own_land = scenario.add_basic_land(P0, ManaColor::Green);
    let opp_land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    let ability = runner.state().objects[&benthic]
        .abilities
        .first()
        .expect("Benthic ability parsed")
        .clone();
    let Some(AbilityCost::Composite { costs }) = &ability.cost else {
        panic!(
            "Benthic cost must be a Composite with {{T}} and typed Untap leg, got {:?}",
            ability.cost
        );
    };
    let (requirement, filter) = costs
        .iter()
        .find_map(|leg| match leg {
            AbilityCost::TapCreatures {
                requirement,
                filter,
                direction,
            } => {
                assert_eq!(*direction, TapStateChange::Untap);
                Some((*requirement, filter.clone()))
            }
            _ => None,
        })
        .expect("Benthic cost carries a typed TapCreatures Untap leg");
    assert_eq!(requirement, TapCreaturesRequirement::Count { count: 1 });
    let TargetFilter::Typed(typed) = &filter else {
        panic!("Benthic untap cost filter must be Typed, got {filter:?}");
    };
    assert!(
        typed.type_filters.contains(&TypeFilter::Land),
        "Benthic untap cost filters lands, got {typed:?}"
    );
    assert_eq!(
        typed.controller,
        Some(ControllerRef::Opponent),
        "Benthic untap cost requires a land an opponent controls, got {typed:?}"
    );

    let cost = ability.cost.as_ref().expect("Benthic ability has a cost");
    // Negative: own tapped land + untapped opponent land -> not payable. This
    // discriminates both controller-scope inversion (own land would satisfy)
    // and missing tapped-state filtering (untapped opponent land would satisfy).
    tap(&mut runner, own_land);
    assert!(
        !cost.is_payable_for_activation(runner.state(), P0, benthic, Some(0)),
        "own tapped land and an untapped opponent land are both ineligible"
    );
    // Positive reach guard on the shared candidate authority: tapping the
    // opponent's land makes the parsed cost payable.
    tap(&mut runner, opp_land);
    assert!(
        cost.is_payable_for_activation(runner.state(), P0, benthic, Some(0)),
        "the opponent's tapped land is an eligible untap cost resource"
    );
}
