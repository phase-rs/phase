//! Paying life down to 0 while casting a spell must not end the game mid-cast.
//!
//! CR 119.4: paying life equal to your life total is a legal payment. CR 104.3b:
//! a player at 0 or less life loses "the next time a player would receive
//! priority", and CR 704.3 checks state-based actions only then. No player
//! receives priority while a spell is being cast (CR 601.2h) or an ability
//! activated (CR 602.2b), so the caster finishes the cast and only then loses.
//! The same holds while a mana ability is being activated (CR 605.3b), with
//! priority or mid-cast: its color choice stays open at 0 life.
//!
//! The Platinum Angel and Yawgmoth tests are controls: the "can't lose"
//! exception was already honoured, and an activation's life cost is paid as
//! its last cost component, in the same action that puts it on the stack.

use engine::ai_support::legal_actions_full;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ChooseOneOfKind, Effect, ManaContribution,
    ManaProduction, PlayerFilter, QuantityExpr, QuantityModification, ReplacementDefinition,
    TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ManaChoice, ShardChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::{EtbTapState, Zone};

const FUMAROLE: &str =
    "As an additional cost to cast this spell, pay 3 life.\nDestroy target creature and target land.";
const TRINISPHERE: &str = "As long as this artifact is untapped, each spell that would cost less than three mana to cast costs three mana to cast. (Additional mana in the cost may be paid with any color of mana or colorless mana. For example, a spell that would cost {1}{B} to cast costs {2}{B} to cast instead.)";
const TOXIC_DELUGE: &str = "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn.";
const MANA_CONFLUENCE: &str = "{T}, Pay 1 life: Add one mana of any color.";
const PLATINUM_ANGEL: &str =
    "Flying\nYou can't lose the game and your opponents can't win the game.";
const YAWGMOTH: &str = "Protection from Humans\nPay 1 life, Sacrifice another creature: Put a -1/-1 counter on up to one target creature and draw a card.\n{B}{B}, Discard a card: Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)";

fn pool(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn eliminated(runner: &GameRunner) -> bool {
    runner.state().players[P0.0 as usize].is_eliminated
}

fn is_mana_payment(runner: &GameRunner) -> bool {
    matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. })
}

fn p1_won(runner: &GameRunner) -> bool {
    matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(winner) } if winner == P1
    )
}

struct DelugeBoard {
    runner: GameRunner,
    deluge: ObjectId,
    victim: ObjectId,
    confluence: ObjectId,
}

/// Announces Toxic Deluge with X = `x`, leaving the life payment for the
/// same commit as the {2}{B}.
fn cast_toxic_deluge(
    life: i32,
    x: u32,
    floating: &[ManaType],
    platinum_angel: bool,
) -> DelugeBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, life);
    let deluge = scenario
        .add_spell_to_hand_from_oracle(P0, "Toxic Deluge", false, TOXIC_DELUGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let confluence = scenario
        .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
        .id();
    if platinum_angel {
        scenario.add_creature_from_oracle(P0, "Platinum Angel", 4, 4, PLATINUM_ANGEL);
    }
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.with_mana_pool(P0, pool(floating));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&deluge].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: deluge,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Toxic Deluge");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "Toxic Deluge announces X first, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X");
    DelugeBoard {
        runner,
        deluge,
        victim,
        confluence,
    }
}

fn spell_cast(events: &[GameEvent], spell: ObjectId) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == spell))
}

fn pays_life(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::PayLife { .. } => true,
        AbilityCost::Composite { costs } => costs.iter().any(pays_life),
        _ => false,
    }
}

#[test]
fn spell_paid_down_to_zero_life_is_cast_before_the_player_loses() {
    let DelugeBoard {
        mut runner,
        deluge,
        victim,
        ..
    } = cast_toxic_deluge(
        3,
        3,
        &[ManaType::Colorless, ManaType::Colorless, ManaType::Black],
        false,
    );

    // CR 601.2h: Toxic Deluge is still being cast; its {2}{B} is owed.
    assert_eq!(runner.life(P0), 3);
    assert!(
        is_mana_payment(&runner),
        "Toxic Deluge must still be paying its mana cost, got {:?}",
        runner.state().waiting_for
    );

    let events = runner
        .act(GameAction::PassPriority)
        .expect("finish paying {2}{B} from the pool")
        .events;

    // CR 601.2i: the spell became cast...
    assert!(
        spell_cast(&events, deluge),
        "Toxic Deluge must become cast: {events:?}"
    );
    // ...then CR 104.3b + CR 704.5a: P0 loses before it can resolve.
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
}

#[test]
fn mana_ability_leaving_exact_life_mid_cast_does_not_end_the_game_yet() {
    let DelugeBoard {
        mut runner,
        deluge,
        confluence,
        ..
    } = cast_toxic_deluge(4, 3, &[ManaType::Colorless, ManaType::Colorless], false);
    assert_eq!(runner.life(P0), 4);
    assert!(
        is_mana_payment(&runner),
        "Toxic Deluge must be paying its mana cost, got {:?}",
        runner.state().waiting_for
    );

    // CR 117.1d: mana abilities may be activated while paying a spell's cost.
    // Tap Confluence for the {B} the pool is missing, leaving exactly the announced life cost.
    let (_, _, grouped) = legal_actions_full(runner.state());
    let selection = grouped
        .get(&confluence)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. }
                if selection.mana_type == ManaType::Black =>
            {
                Some(selection.clone())
            }
            _ => None,
        })
        .expect("Mana Confluence's {B} is offered mid-cast");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Mana Confluence for {B}");

    // CR 601.2h: still casting; the life payment ended no one's game.
    assert_eq!(runner.life(P0), 3);
    assert!(
        is_mana_payment(&runner),
        "Toxic Deluge must still be paying its mana cost, got {:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::PassPriority)
        .expect("finish paying {2}{B}")
        .events;

    // CR 601.2i, then CR 104.3b + CR 704.5a.
    assert!(
        spell_cast(&events, deluge),
        "Toxic Deluge must become cast: {events:?}"
    );
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
}

/// CR 605.3b: Mana Confluence activated as an ability (not a pre-selected tap)
/// pays its life before asking which color to add. That color choice is part
/// of activating the mana ability, so no one has priority yet.
fn activate_confluence(runner: &mut GameRunner, confluence: ObjectId) {
    let before = runner.life(P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: confluence,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mana Confluence");
    assert_eq!(runner.life(P0), before - 1);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player, .. } if player == P0
        ),
        "the color choice must still be open to P0, got {:?}",
        runner.state().waiting_for
    );
}

fn choose_black(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        })
        .expect("choose black")
        .events
}

fn black_mana_added(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::ManaAdded {
                mana_type: ManaType::Black,
                ..
            }
        )
    })
}

#[test]
fn mana_ability_color_choice_before_the_last_life_mid_cast_stays_open() {
    let DelugeBoard {
        mut runner,
        deluge,
        confluence,
        ..
    } = cast_toxic_deluge(4, 3, &[ManaType::Colorless, ManaType::Colorless], false);
    assert!(is_mana_payment(&runner));

    // CR 117.1d: activated while paying Toxic Deluge's {2}{B}.
    activate_confluence(&mut runner, confluence);
    let mut events = choose_black(&mut runner);
    assert!(black_mana_added(&events), "{events:?}");
    if is_mana_payment(&runner) {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("finish paying {2}{B}")
                .events,
        );
    }

    // CR 601.2i, then CR 104.3b + CR 704.5a.
    assert!(
        spell_cast(&events, deluge),
        "Toxic Deluge must become cast: {events:?}"
    );
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
}

#[test]
fn mana_ability_color_choice_after_the_last_life_at_priority_stays_open() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 1);
    let confluence = scenario
        .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
        .id();
    let mut runner = scenario.build();

    activate_confluence(&mut runner, confluence);
    let events = choose_black(&mut runner);

    // CR 605.3b: the mana ability finishes and adds its mana; then
    // CR 104.3b + CR 704.5a end the game as P0 would receive priority.
    assert!(black_mana_added(&events), "{events:?}");
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
}

#[test]
fn cant_lose_player_keeps_playing_after_paying_down_to_zero_life() {
    let DelugeBoard {
        mut runner, deluge, ..
    } = cast_toxic_deluge(
        3,
        3,
        &[ManaType::Colorless, ManaType::Colorless, ManaType::Black],
        true,
    );
    assert!(is_mana_payment(&runner));
    let events = runner
        .act(GameAction::PassPriority)
        .expect("finish paying {2}{B} from the pool")
        .events;
    assert!(spell_cast(&events, deluge));

    // CR 101.2 + CR 704.5a: Platinum Angel's "can't lose" beats the 0-life SBA,
    // so the priority check after the cast eliminates no one.
    assert_eq!(runner.life(P0), 0);
    assert!(!eliminated(&runner));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&deluge].zone, Zone::Stack);
}

#[test]
fn activation_paid_down_to_zero_life_goes_on_the_stack_before_the_player_loses() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 1);
    let yawgmoth = scenario
        .add_creature_from_oracle(P0, "Yawgmoth, Thran Physician", 2, 4, YAWGMOTH)
        .id();
    let fodder = scenario.add_creature(P0, "Fodder", 1, 1).id();
    scenario.add_creature(P0, "Other Fodder", 1, 1);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Yawgmoth Draw");
    let mut runner = scenario.build();

    let ability_index = runner.state().objects[&yawgmoth]
        .abilities
        .iter()
        .position(|ability| ability.cost.as_ref().is_some_and(pays_life))
        .expect("Yawgmoth's pay-life ability parses");
    runner
        .act(GameAction::ActivateAbility {
            source_id: yawgmoth,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Yawgmoth");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(victim)],
        })
        .expect("target the Bears");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { .. }
    ));
    assert_eq!(runner.life(P0), 1);
    let events = runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("sacrifice the Fodder, completing the cost")
        .events;

    // CR 602.2b + CR 601.2i: the ability was activated and put on the stack...
    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::StackPushed { .. })),
        "Yawgmoth's ability must reach the stack: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::PermanentSacrificed { object_id, .. } if *object_id == fodder
        )),
        "the sacrifice cost was paid: {events:?}"
    );
    // ...then CR 104.3b + CR 704.5a: P0 loses as they would receive priority,
    // before the ability can resolve.
    assert_eq!(runner.life(P0), 0);
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
}

/// A `LoseLife` replacement that keeps the payment's amount but then runs an
/// interactive "gain 1 life" choice (CR 616.1). The life is already paid when
/// that choice opens.
fn life_loss_rider() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::LoseLife)
        .quantity_modification(QuantityModification::Plus { value: 0 })
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )],
                kind: ChooseOneOfKind::Ordinary,
            },
        ))
}

/// The rider's choice opens with P0 at 0 life, still paying the cost.
fn assert_rider_open_at_zero_life(runner: &GameRunner) {
    assert_eq!(runner.life(P0), 0);
    assert!(!eliminated(runner));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseOneOfBranch { player, .. } if player == P0
        ),
        "the replacement's choice must stay open to P0, got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn replacement_choice_after_a_mana_ability_paid_the_last_life_stays_open() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 1);
    let confluence = scenario
        .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
        .id();
    scenario
        .add_creature(P0, "Life-Loss Rider", 0, 1)
        .with_replacement_definition(life_loss_rider());
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: confluence,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mana Confluence");
    // CR 605.3b + CR 616.1: the replacement's choice is part of paying the mana
    // ability's cost, so no one has priority yet.
    assert_rider_open_at_zero_life(&runner);

    // CR 118.3b + CR 119.4: the life was paid when the rider's choice opened;
    // answering it gains 1 life and the activation continues without paying
    // (or asking) again.
    let mut events = runner
        .act(GameAction::ChooseBranch { index: 0 })
        .expect("gain 1 life")
        .events;
    assert_eq!(runner.life(P0), 1);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player, .. } if player == P0
        ),
        "the rider must not reopen; the activation asks for its color next, got {:?}",
        runner.state().waiting_for
    );
    events.extend(choose_black(&mut runner));

    // CR 605.3b: the mana ability resolves and adds its mana.
    assert!(black_mana_added(&events), "{events:?}");
    assert_eq!(runner.life(P0), 1);
    assert!(!eliminated(&runner));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn mana_ability_life_cost_awaiting_replacement_ordering_is_paid_exactly_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 10);
    let confluence = scenario
        .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
        .id();
    scenario
        .add_creature(P0, "Life-Loss Modifiers", 0, 1)
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::DOUBLE)
                .description("Double".to_string()),
        )
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::Plus { value: 1 })
                .description("Plus one".to_string()),
        );
    let mut runner = scenario.build();

    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: confluence,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mana Confluence")
        .events;
    // CR 616.1: the life payment waits for its replacements to be ordered;
    // nothing is deducted yet.
    assert_eq!(runner.life(P0), 10);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("order the replacements")
            .events,
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ) {
        events.extend(choose_black(&mut runner));
    }

    // The ordered payment is delivered once, and the activation finishes.
    let losses: Vec<i32> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == P0 && *amount < 0 => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(
        losses.len(),
        1,
        "the life cost is paid exactly once: {losses:?}"
    );
    assert_eq!(runner.life(P0), 10 + losses[0]);
    assert!(black_mana_added(&events), "{events:?}");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// A synthetic mana ability whose own cost includes a Phyrexian mana sub-cost:
/// `{1}{B/P}, {T}: Add {G}`, with a Plains to fund the {1} (so the sub-cost is
/// paid by auto-tapping another source). No printed card is verified for this
/// exact cost; the engine accepts the shape, so it is pinned by a fixture.
fn phyrexian_costed_mana_source(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Phyrexian-Costed Mana Witness", "")
        .with_ability_definition(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::PhyrexianBlack],
                            generic: 1,
                        },
                    },
                    AbilityCost::Tap,
                ],
            }),
        )
        .id()
}

#[test]
fn phyrexian_life_in_a_mana_ability_sub_cost_is_paid_once_around_a_replacement_rider() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 10);
    let source = phyrexian_costed_mana_source(&mut scenario);
    scenario
        .add_creature(P0, "Life-Loss Rider", 0, 1)
        .with_replacement_definition(life_loss_rider());
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.cost, Some(AbilityCost::Composite { .. }))
                && matches!(*ability.effect, Effect::Mana { .. })
        })
        .expect("the witness has its mana ability");

    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the witness")
        .events;
    // CR 107.4f + CR 118.3b: a Plains is tapped for {1} and {B/P} is paid with
    // 2 life; the rider's choice is still part of paying the cost.
    assert_eq!(
        runner.life(P0),
        8,
        "waiting {:?} events {events:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseOneOfBranch { player, .. } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::ChooseBranch { index: 0 })
            .expect("gain 1 life; the activation finishes without paying again")
            .events,
    );

    // One mana spend (the Plains' {W} for {1}) and one life payment, then the
    // ability adds its {G}.
    assert_eq!(runner.life(P0), 9);
    let pool_after = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(pool_after.count_color(ManaType::White), 0);
    assert_eq!(pool_after.count_color(ManaType::Green), 1);
    let losses = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::LifeChanged { player_id, amount, .. } if *player_id == P0 && *amount < 0
            )
        })
        .count();
    assert_eq!(losses, 1, "{events:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ManaAdded {
                mana_type: ManaType::Green,
                ..
            }
        )),
        "{events:?}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn replacement_choice_after_a_spell_cost_paid_the_last_life_stays_open() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 3);
    let fumarole = scenario
        .add_spell_to_hand_from_oracle(P0, "Fumarole", false, FUMAROLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    scenario
        .add_creature(P0, "Life-Loss Rider", 0, 1)
        .with_replacement_definition(life_loss_rider());
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Green);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Black,
            ManaType::Red,
        ]),
    );
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&fumarole].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: fumarole,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Fumarole");
    // CR 601.2c: one target per slot, in written order.
    for target in [bears, land] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the target");
    }
    // CR 601.2h + CR 616.1: the 3 life is paid, and the replacement's choice is
    // still part of paying Fumarole's cost.
    assert_rider_open_at_zero_life(&runner);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert!(runner.state().pending_deferred_life_cost_resume.is_some());
    assert!(matches!(
        &runner.state().stack[0].kind,
        engine::types::game_state::StackEntryKind::Spell { ability: None, .. }
    ));
    assert!(
        engine::game::visibility::filter_state_for_viewer(runner.state(), P1)
            .pending_deferred_life_cost_resume
            .is_none()
    );
    round_trip(&mut runner);
    let Some(engine::types::game_state::DeferredLifeCostResume::Cast {
        pending: Some(pending),
        ..
    }) = &runner.state().pending_deferred_life_cost_resume
    else {
        panic!("restore lost the replacement's spell");
    };
    assert_eq!(pending.prepaid_actual_mana_spent, Some(5));
    assert!(pending.prepaid_finalization.is_some());
    assert!(pending.unpaid_spell_costs.is_empty());
    let events = runner
        .act(GameAction::ChooseBranch { index: 0 })
        .expect("gain 1 life")
        .events;
    assert_cast_once(&runner, &events, fumarole);
    assert_eq!(runner.life(P0), 1);

    assert!(
        spell_cast(&events, fumarole),
        "Fumarole must become cast: {events:?}"
    );
    assert!(!eliminated(&runner));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// No printed card asks its controller something after life is lost: Bloodletter of Aclazotz,
/// the nearest, only doubles the loss. The rider makes the payment stop between two symbols.
#[test]
fn life_announced_beside_trinisphere_is_paid_once_around_a_replacement_rider() {
    // Dismember. With both symbols announced as life, Trinisphere makes it three mana
    // (CR 601.2b, CR 601.2f).
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 10);
    let text = "({B/P} can be paid with either {B} or 2 life.)\nTarget creature gets -5/-5 until end of turn.";
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dismember", true, text)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack; 2],
            generic: 1,
        })
        .id();
    scenario.add_artifact_from_oracle(P1, "Trinisphere", TRINISPHERE);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let other_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario
        .add_creature(P0, "Life-Loss Rider", 0, 1)
        .with_replacement_definition(life_loss_rider());
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 3]));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    for action in [
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
        GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife; 2],
        },
    ] {
        runner
            .act(action)
            .expect("life is announced for both symbols");
    }
    // Each payment opens the rider's choice, and nothing else is paid before it is made.
    for life in [8, 7] {
        assert_eq!(runner.life(P0), life);
        assert_eq!(runner.state().players[0].mana_pool.total(), 3);
        runner
            .act(GameAction::ChooseBranch { index: 0 })
            .expect("gain 1 life");
    }
    assert_eq!(runner.life(P0), 8);
    // After an interruption, the player confirms the mana payment.
    runner.act(GameAction::PassPriority).expect("three mana");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&spell].mana_spent_to_cast_amount, 3);
    // The target was chosen before the pause.
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&other_bears].zone, Zone::Battlefield);
}

/// At 3 life, Ancient Tomb would take the last life after Gut Shot's 2 life is paid, so the player
/// taps, also where a replacement rider interrupts the life payment.
#[test]
fn the_player_taps_after_an_interrupted_life_payment_beside_trinisphere() {
    for interrupted in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain).with_life(P0, 3);
        let text = "({R/P} can be paid with either {R} or 2 life.)\nGut Shot deals 1 damage to any target.";
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Gut Shot", true, text)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianRed],
                generic: 0,
            })
            .id();
        scenario.add_artifact_from_oracle(P1, "Trinisphere", TRINISPHERE);
        let text = "{T}: Add {C}{C}. This land deals 2 damage to you.";
        let tomb = scenario.add_land_from_oracle(P0, "Ancient Tomb", text).id();
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        if interrupted {
            scenario
                .add_creature(P0, "Life-Loss Rider", 0, 1)
                .with_replacement_definition(life_loss_rider());
        }
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&spell].card_id;
        for action in [
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife],
            },
        ] {
            runner.act(action).expect("life is announced");
        }
        if interrupted {
            runner
                .act(GameAction::ChooseBranch { index: 0 })
                .expect("gain 1 life");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ),
            "the player taps, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.life(P0), 1 + i32::from(interrupted));
        assert!(!runner.state().objects[&tomb].tapped);
    }
}

/// A `Moved` replacement sending a card headed to exile to the graveyard.
/// Two of them compete, so CR 616.1 asks the affected card's controller to
/// order them.
fn redirect_exile_to_graveyard() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::Moved)
        .destination_zone(Zone::Exile)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                destination: Zone::Graveyard,
                origin: None,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        ))
}

#[test]
fn foretell_paid_with_the_last_life_finishes_before_the_player_loses() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 1);
    let foretold = scenario
        .add_spell_to_hand(P0, "Foretell Witness", false)
        .with_mana_cost(ManaCost::generic(5))
        .with_keyword(Keyword::Foretell(ManaCost::generic(3)))
        .id();
    for name in ["First Exile Redirect", "Second Exile Redirect"] {
        scenario
            .add_creature(P0, name, 0, 0)
            .as_enchantment()
            .with_replacement_definition(redirect_exile_to_graveyard());
    }
    scenario
        .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
        .id();
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&foretold].card_id;
    runner
        .act(GameAction::Foretell {
            object_id: foretold,
            card_id,
        })
        .expect("foretell pays {2}, the second with Mana Confluence's life");

    // CR 116.2h: foretelling is a special action; the exile move's CR 616.1
    // ordering choice is part of it, so no one has priority yet.
    assert_eq!(runner.life(P0), 0);
    assert!(!eliminated(&runner));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "the exile move's replacement choice must stay open to P0, got {:?}",
        runner.state().waiting_for
    );

    let events = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("order the redirects")
        .events;

    // The special action completes (the card is redirected to the graveyard,
    // so it is not foretold), then CR 104.3b + CR 704.5a end the game.
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Graveyard,
                ..
            } if *object_id == foretold
        )),
        "the foretell move must finish before the loss: {events:?}"
    );
    assert!(runner.state().pending_cost_move_resume.is_none());
    assert!(!runner.state().objects[&foretold].foretold);
    assert!(eliminated(&runner));
    assert!(p1_won(&runner), "got {:?}", runner.state().waiting_for);
}

fn round_trip(runner: &mut GameRunner) {
    use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};
    let save = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let state = serde_json::from_slice::<PersistedGameState>(&save)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    *runner = GameRunner::from_state(state);
}

fn manual_cast(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    }
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == spell))
}

fn assert_cast_once(runner: &GameRunner, events: &[GameEvent], spell: ObjectId) {
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == spell))
            .count(),
        1
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, spell);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

struct FumaroleBoard {
    runner: GameRunner,
    spell: ObjectId,
    bears: ObjectId,
    forest: Option<ObjectId>,
    sources: Option<(ObjectId, ObjectId)>,
}

#[derive(Clone, Copy)]
enum FumaroleMana {
    Funded,
    NeedsRedSource,
}

#[derive(Clone, Copy)]
enum LandTarget {
    Forest,
    Missing,
}

fn fumarole_board(life: i32, mana: FumaroleMana, land: LandTarget) -> FumaroleBoard {
    fumarole_with(life, mana, land, |_| {}).0
}

fn fumarole_with<T>(
    life: i32,
    supply: FumaroleMana,
    land: LandTarget,
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (FumaroleBoard, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, life);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fumarole", false, FUMAROLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let db = crate::support::shared_card_db().unwrap();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    // A second legal creature keeps the engine from selecting the only pair.
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let forest = match land {
        LandTarget::Forest => Some(scenario.add_basic_land(P1, ManaColor::Green)),
        LandTarget::Missing => None,
    };
    let mut mana = vec![ManaType::Colorless; 3];
    mana.push(ManaType::Black);
    let sources = match supply {
        FumaroleMana::Funded => {
            mana.push(ManaType::Red);
            None
        }
        FumaroleMana::NeedsRedSource => Some((
            scenario.add_basic_land(P0, ManaColor::Red),
            scenario
                .add_land_from_oracle(P0, "Mana Confluence", MANA_CONFLUENCE)
                .id(),
        )),
    };
    scenario.with_mana_pool(P0, pool(&mana));
    let extra = setup(&mut scenario);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    (
        FumaroleBoard {
            runner,
            spell,
            bears,
            forest,
            sources,
        },
        extra,
    )
}

fn announce_fumarole(runner: &mut GameRunner, spell: ObjectId, bears: ObjectId, land: ObjectId) {
    assert!(offered(runner, spell));
    runner.act(manual_cast(runner, spell)).unwrap();
    for id in [bears, land] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(id)),
            })
            .unwrap();
    }
    assert!(is_mana_payment(runner));
}

#[test]
fn funded_fumarole_keeps_life_until_pass() {
    let FumaroleBoard { runner, spell, .. } =
        fumarole_board(4, FumaroleMana::Funded, LandTarget::Missing);
    assert!(!offered(&runner, spell));
    let FumaroleBoard {
        mut runner,
        spell,
        bears,
        forest,
        ..
    } = fumarole_board(4, FumaroleMana::Funded, LandTarget::Forest);
    let forest = forest.unwrap();
    announce_fumarole(&mut runner, spell, bears, forest);
    assert_eq!(runner.life(P0), 4);
    assert_eq!(runner.state().players[0].mana_pool.total(), 5);
    assert_eq!(
        runner
            .state()
            .pending_cast
            .as_ref()
            .unwrap()
            .unpaid_spell_costs
            .len(),
        1
    );
    round_trip(&mut runner);
    let events = runner.act(GameAction::PassPriority).unwrap().events;
    assert_cast_once(&runner, &events, spell);
    assert_eq!(runner.life(P0), 1);
    runner.resolve_top();
    for id in [spell, bears, forest] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
}

// CR 734.1: even an irreversible mana activation leaves the spell
// itself reversible. The Altar's mana must still be in the restored pool.
#[test]
fn failed_spell_keeps_colossus_shuffle() {
    let db = crate::support::shared_card_db().unwrap();
    let (board, (altar, colossus)) =
        fumarole_with(3, FumaroleMana::NeedsRedSource, LandTarget::Forest, |s| {
            s.add_real_card(P0, "Island", Zone::Library, db);
            s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
            (
                s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db),
                s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db),
            )
        });
    let FumaroleBoard {
        mut runner,
        spell,
        bears,
        forest,
        sources,
    } = board;
    announce_fumarole(&mut runner, spell, bears, forest.unwrap());
    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![colossus],
        })
        .unwrap();
    assert!(runner.state().players[0].library.contains(&colossus));
    assert_eq!(runner.state().players[0].mana_pool.total(), 6);
    fail_with_confluence(&mut runner, spell, sources.unwrap().1);
    assert_eq!(runner.state().objects[&colossus].zone, Zone::Library);
    assert!(runner.state().players[0].library.contains(&colossus));
    assert!(runner.state().stack.is_empty());
}

// CR 117.5 + CR 603.3: a surviving mana ability's ordinary trigger
// must reach the stack before priority.
#[test]
fn failed_spell_keeps_vilis_trigger() {
    let (board, vilis) = fumarole_with(3, FumaroleMana::NeedsRedSource, LandTarget::Forest, |s| {
        s.add_card_to_library_top(P0, "Island");
        s.add_creature_from_oracle(P0, "Vilis, Broker of Blood", 8, 8,
            "Flying\n{B}, Pay 2 life: Target creature gets -1/-1 until end of turn.\nWhenever you lose life, draw that many cards.").id()
    });
    let FumaroleBoard {
        mut runner,
        spell,
        bears,
        forest,
        sources,
    } = board;
    announce_fumarole(&mut runner, spell, bears, forest.unwrap());
    fail_with_confluence(&mut runner, spell, sources.unwrap().1);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, vilis);
    let hand = runner.state().players[0].hand.len();
    runner.resolve_top();
    assert_eq!(runner.state().players[0].hand.len(), hand + 1);
}

fn fail_with_confluence(runner: &mut GameRunner, spell: ObjectId, confluence: ObjectId) {
    let (_, _, actions) = legal_actions_full(runner.state());
    let red = actions[&confluence]
        .iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
            if selection.mana_type == ManaType::Red)
        })
        .unwrap();
    runner.act(red.clone()).unwrap();
    assert_eq!(runner.life(P0), 2);
    assert!(is_mana_payment(runner));
    let mana = runner.state().players[0].mana_pool.clone();
    assert_eq!(mana.count_color(ManaType::Red), 1);
    let events = runner.act(GameAction::PassPriority).unwrap().events;
    assert!(!spell_cast(&events, spell));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert!(runner.state().pending_cast.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.life(P0), 2);
    assert!(runner.state().objects[&confluence].tapped);
    assert_eq!(runner.state().players[0].mana_pool, mana);
}

#[test]
fn mixed_manual_wrong_source_reverses_announcement() {
    let FumaroleBoard {
        mut runner,
        spell,
        bears,
        forest,
        sources,
    } = fumarole_board(3, FumaroleMana::NeedsRedSource, LandTarget::Forest);
    let forest = forest.unwrap();
    let (mountain, confluence) = sources.unwrap();
    announce_fumarole(&mut runner, spell, bears, forest);
    assert!(runner.act(GameAction::PassPriority).is_err());
    assert!(is_mana_payment(&runner));
    assert_eq!(runner.state().players[0].mana_pool.total(), 4);
    assert_eq!(runner.life(P0), 3);
    for source in [mountain, confluence] {
        let mut trial = GameRunner::from_state(runner.state().clone());
        let (_, _, actions) = legal_actions_full(trial.state());
        let action = actions[&source]
            .iter()
            .find(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.mana_type == ManaType::Red)
            })
            .expect("the chosen source can produce red")
            .clone();
        trial.act(action).unwrap();
        assert_eq!(trial.state().players[0].mana_pool.total(), 5);
        if source == mountain {
            let events = trial.act(GameAction::PassPriority).unwrap().events;
            assert!(spell_cast(&events, spell));
            assert!(p1_won(&trial));
            continue;
        }
        assert_eq!(trial.life(P0), 2);
        let events = trial.act(GameAction::PassPriority).unwrap().events;
        assert!(!spell_cast(&events, spell));
        assert_eq!(trial.state().objects[&spell].zone, Zone::Hand);
        assert!(trial.state().pending_cast.is_none() && trial.state().stack.is_empty());
        for id in [bears, forest] {
            assert_eq!(trial.state().objects[&id].zone, Zone::Battlefield);
        }
        assert!(trial.state().objects[&confluence].tapped);
        assert!(!trial.state().objects[&mountain].tapped);
        assert_eq!(
            trial.state().players[0]
                .mana_pool
                .count_color(ManaType::Red),
            1
        );
        assert_eq!(trial.life(P0), 2);
        assert_eq!(trial.state().players[0].mana_pool.total(), 5);
    }
}

#[test]
fn forced_discard_survives_payment_restore() {
    let db = crate::support::shared_card_db().unwrap();
    for count in [1, 0, 2] {
        let mut scenario = GameScenario::new();
        scenario
            .at_phase(Phase::PreCombatMain)
            .with_mana_pool(P0, pool(&[ManaType::Colorless, ManaType::Red]));
        let spell = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Thrill of Possibility",
                true,
                "As an additional cost to cast this spell, discard a card.\nDraw two cards.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            })
            .id();
        let cards: Vec<_> = (0..count)
            .map(|_| scenario.add_real_card(P0, "Island", Zone::Hand, db))
            .collect();
        let draws =
            ["Forest", "Mountain"].map(|name| scenario.add_real_card(P0, name, Zone::Library, db));
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        assert_eq!(offered(&runner, spell), count > 0);
        if count == 0 {
            assert!(runner.act(manual_cast(&runner, spell)).is_err());
            continue;
        }
        runner.act(manual_cast(&runner, spell)).unwrap();
        assert!(is_mana_payment(&runner));
        assert!(cards
            .iter()
            .all(|id| runner.state().players[0].hand.contains(id)
                && runner.state().objects[id].zone == Zone::Hand));
        let view = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
        assert!(cards
            .iter()
            .all(|id| !view.objects[id].display_visible_to_viewer));
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("unpaid_spell_costs"));
        let mut cancel = GameRunner::from_state(runner.state().clone());
        cancel.act(GameAction::CancelCast).unwrap();
        assert!(cancel.state().players[0].hand.contains(&cards[0]));
        round_trip(&mut runner);
        let events = runner.act(GameAction::PassPriority).unwrap().events;
        if count == 2 {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::PayCost { .. }
            ));
            let chosen = runner
                .act(GameAction::SelectCards {
                    cards: vec![cards[1]],
                })
                .unwrap();
            assert_cast_once(&runner, &chosen.events, spell);
            assert_eq!(runner.state().objects[&cards[1]].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Hand);
            continue;
        }
        assert_cast_once(&runner, &events, spell);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::Discarded { object_id, .. } if *object_id == cards[0]))
                .count(),
            1
        );
        assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
        runner.resolve_top();
        assert!(runner.state().players[0].hand.iter().eq(draws.iter()));
    }
}

#[test]
fn confluence_at_one_life_keeps_zero_x_cast_open_until_completion() {
    let DelugeBoard {
        mut runner,
        deluge,
        confluence,
        ..
    } = cast_toxic_deluge(1, 0, &[ManaType::Colorless, ManaType::Colorless], false);
    assert!(is_mana_payment(&runner));
    // CR 704.3 + CR 119.4b: the color choice stays open at zero and paying zero is legal.
    activate_confluence(&mut runner, confluence);
    assert_eq!(runner.life(P0), 0);
    assert!(!eliminated(&runner));
    assert_eq!(
        runner.state().pending_cast.as_ref().unwrap().object_id,
        deluge
    );
    let mut events = choose_black(&mut runner);
    assert!(black_mana_added(&events));
    if is_mana_payment(&runner) {
        assert!(!eliminated(&runner));
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    let loss = events
        .iter()
        .position(|event| matches!(event, GameEvent::PlayerLost { player_id: P0, .. }))
        .expect("caster loses after completing the spell");
    assert!(spell_cast(&events[..loss], deluge));
    assert!(eliminated(&runner) && p1_won(&runner));
}
