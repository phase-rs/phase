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
//! - Apprentice Wizard: `{U}, {T}: Add {C}{C}{C}.`
//! - Phyrexian Altar: `Sacrifice a creature: Add one mana of any color.`
//! - Sage of the Maze: `{T}: Add two mana in any combination of colors.` (plus
//!   its printed land-animation and Gate-untap abilities)
//! - Urborg Elf: `{T}: Add {B}, {G}, or {U}.`
//! - Sunken Ruins: `{T}: Add {C}. / {U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}.`
//! - Cadaverous Bloom: `Exile a card from your hand: Add {B}{B} or {G}{G}.`
//! - Bog Witch: `{B}, {T}, Discard a card: Add {B}{B}{B}.`
//! - Metalworker: `{T}: Reveal any number of artifact cards in your hand. Add
//!   {C}{C} for each card revealed this way.`
//! - Rasputin, the Oneiromancer: `When Rasputin enters, put a dream counter on
//!   it for each opponent you have. Each opponent creates a 1/1 red Goblin
//!   creature token.` / `{T}, Remove one or more dream counters from Rasputin:
//!   Add that much {C}.` / `{T}, Remove a dream counter from Rasputin: Create a
//!   2/2 white Knight creature token with protection from red.`
//! - Cryptex: `{T}, Collect evidence 3: Add one mana of any color. Put an
//!   unlock counter on this artifact.` / `Sacrifice this artifact: Surveil 3,
//!   then draw three cards. Activate only if this artifact has five or more
//!   unlock counters on it.`
//! - Benthic Explorers: `{T}, Untap a tapped land an opponent controls: Add
//!   one mana of any type that land could produce.`

use engine::ai_support::{
    activation_block_reasons, legal_actions, legal_actions_full, validated_candidate_actions,
};
use engine::game::cost_payability::AbilityCostPayability;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, ControllerRef, ObjectSelectionCardinality, TapCreaturesRequirement,
    TapStateChange, TargetFilter, TargetRef, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CollectEvidenceResume, GameState, ManaChoice, ManaChoicePrompt, PayCostKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HALO_ORACLE: &str = "{W}, {T}, Untap a tapped creature you control: Create a 1/1 green and white Citizen creature token.\n{W}{W}, {T}, Untap two tapped creatures you control: Draw a card.\n{W}{W}{W}{W}{W}, {T}, Untap fifteen tapped creatures you control: You win the game.";
const CRACKLEBURR_ORACLE: &str = "{U/R}{U/R}, {T}, Tap two untapped red creatures you control: This creature deals 3 damage to any target.\n{U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return target creature to its owner's hand. ({Q} is the untap symbol.)";
const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";
const SPRINGLEAF_DRUM_ORACLE: &str =
    "{T}, Tap an untapped creature you control: Add one mana of any color.";
const AVACYN_PILGRIM_ORACLE: &str = "{T}: Add {W}.";
const WILD_CANTOR_ORACLE: &str =
    "({R/G} can be paid with either {R} or {G}.)\nSacrifice this creature: Add one mana of any color.";
const LLANOWAR_ELVES_ORACLE: &str = "{T}: Add {G}.";
const PRINCESS_LUCREZIA_ORACLE: &str = "{T}: Add {U}.";
const APPRENTICE_WIZARD_ORACLE: &str = "{U}, {T}: Add {C}{C}{C}.";
const PHYREXIAN_ALTAR_ORACLE: &str = "Sacrifice a creature: Add one mana of any color.";
const SAGE_OF_THE_MAZE_ORACLE: &str = "{T}: Add two mana in any combination of colors.\n{T}: Until end of turn, target land you control becomes an X/X Citizen creature with haste in addition to its other types, where X is twice the number of Gates you control. Activate only as a sorcery.\nTap an untapped Gate you control: Untap this creature.";
const URBORG_ELF_ORACLE: &str = "{T}: Add {B}, {G}, or {U}.";
const SUNKEN_RUINS_ORACLE: &str = "{T}: Add {C}.\n{U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}.";
const CADAVEROUS_BLOOM_ORACLE: &str = "Exile a card from your hand: Add {B}{B} or {G}{G}.";
const BOG_WITCH_ORACLE: &str = "{B}, {T}, Discard a card: Add {B}{B}{B}.";
const METALWORKER_ORACLE: &str =
    "{T}: Reveal any number of artifact cards in your hand. Add {C}{C} for each card revealed this way.";
const SOL_RING_ORACLE: &str = "{T}: Add {C}{C}.";
const RASPUTIN_ORACLE: &str = "When Rasputin enters, put a dream counter on it for each opponent you have. Each opponent creates a 1/1 red Goblin creature token.\n{T}, Remove one or more dream counters from Rasputin: Add that much {C}.\n{T}, Remove a dream counter from Rasputin: Create a 2/2 white Knight creature token with protection from red.";
const CRYPTEX_ORACLE: &str = "{T}, Collect evidence 3: Add one mana of any color. Put an unlock counter on this artifact. (To collect evidence 3, exile cards with total mana value 3 or greater from your graveyard.)\nSacrifice this artifact: Surveil 3, then draw three cards. Activate only if this artifact has five or more unlock counters on it.";
const BENTHIC_ORACLE: &str =
    "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.";
const ENSOUL_ARTIFACT_ORACLE: &str = "Enchant artifact\nEnchanted artifact is a creature with base power and toughness 5/5 in addition to its other types.";
const ELVISH_SPIRIT_GUIDE_ORACLE: &str = "Exile this card from your hand: Add {G}.";
const NECRA_DISCIPLE_ORACLE: &str = "{G}, {T}: Add one mana of any color.\n{W}, {T}: Prevent the next 1 damage that would be dealt to any target this turn.";
const ORDER_OF_WHITECLAY_ORACLE: &str = "{1}{W}{W}, {Q}: Return target creature card with mana value 3 or less from your graveyard to the battlefield. ({Q} is the untap symbol.)";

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

fn add_merfolk_of_the_pearl_trident(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Merfolk of the Pearl Trident", 1, 1, "")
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
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.name == "Citizen Token")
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
        .find_object(|obj| obj.is_token && obj.name == "Citizen Token")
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

/// CR 601.2g + CR 601.2h + CR 701.26b: Halo Fountain's `{W}{W}, {T}, Untap two
/// tapped creatures` draw ability cannot be offered when its only mana-window
/// route sacrifices the already-tapped Wild Cantor for mana. Automatic payment
/// consumes the sole tapped creature besides the mana window's tapped Avacyn's
/// Pilgrim, leaving fewer than two tapped creatures for the Untap leg.
#[test]
fn halo_fountain_manual_draw_not_offered_when_payment_sacrifices_untap_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    scenario.add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE);
    let mut runner = scenario.build();
    tap(&mut runner, cantor);

    let flat = legal_actions(runner.state());
    assert!(
        !flat.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 1,
                ..
            } if *source_id == halo
        )),
        "no payment mode may offer Halo's draw activation: the auto-payer would sacrifice Wild Cantor, leaving one tapped creature for the Untap two cost; legal actions: {flat:?}"
    );
    let (_flat, _costs, grouped) = legal_actions_full(runner.state());
    assert!(
        grouped
            .get(&halo)
            .is_none_or(|actions| actions.iter().all(|action| !matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 1,
                    ..
                } if *source_id == halo
            ))),
        "the grouped legal-action view must also withhold Halo's draw activation"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 1,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct Manual activation of Halo's draw ability is rejected"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));

    // Paired positive reach guard: adding an untapped Plains lets payment use
    // Plains + Pilgrim without sacrificing Wild Cantor, so the Manual draw
    // activation is offered.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let halo_positive = add_halo(&mut positive);
    let cantor_positive = positive
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    positive.add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE);
    positive.add_basic_land(P0, ManaColor::White);
    let mut positive_runner = positive.build();
    tap(&mut positive_runner, cantor_positive);
    assert!(
        offers(&positive_runner, halo_positive, 1),
        "with an untapped Plains the auto-payer can preserve Wild Cantor, so Halo's draw activation is offered"
    );
}

/// CR 601.2g + CR 601.2h + CR 701.26b: the paired positive board's Manual draw
/// activation pays `{W}{W}` from Plains + Avacyn's Pilgrim without sacrificing
/// the tapped Wild Cantor, then surfaces both tapped creatures as Untap choices
/// and resolves the draw.
#[test]
fn halo_fountain_manual_draw_preserves_untap_creatures_after_mana_payment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    let pilgrim = scenario
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    scenario.with_library_top(P0, &["Drawn Card"]);
    let mut runner = scenario.build();
    tap(&mut runner, cantor);
    assert!(offers(&runner, halo, 1));

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual Halo draw activation opens the CR 601.2g mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Plains for {W} during the mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
        "the mana window remains open after tapping Plains, got {:?}",
        result.waiting_for
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: pilgrim,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Avacyn's Pilgrim for {W} during the mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
        "the mana window remains open after tapping Pilgrim, got {:?}",
        result.waiting_for
    );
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
        count,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "after the mana window Halo's Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*count, 2);
    assert!(
        choices.contains(&cantor) && choices.contains(&pilgrim),
        "both tapped creatures are offered to the Untap cost, got {choices:?}"
    );
    let hand_before = runner.state().players[0].hand.len();
    let library_before = runner.state().players[0].library.len();
    runner
        .act(GameAction::SelectCards {
            cards: vec![cantor, pilgrim],
        })
        .expect("untap both creatures to pay Halo's cost");
    resolve_priority(&mut runner);
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "Wild Cantor survives the mana payment"
    );
    assert!(!tapped(runner.state(), cantor));
    assert!(!tapped(runner.state(), pilgrim));
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "Halo's second ability drew a card"
    );
    assert_eq!(runner.state().players[0].library.len(), library_before - 1);
}

/// CR 601.2g + CR 601.2h + CR 118.3 + CR 701.26b: Halo Fountain's `{W}{W}, {T},
/// Untap two tapped creatures` draw ability cannot be offered for automatic
/// payment when its only mana route sacrifices the already-tapped Wild Cantor.
/// Automatic payment consumes the sole creature besides the other tapped
/// creature, leaving fewer than two tapped creatures for the Untap leg.
#[test]
fn halo_fountain_auto_draw_not_offered_when_auto_payment_sacrifices_untap_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    let pilgrim = scenario
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    tap(&mut runner, cantor);
    tap(&mut runner, pilgrim);

    let flat = legal_actions(runner.state());
    assert!(
        !flat.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 1,
                ..
            } if *source_id == halo
        )),
        "no payment mode may offer Halo's draw activation: automatic payment would sacrifice Wild Cantor, leaving one tapped creature for the Untap two cost; legal actions: {flat:?}"
    );
    let (_flat, _costs, grouped) = legal_actions_full(runner.state());
    assert!(
        grouped
            .get(&halo)
            .is_none_or(|actions| actions.iter().all(|action| !matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 1,
                    ..
                } if *source_id == halo
            ))),
        "the grouped legal-action view must also withhold Halo's draw activation"
    );
    assert!(
        !offers(&runner, halo, 1),
        "offers must withhold Halo's draw activation"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "direct Auto activation of Halo's draw ability is rejected"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    assert!(
        runner.state().stack.is_empty(),
        "a rejected activation leaves the stack empty"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "one white mana remains floating after the rejected activation"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1
    );
    assert!(tapped(runner.state(), cantor), "Wild Cantor stays tapped");
    assert!(
        tapped(runner.state(), pilgrim),
        "Avacyn's Pilgrim stays tapped"
    );
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "Wild Cantor is not sacrificed"
    );

    // Paired positive reach guard: adding an untapped Plains and a library card
    // lets automatic payment use the floating white mana plus Plains without
    // sacrificing Wild Cantor, so the Auto draw activation is offered.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let halo_positive = add_halo(&mut positive);
    let cantor_positive = positive
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    let pilgrim_positive = positive
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    positive.add_basic_land(P0, ManaColor::White);
    positive.with_library_top(P0, &["Drawn Card"]);
    positive.with_mana_pool(P0, white_mana(1));
    let mut positive_runner = positive.build();
    tap(&mut positive_runner, cantor_positive);
    tap(&mut positive_runner, pilgrim_positive);
    assert!(
        legal_actions(positive_runner.state())
            .iter()
            .any(|action| matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 1,
                    payment_mode: CastPaymentMode::Auto,
                } if *source_id == halo_positive
            )),
        "with an untapped Plains the automatic payer can preserve Wild Cantor, so Halo's Auto draw activation is offered"
    );
}

/// CR 601.2g + CR 601.2h + CR 118.3 + CR 701.26b: the paired positive board's
/// Auto draw activation pays `{W}{W}` from the floating white mana plus the
/// untapped Plains without sacrificing Wild Cantor, surfaces both tapped
/// creatures as Untap choices, and resolves the draw.
#[test]
fn halo_fountain_auto_draw_with_plains_offered_and_completes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR_ORACLE)
        .id();
    let pilgrim = scenario
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.with_library_top(P0, &["Drawn Card"]);
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    tap(&mut runner, cantor);
    tap(&mut runner, pilgrim);
    let hand_before = runner.state().players[0].hand.len();
    assert!(
        legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            } if *source_id == halo
        )),
        "reach-guard: the paired positive board offers Halo's Auto draw activation"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Auto Halo draw activation is accepted on the positive board");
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
            "expected the Untap PayCost prompt after automatic mana payment, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*count, 2);
    assert!(
        choices.contains(&cantor) && choices.contains(&pilgrim),
        "both tapped creatures are offered to the Untap cost, got {choices:?}"
    );
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "Wild Cantor survives the automatic mana payment"
    );

    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![cantor, pilgrim],
        })
        .expect("untap both creatures to pay Halo's cost");
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "paying the Untap cost puts Halo's ability on the stack at priority, got {:?}",
        result.waiting_for
    );
    resolve_priority(&mut runner);
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "Wild Cantor survives the mana payment"
    );
    assert!(!tapped(runner.state(), cantor));
    assert!(!tapped(runner.state(), pilgrim));
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "Halo's second ability drew a card"
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution returned to priority, got {:?}",
        runner.state().waiting_for
    );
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

    // Paired positive reach guard: the same board with a white mana source
    // and an already-tapped creature offers Halo's Untap-cost Manual
    // activation and reaches the CR 601.2g ManaPayment window.
    let mut positive = GameScenario::new();
    positive.at_phase(Phase::PreCombatMain);
    let halo_positive = add_halo(&mut positive);
    let bear_positive = positive.add_creature(P0, "Vanilla Bear", 2, 2).id();
    positive.with_mana_pool(P0, white_mana(1));
    let mut positive_runner = positive.build();
    tap(&mut positive_runner, bear_positive);
    assert!(
        offers(&positive_runner, halo_positive, 0),
        "Halo's Untap-cost activation is offered when a tapped creature and white mana exist"
    );
    let result = positive_runner
        .act(GameAction::ActivateAbility {
            source_id: halo_positive,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Halo's Untap-cost Manual activation is accepted with a legal board");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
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

#[test]
fn halo_fountain_manual_sacrifice_mana_ability_taps_altar_cost_wizard() {
    // CR 601.2g + CR 701.26b: Phyrexian Altar's sacrifice cost is a legal mana
    // ability in the window. Sacrificing Grizzly Bears (not a mana source) for
    // {U} pays Apprentice Wizard's {U}, {T} cost so the Wizard taps and can be
    // untapped for Halo's cost; skipping non-tap mana abilities rejects the
    // legal Manual activation.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let wizard = scenario
        .add_creature_from_oracle(P0, "Apprentice Wizard", 0, 1, APPRENTICE_WIZARD_ORACLE)
        .id();
    let altar = scenario
        .add_artifact_from_oracle(P0, "Phyrexian Altar", PHYREXIAN_ALTAR_ORACLE)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Altar sacrifice -> Wizard -> untap is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Phyrexian Altar's sacrifice mana ability");
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Phyrexian Altar's sacrifice cost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&bears),
        "Grizzly Bears is a legal sacrifice"
    );
    let result = runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("sacrifice Grizzly Bears to Phyrexian Altar");
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach: Grizzly Bears was actually sacrificed"
    );
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Phyrexian Altar's any-color prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(options.contains(&ManaType::Blue));
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("Phyrexian Altar produces {U}");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "the Altar mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        1,
        "reach: the Altar produced the {{U}} that pays for Apprentice Wizard"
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
        "reach: Apprentice Wizard tapped as its mana ability's {{T}} cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        0,
        "the Altar's {{U}} was consumed by Apprentice Wizard's cost"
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
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_any_combination_mana_ability_untaps_sage() {
    // CR 106.4 + CR 601.2g + CR 701.26b: Sage of the Maze's {T} ability adds
    // two mana in any combination of colors. Tapping it during the window and
    // choosing {W}{W} pays Halo's {W} and makes Sage the tapped untap target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let sage = scenario
        .add_creature_from_oracle(P0, "Sage of the Maze", 1, 3, SAGE_OF_THE_MAZE_ORACLE)
        .id();
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Sage's any-combination mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: sage,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Sage of the Maze for two mana in any combination");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == sage)
        ),
        "reach: Sage of the Maze tapped as its {{T}} cost"
    );
    assert!(tapped(runner.state(), sage));
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::AnyCombination { count, options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Sage of the Maze's any-combination prompt, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*count, 2);
    assert!(options.contains(&ManaType::White));
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(vec![ManaType::White, ManaType::White]),
            count: 1,
        })
        .expect("Sage of the Maze produces {W}{W}");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Sage's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        2,
        "reach: Sage produced the {{W}} that pays for Halo"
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
        choices.contains(&sage),
        "the Sage tapped for mana is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards { cards: vec![sage] })
        .expect("select Sage of the Maze to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == sage)
    ));
    assert!(!tapped(runner.state(), sage), "Sage of the Maze untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1,
        "one of Sage's two white mana paid Halo's {{W}}"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_unused_color_single_color_mana_ability_untaps_elf() {
    // CR 106.4 + CR 601.2g + CR 701.26b: Urborg Elf taps for {B}, {G}, or {U},
    // none of which pays Halo's {W} (Plains does). Tapping the Elf for an unused
    // color is still the legal action that makes it an untap-cost target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let elf = scenario
        .add_creature_from_oracle(P0, "Urborg Elf", 1, 1, URBORG_ELF_ORACLE)
        .id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Urborg Elf's off-cost mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");
    assert!(tapped(runner.state(), plains));

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: elf,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Urborg Elf for an off-cost color");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == elf)
        ),
        "reach: Urborg Elf tapped as its {{T}} cost"
    );
    assert!(tapped(runner.state(), elf));
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Urborg Elf's color prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        !options.is_empty() && !options.contains(&ManaType::White),
        "Urborg Elf's options {options:?} cannot pay Halo's {{W}}"
    );
    let unused = options[0];
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(unused),
            count: 1,
        })
        .expect("Urborg Elf produces one mana of an unused color");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Urborg Elf's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0].mana_pool.count_color(unused),
        1,
        "reach: Urborg Elf's off-cost mana remains in the pool"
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
        choices.contains(&elf),
        "the Urborg Elf tapped for mana is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards { cards: vec![elf] })
        .expect("select Urborg Elf to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == elf)
    ));
    assert!(!tapped(runner.state(), elf), "Urborg Elf untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        0,
        "the Plains paid Halo's {{W}}"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.count_color(unused),
        1,
        "Urborg Elf's off-cost mana remains unused in the pool"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_unused_color_combination_mana_ability_untaps_wizard() {
    // CR 106.4 + CR 601.2g + CR 701.26b: Sunken Ruins' filter ability produces
    // {U}{U}, {U}{B}, or {B}{B}; none of those combinations pays Halo's {W}
    // (Plains does). Its combination still supplies {U} for Apprentice Wizard,
    // which taps and becomes Halo's untap-cost target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let wizard = scenario
        .add_creature_from_oracle(P0, "Apprentice Wizard", 0, 1, APPRENTICE_WIZARD_ORACLE)
        .id();
    let ruins = scenario
        .add_land_from_oracle(P0, "Sunken Ruins", SUNKEN_RUINS_ORACLE)
        .id();
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Sunken Ruins' combination mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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
            source_id: swamp,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Swamp for the hybrid {U/B} mana");
    assert!(tapped(runner.state(), swamp));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black),
        1
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: ruins,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Sunken Ruins' {{U/B}}, {{T}} filter ability");
    assert!(
        tapped(runner.state(), ruins),
        "Sunken Ruins tapped for mana"
    );
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::Combination { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Sunken Ruins' combination prompt, got {:?}",
            result.waiting_for
        );
    };
    let chosen = options
        .iter()
        .find(|combo| combo.contains(&ManaType::Blue))
        .cloned()
        .expect("a legal combination produces {U}");
    assert!(!options
        .iter()
        .flatten()
        .any(|&color| color == ManaType::White));
    let blue_produced = chosen
        .iter()
        .filter(|&&color| color == ManaType::Blue)
        .count();
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(chosen),
            count: 1,
        })
        .expect("Sunken Ruins produces its chosen combination");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Sunken Ruins' mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        blue_produced,
        "reach: Sunken Ruins produced the {{U}} for Apprentice Wizard"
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
        "reach: Apprentice Wizard tapped as its mana ability's {{T}} cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        blue_produced - 1,
        "one {{U}} from Sunken Ruins paid for Apprentice Wizard"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        3,
        "Apprentice Wizard produced three colorless mana"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");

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
        "the Plains paid Halo's {{W}}"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_exile_and_discard_mana_abilities_untap_bog_witch() {
    // CR 601.2g + CR 701.26b: Cadaverous Bloom's exile-from-hand cost and Bog
    // Witch's discard cost are both legal mana-ability payments in the window.
    // Bloom exiles a card for {B}{B}, Bog Witch spends {B}, taps itself, and
    // discards the other card for {B}{B}{B}, becoming Halo's untap target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let bloom = scenario
        .add_enchantment_from_oracle(P0, "Cadaverous Bloom", CADAVEROUS_BLOOM_ORACLE)
        .id();
    let bog_witch = scenario
        .add_creature_from_oracle(P0, "Bog Witch", 1, 1, BOG_WITCH_ORACLE)
        .id();
    let exiled_card = scenario.add_card_to_hand(P0, "Hand Card One");
    let discarded_card = scenario.add_card_to_hand(P0, "Hand Card Two");
    let spare_card = scenario.add_card_to_hand(P0, "Hand Card Three");
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Bloom exile + Bog Witch discard is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: bloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cadaverous Bloom's exile mana ability");
    let WaitingFor::PayCost {
        kind: PayCostKind::ExileFromManaZone { .. },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Cadaverous Bloom's exile-from-hand prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(choices.contains(&exiled_card));
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![exiled_card],
        })
        .expect("exile a card from hand to Cadaverous Bloom");
    assert_eq!(
        runner.state().objects[&exiled_card].zone,
        Zone::Exile,
        "reach: the hand card was exiled to Bloom"
    );
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::Combination { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Cadaverous Bloom's combination prompt, got {:?}",
            result.waiting_for
        );
    };
    let black_combo = options
        .iter()
        .find(|combo| combo.iter().all(|&color| color == ManaType::Black))
        .cloned()
        .expect("Bloom can produce {B}{B}");
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(black_combo),
            count: 1,
        })
        .expect("Cadaverous Bloom produces {B}{B}");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Bloom's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black),
        2,
        "reach: Bloom produced the {{B}} that activates Bog Witch"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: bog_witch,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Bog Witch's {{B}}, {{T}}, discard mana ability");
    let WaitingFor::PayCost {
        kind: PayCostKind::Discard,
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Bog Witch's discard cost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&discarded_card) && choices.contains(&spare_card),
        "Bog Witch offers the remaining hand cards as discard choices"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![discarded_card],
        })
        .expect("discard a card to Bog Witch");
    assert_eq!(
        runner.state().objects[&discarded_card].zone,
        Zone::Graveyard,
        "reach: the second hand card was discarded to Bog Witch"
    );
    assert!(
        tapped(runner.state(), bog_witch),
        "reach: Bog Witch tapped as its {{T}} cost"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Bog Witch's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black),
        4,
        "Bog Witch spent one {{B}} and produced three"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");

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
        choices.contains(&bog_witch),
        "the Bog Witch tapped for mana is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![bog_witch],
        })
        .expect("select Bog Witch to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == bog_witch)
    ));
    assert!(!tapped(runner.state(), bog_witch), "Bog Witch untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert!(
        tapped(runner.state(), plains),
        "the Plains paid Halo's {{W}}"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_reveal_mana_ability_untaps_metalworker() {
    // CR 601.2g + CR 605.3b + CR 107.1c + CR 701.26b: Metalworker's {T} mana
    // ability pauses on a RevealChoice during its immediate resolution.
    // Revealing Sol Ring adds {C}{C}; the Plains pays Halo's {W} and the tapped
    // Metalworker is a legal untap-cost target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let metalworker = scenario
        .add_creature_from_oracle(P0, "Metalworker", 1, 2, METALWORKER_ORACLE)
        .as_artifact_creature()
        .id();
    let artifact_card = scenario
        .add_artifact_to_hand_from_oracle(P0, "Sol Ring", SOL_RING_ORACLE)
        .id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Metalworker's reveal mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: metalworker,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Metalworker's reveal mana ability");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == metalworker)
        ),
        "reach: Metalworker tapped as its {{T}} cost"
    );
    assert!(tapped(runner.state(), metalworker));
    let WaitingFor::RevealChoice {
        player,
        cards,
        cardinality,
        pending_mana_ability,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Metalworker's any-number RevealChoice, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*cardinality, ObjectSelectionCardinality::AnyNumber);
    assert!(pending_mana_ability.is_some());
    assert!(cards.contains(&artifact_card), "Sol Ring is eligible");
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![artifact_card],
        })
        .expect("reveal Sol Ring to Metalworker");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::CardsRevealed { card_ids, .. } if card_ids.contains(&artifact_card))
        ),
        "reach: Sol Ring was revealed"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Metalworker's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        2,
        "reach: Metalworker produced {{C}}{{C}} for the revealed artifact"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");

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
        choices.contains(&metalworker),
        "the tapped Metalworker is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![metalworker],
        })
        .expect("select Metalworker to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == metalworker)
    ));
    assert!(!tapped(runner.state(), metalworker), "Metalworker untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert!(
        tapped(runner.state(), plains),
        "the Plains paid Halo's {{W}}"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        2,
        "the revealed artifact's colorless mana remains in the pool"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_pay_amount_mana_ability_untaps_rasputin() {
    // CR 107.1c + CR 107.3a + CR 601.2g + CR 605.3b + CR 701.26b: Rasputin's
    // {T}, remove one or more dream counters mana ability pauses on a
    // PayAmountChoice. Removing one dream counter adds {C}; the Plains pays
    // Halo's {W} and the tapped Rasputin is a legal untap-cost target.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let rasputin = scenario
        .add_creature_from_oracle(P0, "Rasputin, the Oneiromancer", 4, 1, RASPUTIN_ORACLE)
        .id();
    scenario.with_counter(rasputin, parse_counter_type("dream"), 1);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Rasputin's chosen-counter mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: rasputin,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Rasputin's dream-counter mana ability");
    let WaitingFor::PayAmountChoice {
        player,
        min,
        max,
        pending_mana_ability,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Rasputin's dream-counter PayAmountChoice, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*max, 1, "one dream counter is offered");
    assert!(
        *min <= 1 && 1 <= *max,
        "removing one dream counter is within the prompt range [{min}, {max}]"
    );
    assert!(pending_mana_ability.is_some());
    let result = runner
        .act(GameAction::SubmitPayAmount { amount: 1 })
        .expect("remove one dream counter from Rasputin");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == rasputin)
        ),
        "reach: Rasputin tapped as its {{T}} cost"
    );
    assert_eq!(
        runner.state().objects[&rasputin]
            .counters(Reader::Outside)
            .get(&parse_counter_type("dream"))
            .copied()
            .unwrap_or(0),
        0,
        "reach: Rasputin's dream counter was removed to pay the cost"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Rasputin's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert!(tapped(runner.state(), rasputin));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        1,
        "reach: Rasputin produced {{C}} for the removed dream counter"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");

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
        choices.contains(&rasputin),
        "the tapped Rasputin is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![rasputin],
        })
        .expect("select Rasputin to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == rasputin)
    ));
    assert!(!tapped(runner.state(), rasputin), "Rasputin untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert!(
        tapped(runner.state(), plains),
        "the Plains paid Halo's {{W}}"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        1,
        "Rasputin's unused colorless mana remains in the pool"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_collect_evidence_mana_ability_untaps_wizard() {
    // CR 605.2 + CR 701.59 + CR 601.2g + CR 701.26b: Cryptex's {T}, collect
    // evidence 3 mana ability pauses on a CollectEvidenceChoice; exiling the
    // graveyard cards produces {U}, which pays for Apprentice Wizard's {U},
    // {T} ability so the Wizard taps and can be untapped for Halo's cost.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let wizard = scenario
        .add_creature_from_oracle(P0, "Apprentice Wizard", 0, 1, APPRENTICE_WIZARD_ORACLE)
        .id();
    let cryptex = scenario
        .add_artifact_from_oracle(P0, "Cryptex", CRYPTEX_ORACLE)
        .id();
    let opt = scenario
        .add_spell_to_graveyard(P0, "Opt", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![],
        })
        .id();
    let negate = scenario
        .add_spell_to_graveyard(P0, "Negate", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![],
        })
        .id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Cryptex collect-evidence mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: cryptex,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cryptex's collect-evidence mana ability");
    let WaitingFor::CollectEvidenceChoice {
        player,
        minimum_mana_value,
        cards,
        resume,
    } = &result.waiting_for
    else {
        panic!(
            "expected Cryptex's CollectEvidenceChoice, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*minimum_mana_value, 3);
    assert!(matches!(
        resume.as_ref(),
        CollectEvidenceResume::ManaAbility { .. }
    ));
    assert!(cards.contains(&opt) && cards.contains(&negate));
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![opt, negate],
        })
        .expect("collect evidence 3 from Opt and Negate to Cryptex");
    assert_eq!(
        runner.state().objects[&opt].zone,
        Zone::Exile,
        "reach: Opt was exiled as evidence"
    );
    assert_eq!(
        runner.state().objects[&negate].zone,
        Zone::Exile,
        "reach: Negate was exiled as evidence"
    );
    assert!(tapped(runner.state(), cryptex), "Cryptex tapped");
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Cryptex's any-color prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(options.contains(&ManaType::Blue));
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("Cryptex produces {U}");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Cryptex's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        1,
        "reach: Cryptex produced the {{U}} that pays for Apprentice Wizard"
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
        "reach: Apprentice Wizard tapped as its mana ability's {{T}} cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        0,
        "Cryptex's {{U}} was consumed by Apprentice Wizard's cost"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        3,
        "Apprentice Wizard produced three colorless mana"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains for Halo's {W}");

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
        "the Plains paid Halo's {{W}}"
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

#[test]
fn halo_fountain_manual_sacrifice_choice_branches_to_preserve_tapped_untap_target() {
    // CR 601.2g + CR 602.2b + CR 601.2h + CR 701.26b: battlefield order is
    // Halo Fountain, Llanowar Elves, Phyrexian Altar, Apprentice Wizard and
    // there are no lands. Tapping the Elves for {G} makes it the untap cost's
    // only target; sacrificing the Wizard (not the already-tapped Elves) to
    // the Altar for {W} pays Halo and leaves the tapped Elves to untap.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let elves = scenario
        .add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE)
        .id();
    let altar = scenario
        .add_artifact_from_oracle(P0, "Phyrexian Altar", PHYREXIAN_ALTAR_ORACLE)
        .id();
    let wizard = scenario
        .add_creature_from_oracle(P0, "Apprentice Wizard", 0, 1, APPRENTICE_WIZARD_ORACLE)
        .id();
    let mut runner = scenario.build();

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Elves tap + Altar sacrifice of the Wizard is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: elves,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Llanowar Elves for {G}");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == elves)
        ),
        "reach: Llanowar Elves tapped as its {{T}} cost"
    );
    assert!(tapped(runner.state(), elves));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        1,
        "the Elves produced {{G}}"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Phyrexian Altar's sacrifice mana ability");
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Phyrexian Altar's sacrifice cost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&elves) && choices.contains(&wizard),
        "both creatures are legal sacrifice choices"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![wizard],
        })
        .expect("sacrifice Apprentice Wizard to Phyrexian Altar");
    assert_eq!(
        runner.state().objects[&wizard].zone,
        Zone::Graveyard,
        "reach: Apprentice Wizard was sacrificed to the Altar"
    );
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Phyrexian Altar's any-color prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(options.contains(&ManaType::White));
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("Phyrexian Altar produces {W}");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "the Altar mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1,
        "reach: the Altar produced the {{W}} that pays for Halo"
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
        choices.contains(&elves),
        "the tapped Llanowar Elves is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards { cards: vec![elves] })
        .expect("select Llanowar Elves to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == elves)
    ));
    assert!(!tapped(runner.state(), elves), "Llanowar Elves untapped");
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert_eq!(
        runner.state().objects[&wizard].zone,
        Zone::Graveyard,
        "the sacrificed Wizard remains in the graveyard"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        1,
        "the Elves' {{G}} remains unused in the pool"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_untap_direction_mana_ability_untaps_benthic() {
    // CR 601.2g + CR 605.3b + CR 701.26b: Benthic Explorers' own cost is
    // Tap + Untap a tapped land an opponent controls. Untapping P1's tapped
    // Plains produces {W} for Halo while tapping Benthic, which becomes the
    // tapped creature Halo untaps for its cost.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let benthic = scenario
        .add_creature_from_oracle(P0, "Benthic Explorers", 2, 4, BENTHIC_ORACLE)
        .id();
    let opp_plains = scenario.add_basic_land(P1, ManaColor::White);
    let mut runner = scenario.build();
    tap(&mut runner, opp_plains);
    assert!(
        tapped(runner.state(), opp_plains),
        "reach: opponent's Plains starts tapped"
    );
    assert!(!tapped(runner.state(), benthic));

    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "Benthic Explorers' Untap-cost mana ability is a legal CR 601.2g route; legal actions: {actions:?}"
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

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: benthic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Benthic Explorers' Untap-cost mana ability");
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
            "expected Benthic Explorers' Untap cost prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&opp_plains),
        "the opponent's tapped Plains is a legal untap choice"
    );
    let mut result = runner
        .act(GameAction::SelectCards {
            cards: vec![opp_plains],
        })
        .expect("untap the opponent's tapped Plains for Benthic Explorers");
    assert!(
        result.events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == opp_plains)
        ),
        "reach: the opponent's Plains untapped as Benthic's cost"
    );
    assert!(
        !tapped(runner.state(), opp_plains),
        "the opponent's Plains is untapped"
    );
    assert!(
        tapped(runner.state(), benthic),
        "reach: Benthic tapped as its {{T}} cost"
    );
    if matches!(result.waiting_for, WaitingFor::ChooseManaColor { .. }) {
        result = runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::White),
                count: 1,
            })
            .expect("Benthic produces a type the Plains could produce");
    }
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "Benthic's mana returns to the Halo mana window, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1,
        "reach: Benthic produced the {{W}} that pays for Halo"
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
        choices.contains(&benthic),
        "the tapped Benthic Explorers is a legal untap choice"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![benthic],
        })
        .expect("select Benthic Explorers to untap for Halo's cost");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == benthic)
    ));
    assert!(
        !tapped(runner.state(), benthic),
        "Benthic Explorers untapped"
    );
    assert!(tapped(runner.state(), halo), "Halo's {{T}} cost tapped it");
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        0,
        "Benthic's {{W}} paid for Halo"
    );
    assert!(
        !tapped(runner.state(), opp_plains),
        "the opponent's Plains remains untapped"
    );
    resolve_priority(&mut runner);
    assert_eq!(citizen_count(&runner), 1, "Halo created the Citizen token");
}

#[test]
fn halo_fountain_manual_untap_direction_mana_ability_requires_tapped_opponent_land() {
    // CR 601.2g + CR 701.26b: if the opponent's Plains is untapped, Benthic
    // Explorers cannot pay its "Untap a tapped land an opponent controls"
    // cost, so it cannot produce {W} and Halo's Manual activation is refused.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Benthic Explorers", 2, 4, BENTHIC_ORACLE);
    let opp_plains = scenario.add_basic_land(P1, ManaColor::White);
    let mut runner = scenario.build();
    assert!(
        !tapped(runner.state(), opp_plains),
        "reach: the opponent's Plains is untapped so Benthic cannot pay its cost"
    );
    let actions = legal_actions(runner.state());
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual
            } if *source_id == halo
        )),
        "an untapped opponent land gives Benthic no legal route; legal actions: {actions:?}"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: halo,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            })
            .is_err(),
        "direct manual activation is rejected without a legal Benthic route"
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));

    // Paired positive on the same board: tapping the opponent's Plains makes
    // Benthic's Untap cost payable and offers Halo's Manual activation.
    tap(&mut runner, opp_plains);
    assert!(
        offers(&runner, halo, 0),
        "tapping the opponent's Plains enables the Benthic Untap-cost route"
    );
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

// ── Review follow-ups: self-untap, mana-window {Q}, stun, hand mana ───────

/// CR 601.2h: an animated Halo Fountain can pay its own `{T}` first and then
/// untap itself as part of the same cost. This is the only creature on board.
#[test]
fn halo_fountain_animated_can_pay_tap_then_untap_itself() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let ensoul = scenario
        .add_enchantment_from_oracle(P0, "Ensoul Artifact", ENSOUL_ARTIFACT_ORACLE)
        .id();
    scenario.with_mana_pool(P0, white_mana(1));
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&halo)
            .unwrap()
            .attachments
            .push(ensoul);
        state.objects.get_mut(&ensoul).unwrap().attached_to = Some(halo.into());
    }
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&halo]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature),
        "reach guard: Ensoul Artifact animates Halo Fountain"
    );
    assert!(
        offers(&runner, halo, 0),
        "CR 601.2h: Halo Fountain can tap itself and then untap itself"
    );

    let outcome = runner.activate(halo, 0).pay_with(&[halo]).resolve();

    assert!(
        !tapped(outcome.state(), halo),
        "Halo's own {{T}} tapped it and the Untap cost untapped it"
    );
    assert_eq!(citizen_count_from_state(outcome.state()), 1);
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
}

/// CR 601.2g + CR 601.2h: an animated Halo Fountain's draw ability can tap a
/// mana creature and a Plains during its mana window, pay its own `{T}`, then
/// untap itself and that mana creature to pay the two-creature Untap leg.
#[test]
fn halo_fountain_draw_ability_taps_self_in_window_and_untaps_self_and_mana_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let ensoul = scenario
        .add_enchantment_from_oracle(P0, "Ensoul Artifact", ENSOUL_ARTIFACT_ORACLE)
        .id();
    let pilgrim = scenario
        .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
        .id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    scenario.with_library_top(P0, &["Drawn Card"]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&halo)
            .unwrap()
            .attachments
            .push(ensoul);
        state.objects.get_mut(&ensoul).unwrap().attached_to = Some(halo.into());
    }
    flush_layers(runner.state_mut());
    let hand_before = runner.state().players[0].hand.len();
    assert!(
        offers(&runner, halo, 1),
        "CR 601.2g: Halo's draw ability is offered when Pilgrim and Plains can fund the window"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual Halo draw activation opens the mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: pilgrim,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Avacyn's Pilgrim in the window");
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Plains in the window");
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        2
    );

    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual payment");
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
            "after the window Halo's Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&halo) && choices.contains(&pilgrim),
        "both the self-tapped Halo and the Pilgrim are offered to untap, got {choices:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![halo, pilgrim],
        })
        .expect("untap Halo Fountain and Avacyn's Pilgrim");
    assert!(!tapped(runner.state(), halo));
    assert!(!tapped(runner.state(), pilgrim));
    resolve_priority(&mut runner);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "Halo's draw ability resolved after the two-creature Untap cost"
    );
}

/// CR 601.2g + 107.6: an untapped Crackleburr can have Springleaf Drum tap it
/// during the Manual mana-ability window, then pay `{Q}` and untap two tapped
/// Merfolk. A paired board with no way to tap Crackleburr still refuses.
#[test]
fn crackleburr_q_manual_mana_window_taps_source_for_untap_symbol() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let drum = scenario
        .add_artifact_from_oracle(P0, "Springleaf Drum", SPRINGLEAF_DRUM_ORACLE)
        .id();
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let merfolk_a = add_merfolk_of_the_pearl_trident(&mut scenario);
    let merfolk_b = add_merfolk_of_the_pearl_trident(&mut scenario);
    let target = scenario.add_creature(P1, "Return Me", 2, 2).id();
    let mut runner = scenario.build();
    tap(&mut runner, merfolk_a);
    tap(&mut runner, merfolk_b);
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 1,
                payment_mode: CastPaymentMode::Manual,
            } if *source_id == crackleburr
        )),
        "Springleaf Drum is a legal CR 601.2g route to tap Crackleburr; legal actions: {actions:?}"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Manual {{Q}} activation reaches target selection or its mana window");
    let mut waiting = result.waiting_for;
    if matches!(waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the return target")
            .waiting_for;
    }
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {waiting:?}"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Springleaf Drum in the mana window");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Tap,
                ..
            },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Springleaf Drum's tap-creature prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&crackleburr),
        "Crackleburr is an untapped creature for Drum, got {choices:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![crackleburr],
        })
        .expect("tap Crackleburr to pay Drum");
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("Drum produces blue");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
        "after Drum resolves the mana window resumes, got {:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: island,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Island for the second blue in the window");
    assert!(
        tapped(runner.state(), crackleburr),
        "Drum tapped Crackleburr"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        2
    );

    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual mana payment");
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
            "after the window and {{Q}} payment the Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        !tapped(runner.state(), crackleburr),
        "{{Q}} untapped the tapped Crackleburr before the Untap selection"
    );
    assert!(
        choices.contains(&merfolk_a) && choices.contains(&merfolk_b),
        "both tapped Merfolk are offered, got {choices:?}"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![merfolk_a, merfolk_b],
        })
        .expect("untap the two Merfolk to finish the cost");
    assert!(
        !tapped(runner.state(), merfolk_a) && !tapped(runner.state(), merfolk_b),
        "both selected Merfolk untapped"
    );
    if matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        resolve_priority(&mut runner);
    }
    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Hand,
        "the targeted creature returned to its owner's hand"
    );

    // Paired negative: with no way to tap the untapped Crackleburr, Manual is
    // refused despite ample blue mana.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr_neg = add_crackleburr(&mut scenario);
    let neg_a = add_merfolk_of_the_pearl_trident(&mut scenario);
    let neg_b = add_merfolk_of_the_pearl_trident(&mut scenario);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_creature(P1, "Return Me", 2, 2);
    let mut neg_runner = scenario.build();
    tap(&mut neg_runner, neg_a);
    tap(&mut neg_runner, neg_b);
    assert!(
        !legal_actions(neg_runner.state())
            .iter()
            .any(|action| matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 1,
                    payment_mode: CastPaymentMode::Manual,
                } if *source_id == crackleburr_neg
            )),
        "no way to tap Crackleburr still refuses the Manual {{Q}} route"
    );
    assert!(neg_runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr_neg,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .is_err());
}

/// CR 601.2g + CR 107.6: with more than 32 equal blue creatures ahead of the
/// untapped `{Q}` source, the witness still tries tapping Crackleburr itself
/// with Springleaf Drum first, so the Manual mana-window route is offered and
/// completes.
#[test]
fn crackleburr_q_manual_window_prioritizes_tapping_source_among_many_choices() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakes: Vec<ObjectId> = (0..34)
        .map(|index| add_blue_creature(&mut scenario, &format!("Drake {index}")))
        .collect();
    let crackleburr = add_crackleburr(&mut scenario);
    let drum = scenario
        .add_artifact_from_oracle(P0, "Springleaf Drum", SPRINGLEAF_DRUM_ORACLE)
        .id();
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let target = scenario.add_creature(P1, "Return Me", 2, 2).id();
    let mut runner = scenario.build();
    tap(&mut runner, drakes[0]);
    tap(&mut runner, drakes[1]);

    assert!(
        legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 1,
                payment_mode: CastPaymentMode::Manual,
            } if *source_id == crackleburr
        )),
        "Springleaf Drum tapping Crackleburr must remain a legal route despite 34 earlier blue choices"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Manual {{Q}} activation reaches target selection or its mana window");
    let mut waiting = result.waiting_for;
    if matches!(waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the return target")
            .waiting_for;
    }
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {waiting:?}"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Springleaf Drum in the mana window");
    runner
        .act(GameAction::SelectCards {
            cards: vec![crackleburr],
        })
        .expect("tap Crackleburr to pay Drum");
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("Drum produces blue");
    runner
        .act(GameAction::ActivateAbility {
            source_id: island,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Island for the second blue in the window");
    assert!(tapped(runner.state(), crackleburr));
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        2
    );
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual mana payment");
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
            "after the window and {{Q}} payment the Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(!tapped(runner.state(), crackleburr));
    assert!(
        choices.contains(&drakes[0]) && choices.contains(&drakes[1]),
        "both tapped Drakes are offered, got {choices:?}"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![drakes[0], drakes[1]],
        })
        .expect("untap the two tapped Drakes to finish the cost");
    assert!(!tapped(runner.state(), drakes[0]) && !tapped(runner.state(), drakes[1]));
    if matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        resolve_priority(&mut runner);
    }
    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Hand,
        "the targeted creature returned to its owner's hand"
    );
}

/// CR 122.1d + CR 118.11: `{Q}` on a stunned tapped Crackleburr removes the
/// stun counter and leaves it tapped, so it may be one of the two blue
/// creatures its untap cost untaps.
#[test]
fn crackleburr_q_stunned_source_can_be_one_of_its_untap_choices() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crackleburr = add_crackleburr(&mut scenario);
    let blue = add_merfolk_of_the_pearl_trident(&mut scenario);
    let target = scenario.add_creature(P1, "Return Me", 2, 2).id();
    scenario.with_counter(crackleburr, CounterType::Stun, 1);
    scenario.with_mana_pool(P0, blue_mana(2));
    let mut runner = scenario.build();
    tap(&mut runner, crackleburr);
    tap(&mut runner, blue);
    assert!(
        offers(&runner, crackleburr, 1),
        "stunned tapped Crackleburr can be one of its own two untap choices"
    );

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: crackleburr,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("stunned {{Q}} activation is accepted");
    let mut waiting = result.waiting_for;
    if matches!(waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the return target")
            .waiting_for;
    }
    if matches!(waiting, WaitingFor::ManaPayment { .. }) {
        waiting = runner
            .act(GameAction::PassPriority)
            .expect("pay the mana")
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
        panic!("expected the Untap prompt, got {waiting:?}");
    };
    assert!(
        choices.contains(&crackleburr),
        "CR 122.1d: the stunned source is offered as an untap choice, got {choices:?}"
    );
    assert!(
        choices.contains(&blue),
        "the other tapped blue creature is offered"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![crackleburr, blue],
        })
        .expect("select both tapped blue creatures");
    assert_eq!(
        runner.state().objects[&crackleburr]
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0),
        0,
        "the stun counter was removed"
    );
    assert!(!tapped(runner.state(), crackleburr));
    assert!(!tapped(runner.state(), blue));
}

/// CR 601.2g + CR 605.3a: Elvish Spirit Guide's hand-zone mana ability is a
/// legal route in Halo Fountain's Manual window even though its source is not
/// on the battlefield: exile Spirit Guide for {G}, tap Necra Disciple for {W},
/// pay Halo's costs, and untap the now-tapped Disciple.
#[test]
fn halo_fountain_manual_window_uses_hand_mana_ability_for_untap_route() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let disciple = scenario
        .add_creature_from_oracle(P0, "Necra Disciple", 1, 1, NECRA_DISCIPLE_ORACLE)
        .id();
    let guide = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Elvish Spirit Guide",
            1,
            1,
            ELVISH_SPIRIT_GUIDE_ORACLE,
        )
        .id();
    let mut runner = scenario.build();
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            } if *source_id == halo
        )),
        "Elvish Spirit Guide + Necra Disciple is a legal CR 601.2g route; legal actions: {actions:?}"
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
            source_id: guide,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("exile Elvish Spirit Guide from hand for {G}");
    assert_eq!(runner.state().objects[&guide].zone, Zone::Exile);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        1
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: disciple,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("spend {G} to tap Necra Disciple");
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Necra Disciple's color choice, got {:?}",
            result.waiting_for
        );
    };
    assert!(options.contains(&ManaType::White));
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("Necra Disciple adds white");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
        "after Disciple resolves the Halo window resumes, got {:?}",
        result.waiting_for
    );
    assert!(tapped(runner.state(), disciple));

    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual Halo mana payment");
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
            "after the window the Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        choices.contains(&disciple),
        "the Disciple tapped inside the window is an untap choice, got {choices:?}"
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![disciple],
        })
        .expect("untap Necra Disciple for Halo's cost");
    assert!(!tapped(runner.state(), disciple));
    assert!(tapped(runner.state(), halo));
    if matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        resolve_priority(&mut runner);
    }
    assert_eq!(citizen_count(&runner), 1);
}

/// Perf regression for the untap-cost witness: Halo Fountain on a board with
/// many non-creature mana lands cannot produce a new tapped creature, so the
/// cheap precheck must skip the BFS and neither one refresh nor a repeated
/// refresh may clone a whole state per mana source. The same bounded scope
/// covers the direct candidate-validation path and the `activation_block_reasons`
/// display read-out, which both reach the witness outside `legal_actions`.
#[test]
fn halo_fountain_many_lands_witness_work_is_bounded() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    for color in [
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
    ] {
        for _ in 0..5 {
            scenario.add_basic_land(P0, color);
        }
    }
    let runner = scenario.build();
    let root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let before = engine::game::perf_counters::snapshot().state_clone_for_legality;
    let _ = engine::ai_support::legal_actions_full(runner.state());
    assert_eq!(
        engine::game::perf_counters::untap_witness_root_scope_entries() - root_before,
        1,
        "one legal-action refresh must install exactly one shared witness scope"
    );
    let first_delta = engine::game::perf_counters::snapshot().state_clone_for_legality - before;
    let mid = engine::game::perf_counters::snapshot().state_clone_for_legality;
    let _ = engine::ai_support::legal_actions_full(runner.state());
    let second_delta = engine::game::perf_counters::snapshot().state_clone_for_legality - mid;
    assert!(
        first_delta <= 16,
        "a non-creature mana board must be rejected by the witness precheck, not BFS clones: {first_delta}"
    );
    assert!(
        second_delta <= 16,
        "repeated legal-actions refresh must stay cheap: {second_delta}"
    );
    let direct_root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let before_direct = engine::game::perf_counters::snapshot().state_clone_for_legality;
    let _ = validated_candidate_actions(runner.state());
    assert_eq!(
        engine::game::perf_counters::untap_witness_root_scope_entries() - direct_root_before,
        1,
        "direct candidate generation + validation must share one witness scope"
    );
    let direct_delta =
        engine::game::perf_counters::snapshot().state_clone_for_legality - before_direct;
    assert!(
        direct_delta <= 16,
        "direct candidate validation must share the bounded witness scope: {direct_delta}"
    );
    let display_root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let before_display = engine::game::perf_counters::snapshot().state_clone_for_legality;
    let blocked = activation_block_reasons(runner.state());
    assert_eq!(
        engine::game::perf_counters::untap_witness_root_scope_entries() - display_root_before,
        1,
        "the display read-out must install one shared witness scope for all three Halo abilities"
    );
    let display_delta =
        engine::game::perf_counters::snapshot().state_clone_for_legality - before_display;
    assert!(
        blocked.get(&halo).is_some_and(|entries| entries.len() == 3),
        "reach-guard: the display traversal judged all three Halo abilities, got {blocked:?}"
    );
    assert!(
        display_delta <= 16,
        "the display read-out must share the bounded witness scope: {display_delta}"
    );
}

/// CR 601.2g: a board whose mana creatures pass the witness precheck actually
/// enters the bounded search for more than one Halo ability. One refresh (and
/// a second refresh) must install one shared witness scope whose admitted work
/// stays within the test-scoped budget while attempted work exceeds it.
///
/// Mutation sensitivity: removing the budget comparison admits over-budget
/// work so spent > TEST_BUDGET; recording requested only after admission makes
/// requested <= TEST_BUDGET; removing spent recording fails spent > 0;
/// ignoring the scoped override fails the requested > TEST_BUDGET reach.
#[test]
fn halo_fountain_mana_creature_witness_search_stays_within_shared_budget() {
    const TEST_BUDGET: usize = 8;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_halo(&mut scenario);
    for _ in 0..4 {
        scenario.add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE);
    }
    let runner = scenario.build();

    let root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let requested_before = engine::game::perf_counters::untap_witness_scope_work_requested();
    let spent_before = engine::game::perf_counters::untap_witness_scope_work_spent();
    engine::game::casting::with_untap_witness_scope_work_budget(TEST_BUDGET, || {
        let _ = engine::ai_support::legal_actions_full(runner.state());
    });
    let root_delta = engine::game::perf_counters::untap_witness_root_scope_entries() - root_before;
    let requested_delta =
        engine::game::perf_counters::untap_witness_scope_work_requested() - requested_before;
    let spent_delta = engine::game::perf_counters::untap_witness_scope_work_spent() - spent_before;
    assert_eq!(
        root_delta, 1,
        "one refresh must install exactly one shared witness budget/memo scope"
    );
    assert!(
        spent_delta > 0,
        "reach-guard: the mana-creature board must pass the precheck and charge admitted witness work"
    );
    assert!(
        requested_delta > TEST_BUDGET as u64,
        "the bounded search must attempt work past the test budget: {requested_delta} <= {TEST_BUDGET}"
    );
    assert!(
        spent_delta <= TEST_BUDGET as u64,
        "admitted witness work must stay within the test budget: {spent_delta} > {TEST_BUDGET}"
    );
    assert!(
        spent_delta <= requested_delta,
        "spent witness work cannot exceed requested work: {spent_delta} > {requested_delta}"
    );

    let second_root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let second_requested_before = engine::game::perf_counters::untap_witness_scope_work_requested();
    let second_spent_before = engine::game::perf_counters::untap_witness_scope_work_spent();
    engine::game::casting::with_untap_witness_scope_work_budget(TEST_BUDGET, || {
        let _ = engine::ai_support::legal_actions_full(runner.state());
    });
    let second_root_delta =
        engine::game::perf_counters::untap_witness_root_scope_entries() - second_root_before;
    let second_requested_delta =
        engine::game::perf_counters::untap_witness_scope_work_requested() - second_requested_before;
    let second_spent_delta =
        engine::game::perf_counters::untap_witness_scope_work_spent() - second_spent_before;
    assert_eq!(
        second_root_delta, 1,
        "a repeated refresh must install its own single shared witness scope"
    );
    assert!(
        second_spent_delta > 0,
        "reach-guard: the second refresh again runs the bounded witness search"
    );
    assert!(
        second_requested_delta > TEST_BUDGET as u64,
        "the repeated refresh must attempt work past the test budget: {second_requested_delta} <= {TEST_BUDGET}"
    );
    assert!(
        second_spent_delta <= TEST_BUDGET as u64,
        "a repeated refresh must stay within the test budget: {second_spent_delta} > {TEST_BUDGET}"
    );
    assert!(
        second_spent_delta <= second_requested_delta,
        "spent witness work cannot exceed requested work on the second refresh: {second_spent_delta} > {second_requested_delta}"
    );
}

/// CR 601.2g + CR 701.26b: a printed `{Q}` mana-cost ability with no
/// Untap-direction creature-set leg (Order of Whiteclay) can also have its
/// source tapped by Springleaf Drum during its Manual mana window before
/// `{Q}` is paid. A paired board with no tapper still refuses.
#[test]
fn order_of_whiteclay_q_mana_cost_manual_window_can_tap_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let order = scenario
        .add_creature_from_oracle(P0, "Order of Whiteclay", 1, 4, ORDER_OF_WHITECLAY_ORACLE)
        .id();
    let drum = scenario
        .add_artifact_from_oracle(P0, "Springleaf Drum", SPRINGLEAF_DRUM_ORACLE)
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let graveyard_bear = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut runner = scenario.build();
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            } if *source_id == order
        )),
        "Springleaf Drum is a legal CR 601.2g route to tap Order of Whiteclay; legal actions: {actions:?}"
    );
    let direct_root_before = engine::game::perf_counters::untap_witness_root_scope_entries();
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: order,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Manual Order of Whiteclay activation is accepted");
    assert_eq!(
        engine::game::perf_counters::untap_witness_root_scope_entries() - direct_root_before,
        1,
        "the direct Manual activation path must share one witness scope across its early and {{Q}} gates"
    );
    let mut waiting = result.waiting_for;
    if matches!(waiting, WaitingFor::TargetSelection { .. }) {
        waiting = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(graveyard_bear)),
            })
            .expect("choose the graveyard creature card")
            .waiting_for;
    }
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {waiting:?}"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Springleaf Drum in the mana window");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::TapCreatures {
                direction: TapStateChange::Tap,
                ..
            },
        choices,
        ..
    } = &result.waiting_for
    else {
        panic!(
            "expected Springleaf Drum's tap-creature prompt, got {:?}",
            result.waiting_for
        );
    };
    assert!(choices.contains(&order), "Order is a legal Drum tap choice");
    runner
        .act(GameAction::SelectCards { cards: vec![order] })
        .expect("tap Order of Whiteclay for Drum");
    let result = runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("Drum adds white mana");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
        "after Drum resolves the mana window resumes, got {:?}",
        result.waiting_for
    );
    assert!(tapped(runner.state(), order));
    // Tap two of the three Plains for the remaining {1}{W}.
    let plains: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            runner.state().objects.get(id).is_some_and(|obj| {
                obj.controller == P0
                    && obj
                        .card_types
                        .core_types
                        .contains(&engine::types::card_type::CoreType::Land)
            })
        })
        .collect();
    assert!(plains.len() >= 2);
    for land in plains.into_iter().take(2) {
        let result = runner
            .act(GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("tap a Plains in the mana window");
        assert!(
            matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
            "the window remains open after tapping Plains, got {:?}",
            result.waiting_for
        );
    }
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        3
    );
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual Order payment");
    assert!(
        !tapped(runner.state(), order),
        "{{Q}} untapped the now-tapped Order of Whiteclay"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "Order of Whiteclay reached the stack at priority, got {:?}",
        result.waiting_for
    );
    resolve_priority(&mut runner);
    assert_eq!(
        runner.state().objects[&graveyard_bear].zone,
        Zone::Battlefield,
        "the graveyard creature card returned to the battlefield"
    );

    // Paired negative: without Springleaf Drum nothing can tap the untapped
    // Order, so Manual payment cannot satisfy `{Q}`.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let order_neg = scenario
        .add_creature_from_oracle(P0, "Order of Whiteclay", 1, 4, ORDER_OF_WHITECLAY_ORACLE)
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2));
    let mut neg_runner = scenario.build();
    assert!(
        !legal_actions(neg_runner.state())
            .iter()
            .any(|action| matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Manual,
                } if *source_id == order_neg
            )),
        "with no way to tap Order of Whiteclay, Manual is refused"
    );
    assert!(neg_runner
        .act(GameAction::ActivateAbility {
            source_id: order_neg,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .is_err());
}

/// Regression for the shared witness work budget: Halo Fountain's printed
/// 15-target ability is still offered as a Manual activation when fifteen
/// untapped Avacyn's Pilgrims can tap for the mana window, and the complete
/// production path wins the game. The bounded-work many-lands test above stays
/// green because the cheap precheck rejects that board before any search.
#[test]
fn halo_fountain_manual_fifteen_untapped_mana_creatures_offered_and_completes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halo = add_halo(&mut scenario);
    let pilgrims: Vec<ObjectId> = (0..15)
        .map(|_| {
            scenario
                .add_creature_from_oracle(P0, "Avacyn's Pilgrim", 1, 1, AVACYN_PILGRIM_ORACLE)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 2,
                payment_mode: CastPaymentMode::Manual,
            } if *source_id == halo
        )),
        "Halo Fountain's 15-target ability must remain offered as Manual under the shared witness budget; legal actions: {actions:?}"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: halo,
            ability_index: 2,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual 15-target Halo activation opens its mana window");
    assert!(
        matches!(result.waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0),
        "expected the CR 601.2g ManaPayment window, got {:?}",
        result.waiting_for
    );
    for pilgrim in &pilgrims {
        let result = runner
            .act(GameAction::ActivateAbility {
                source_id: *pilgrim,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap_or_else(|error| panic!("tap Avacyn's Pilgrim in the window: {error:?}"));
        assert!(
            matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
            "window remains open after tapping a Pilgrim, got {:?}",
            result.waiting_for
        );
    }
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        15
    );
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finalize the Manual 15-target payment");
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
            "after the mana window Halo's Untap prompt is surfaced, got {:?}",
            result.waiting_for
        );
    };
    assert!(
        pilgrims.iter().all(|id| choices.contains(id)),
        "all fifteen tapped Pilgrims are offered to the Untap cost, got {choices:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: pilgrims.clone(),
        })
        .expect("untap all fifteen Pilgrims");
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve Halo's win ability");
            }
            WaitingFor::GameOver { .. } => break,
            ref other => panic!("unexpected state while resolving Halo's win ability: {other:?}"),
        }
    }
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(winner) } if *winner == P0
        ),
        "Halo Fountain's 15-target ability wins the game, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        pilgrims.iter().all(|id| !tapped(runner.state(), *id)),
        "all fifteen Pilgrims untapped as the cost"
    );
}
