//! Runtime regressions for Chandra, Torch of Defiance's first loyalty ability
//! and its bare paid same-chain-exile cast class sibling Vaan, Street Thief.
//!
//! Evolving Door, the class's third printed member, is a documented residual
//! gap at runtime: its pre-existing AST does not exile the found card, so the
//! tracked-set cast binding stays empty and no paid offer opens. Its parser
//! AST shape is covered by the P1 parser shape test instead.
//!
//! CR 608.2g: an effect that lets a player cast a spell during resolution casts
//! it as the effect resolves; no later priority window exists, so no lingering
//! permission may remain. CR 608.2d: the player cannot choose an illegal or
//! impossible option, so an exiled land, a spell with no legal target, or a
//! spell whose required additional cost cannot be paid (CR 601.2b + CR 601.2h)
//! is not offered and the "If you don't" decline branch runs. CR 608.2c +
//! CR 601.2i: once the cast commits, the optional-effect-performed gate flips
//! and the decline branch does not run. CR 305.1: a land is never a spell.
//!
//! Every printed card under test is built from its verbatim Oracle text (or
//! `add_real_card` from the committed integration fixture for Chandra, Torch of
//! Defiance) and driven through the production `GameAction` pipeline.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, Effect, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// Vaan, Street Thief — verbatim Oracle text.
const VAAN_ORACLE: &str = "Whenever one or more Scouts, Pirates, and/or Rogues you control deal combat damage to a player, exile the top card of that player's library. You may cast it. If you don't, create a Treasure token.\nWhenever you cast a spell you don't own, put a +1/+1 counter on each Scout, Pirate, and Rogue you control.";

/// Shock — verbatim Oracle text.
const SHOCK_ORACLE: &str = "Shock deals 2 damage to any target.";

/// Lightning Bolt — verbatim Oracle text.
const LIGHTNING_BOLT_ORACLE: &str = "Lightning Bolt deals 3 damage to any target.";

/// Murder — verbatim Oracle text.
const MURDER_ORACLE: &str = "Destroy target creature.";

/// Village Rites — verbatim Oracle text.
const VILLAGE_RITES_ORACLE: &str =
    "As an additional cost to cast this spell, sacrifice a creature.\nDraw two cards.";

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

fn exile_top_loyalty_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            ability.cost == Some(AbilityCost::Loyalty { amount: 1 })
                && matches!(&*ability.effect, Effect::ExileTop { .. })
        })
        .unwrap_or_else(|| panic!("expected the [+1] exile-top loyalty ability on Chandra"))
}

fn activate_exile_top_loyalty(runner: &mut GameRunner, source: ObjectId) {
    let ability_index = exile_top_loyalty_index(runner, source);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the exile-top loyalty ability");
}

fn loyalty_of(runner: &GameRunner, id: ObjectId) -> Option<u32> {
    runner.state().objects[&id].loyalty(Reader::Outside)
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).unwrap_or(0),
        object.toughness(Reader::Outside).unwrap_or(0),
    )
}

fn hand_counts(runner: &GameRunner) -> Vec<usize> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.hand.len())
        .collect()
}

fn assert_no_casting_permissions(runner: &GameRunner, card: ObjectId, what: &str) {
    assert!(
        runner.state().objects[&card].casting_permissions.is_empty(),
        "{what}: no lingering casting permission may remain on the card, got {:?}",
        runner.state().objects[&card].casting_permissions
    );
}

fn assert_priority_with_empty_stack(runner: &GameRunner, what: &str) {
    let waiting = &runner.state().waiting_for;
    assert!(
        matches!(waiting, WaitingFor::Priority { player } if *player == P0),
        "{what}: expected P0 priority with an empty stack, got {waiting:?}"
    );
    assert!(
        runner.state().stack.is_empty(),
        "{what}: expected an empty stack, got {:?}",
        runner.state().stack
    );
}

fn treasure_count(runner: &GameRunner, controller: PlayerId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|object| {
            object.controller == controller
                && object.zone == Zone::Battlefield
                && object.is_token
                && object.name == "Treasure Token"
        })
        .count()
}

/// Drive Chandra's activated ability (already on the stack) to its paid cast
/// offer, panicking on the base optional-effect prompt or any unexpected state.
fn drive_chandra_to_paid_cast_offer(runner: &mut GameRunner, what: &str) -> ObjectId {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                assert!(
                    !runner.state().stack.is_empty(),
                    "{what}: the stack emptied without opening the paid cast offer"
                );
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => panic!(
                "{what}: an OptionalEffectChoice opened instead of a paid CastOffer — the bare paid cast must be mandatory and resolve during resolution"
            ),
            WaitingFor::CastOffer {
                player,
                kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
                ..
            } => {
                assert_eq!(player, P0, "{what}: P0 is the offer's player");
                return hit_card;
            }
            WaitingFor::CastOffer { kind, .. } => {
                panic!("{what}: unexpected CastOffer kind {kind:?}")
            }
            other => panic!("{what}: unexpected waiting state {other:?}"),
        }
    }
    panic!("{what}: never reached the paid cast offer");
}

/// Drive a resolved ability that must complete without opening any offer,
/// panicking on an optional-effect prompt or a cast offer.
fn resolve_without_any_offer(runner: &mut GameRunner, what: &str) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::CastOffer { .. } => {
                panic!("{what}: a paid CastOffer opened for an uncastable card")
            }
            WaitingFor::OptionalEffectChoice { .. } => panic!(
                "{what}: an OptionalEffectChoice opened instead of the decline branch running"
            ),
            other => panic!("{what}: unexpected waiting state {other:?}"),
        }
    }
    panic!("{what}: resolution did not settle");
}

/// Accept the open paid cast offer for a targeted {R} instant, announce
/// `target`, pay the printed cost from a battlefield Mountain, and stop once
/// the cast commits with priority.
fn accept_paid_offer_and_cast(runner: &mut GameRunner, target: PlayerId, what: &str) {
    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the paid cast offer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "{what}: CR 601.2c — the cast must announce its target before payment, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        })
        .expect("choose the spell's target");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{what}: CR 601.2f — the paid cast must open manual mana payment, got {:?}",
        runner.state().waiting_for
    );
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay the printed cost from the battlefield Mountain");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("{what}: unexpected state after payment: {other:?}"),
        }
    }
    panic!("{what}: payment did not settle into priority");
}

/// Local copy of the combat-entry driver (the new module lives in `shard_2`,
/// so it cannot import the `main.rs` support helper).
fn to_declare_attackers(runner: &mut GameRunner, attacker: PlayerId) {
    runner.state_mut().active_player = attacker;
    runner.state_mut().priority_player = attacker;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: attacker };
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            _ => {
                if runner.act(GameAction::PassPriority).is_err() {
                    return;
                }
            }
        }
    }
}

/// Drive an unblocked Vaan attack through combat damage until Vaan's trigger
/// opens its paid cast offer.
fn drive_vaan_damage_trigger_to_cast_offer(runner: &mut GameRunner, what: &str) -> ObjectId {
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer {
                player,
                kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
                ..
            } => {
                assert_eq!(player, P0, "{what}: P0 is the offer's player");
                return hit_card;
            }
            WaitingFor::CastOffer { kind, .. } => {
                panic!("{what}: unexpected CastOffer kind {kind:?}")
            }
            WaitingFor::OptionalEffectChoice { .. } => panic!(
                "{what}: an OptionalEffectChoice opened instead of Vaan's paid CastOffer — the bare paid cast must be mandatory and resolve during resolution"
            ),
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority through combat and Vaan's trigger");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("P1 blocks nothing");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::DeclareAttackers { .. } => {
                panic!("{what}: still in declare attackers — declare attackers before driving")
            }
            other => panic!("{what}: unexpected waiting state {other:?}"),
        }
    }
    panic!("{what}: never reached Vaan's paid cast offer");
}

/// Drive an unblocked Vaan attack until Vaan's damage trigger has resolved
/// without opening any offer (the land sub-case).
fn drive_vaan_trigger_without_offer(runner: &mut GameRunner, vaan: ObjectId, what: &str) {
    let mut saw_vaan_trigger = false;
    for _ in 0..200 {
        if runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == vaan)
        {
            saw_vaan_trigger = true;
        }
        if saw_vaan_trigger
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority through combat and Vaan's trigger");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("P1 blocks nothing");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::CastOffer { .. } => {
                panic!("{what}: a paid CastOffer opened for an uncastable card")
            }
            WaitingFor::OptionalEffectChoice { .. } => panic!(
                "{what}: an OptionalEffectChoice opened instead of the decline branch running"
            ),
            other => panic!("{what}: unexpected waiting state {other:?}"),
        }
    }
    panic!("{what}: Vaan's damage trigger did not resolve");
}

/// CR 608.2g + CR 608.2d + CR 608.2c: Chandra, Torch of Defiance's first loyalty
/// ability exiles the top card — a land — and deals 2 damage to each opponent
/// without ever opening a cast offer; the land stays exiled.
#[test]
fn chandra_first_ability_exiles_land_and_deals_two_to_each_opponent_without_offer() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let island = scenario
        .add_land_to_library_top(P0, "Island")
        .with_subtypes(vec!["Island"])
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let hands_before = hand_counts(&runner);
    assert_eq!(
        runner.state().objects[&island].zone,
        Zone::Library,
        "reach guard: Island starts on top of P0's library"
    );
    assert_eq!(
        loyalty_of(&runner, chandra),
        Some(4),
        "Chandra enters with printed loyalty 4 (CR 306.5b)"
    );

    activate_exile_top_loyalty(&mut runner, chandra);
    assert_eq!(
        loyalty_of(&runner, chandra),
        Some(5),
        "CR 606.4: the +1 cost is paid at activation"
    );
    resolve_without_any_offer(&mut runner, "Chandra land exile");

    assert_eq!(
        loyalty_of(&runner, chandra),
        Some(5),
        "Chandra remains at 5 loyalty"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert_eq!(
        runner.life(P1),
        18,
        "CR 608.2g: the exiled land was not cast, so the decline branch deals 2 to P1"
    );
    assert_eq!(
        runner.life(P2),
        18,
        "and the decline branch deals 2 to the other opponent P2"
    );
    assert_eq!(
        runner.state().objects[&island].zone,
        Zone::Exile,
        "the exiled land stays exiled"
    );
    assert_no_casting_permissions(&runner, island, "Chandra land exile");
    assert_eq!(hand_counts(&runner), hands_before, "hand counts unchanged");
    assert_priority_with_empty_stack(&runner, "Chandra land exile");
}

/// CR 608.2g + CR 608.2c: declining the paid offer for the exiled Shock leaves
/// it exiled, opens no lingering permission, and runs the "If you don't" branch
/// for 2 damage to each opponent.
#[test]
fn chandra_first_ability_declines_offer_and_deals_two_to_each_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let _mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let shock = scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .from_oracle_text(SHOCK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let hands_before = hand_counts(&runner);

    activate_exile_top_loyalty(&mut runner, chandra);
    let offered = drive_chandra_to_paid_cast_offer(&mut runner, "Chandra Shock decline");
    assert_eq!(
        offered, shock,
        "the paid offer must target the exiled Shock"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "Shock is exiled before the answer"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1), runner.life(P2)),
        (20, 20, 20),
        "reach guard: no damage before the decline is answered"
    );

    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline the paid cast offer");
    runner.advance_until_stack_empty();

    assert_eq!(
        (runner.life(P0), runner.life(P1), runner.life(P2)),
        (20, 18, 18),
        "declining runs the decline branch: 2 damage to each opponent"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "the declined card stays exiled"
    );
    assert_no_casting_permissions(&runner, shock, "Chandra Shock decline");
    assert_eq!(hand_counts(&runner), hands_before, "hand counts unchanged");
    assert_priority_with_empty_stack(&runner, "Chandra Shock decline");
}

/// CR 608.2g + CR 601.2i + CR 608.2c: accepting the offer casts the exiled Shock
/// during resolution at its printed cost; the cast commits onto the stack, the
/// "If you don't" branch is suppressed, no lingering permission remains, and
/// Shock resolves to its owner's graveyard.
#[test]
fn chandra_first_ability_casts_exiled_spell_during_resolution_and_skips_decline_damage() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let shock = scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .from_oracle_text(SHOCK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let hands_before = hand_counts(&runner);

    activate_exile_top_loyalty(&mut runner, chandra);
    let offered = drive_chandra_to_paid_cast_offer(&mut runner, "Chandra Shock cast");
    assert_eq!(
        offered, shock,
        "the paid offer must target the exiled Shock"
    );

    accept_paid_offer_and_cast(&mut runner, P1, "Chandra Shock cast");
    assert_eq!(
        runner.life(P1),
        20,
        "CR 608.2c: the committed cast suppresses the \"If you don't\" branch — P1 is still at 20 before Shock resolves"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == shock && entry.controller == P0),
        "Shock must be on the stack controlled by P0, got {:?}",
        runner.state().stack
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Stack,
        "the exiled card is on the stack"
    );
    assert!(
        runner.state().objects[&mountain].tapped,
        "the printed {{R}} cost was paid from the Mountain"
    );
    assert_no_casting_permissions(&runner, shock, "Chandra Shock cast commit");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "cast commit returns priority, got {:?}",
        runner.state().waiting_for
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.life(P1),
        18,
        "P1 takes exactly Shock's 2 damage once (no extra Chandra damage)"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Graveyard,
        "Shock resolves to its owner's graveyard"
    );
    assert_eq!(hand_counts(&runner), hands_before, "hand counts unchanged");
    assert_no_casting_permissions(&runner, shock, "Chandra Shock cast resolved");
    assert_priority_with_empty_stack(&runner, "Chandra Shock cast resolved");
}

/// CR 608.2g + CR 601.2: accepting the offer then cancelling at mana payment
/// casts nothing; the decline branch runs (2 damage), the card stays exiled,
/// and no permission remains.
#[test]
fn chandra_first_ability_cancelled_payment_deals_two_to_each_opponent_and_leaves_card_exiled() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let shock = scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .from_oracle_text(SHOCK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());

    activate_exile_top_loyalty(&mut runner, chandra);
    let offered = drive_chandra_to_paid_cast_offer(&mut runner, "Chandra Shock cancel");
    assert_eq!(
        offered, shock,
        "the paid offer must target the exiled Shock"
    );

    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the paid cast offer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "Shock's target must be announced before payment, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose the Shock target");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the unpayable Shock must still open manual mana payment (mana affordability is judged at payment), got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::CancelCast)
        .expect("cancelling the cast at payment must route to the decline branch");

    assert_eq!(
        runner.life(P1),
        18,
        "cancelling the cast runs the decline branch: P1 takes 2 damage"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "the cancelled cast leaves Shock exiled"
    );
    assert!(
        !runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == shock || entry.id == shock),
        "no Shock entry remains on the stack"
    );
    assert_no_casting_permissions(&runner, shock, "Chandra Shock cancel");
    assert_priority_with_empty_stack(&runner, "Chandra Shock cancel");
}

/// CR 608.2d + CR 601.2c: a legally uncastable spell (Murder with no legal
/// creature target) never opens the offer and the decline branch deals 2; with
/// a creature on the battlefield the same offer opens.
#[test]
fn chandra_first_ability_uncastable_targeted_spell_deals_two_without_offer() {
    // No creatures on the battlefield: Murder has no legal target.
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let murder = scenario
        .add_spell_to_library_top(P0, "Murder", true)
        .from_oracle_text(MURDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());

    activate_exile_top_loyalty(&mut runner, chandra);
    resolve_without_any_offer(&mut runner, "Chandra Murder no target");
    assert_eq!(
        runner.life(P1),
        18,
        "the uncastable Murder is not offered; P1 takes 2 damage"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert_eq!(
        runner.state().objects[&murder].zone,
        Zone::Exile,
        "Murder is exiled and stays exiled"
    );
    assert_no_casting_permissions(&runner, murder, "Chandra Murder no target");
    assert_priority_with_empty_stack(&runner, "Chandra Murder no target");

    // Paired positive: a fresh game with a creature on the battlefield opens the
    // offer. CR 606.3 allows only one loyalty ability of Chandra per turn, and
    // the first game already exiled Murder, so this is a separate scenario.
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let _creature = scenario.add_vanilla(P1, 2, 2);
    let murder = scenario
        .add_spell_to_library_top(P0, "Murder", true)
        .from_oracle_text(MURDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());

    activate_exile_top_loyalty(&mut runner, chandra);
    let offered = drive_chandra_to_paid_cast_offer(&mut runner, "Chandra Murder legal target");
    assert_eq!(
        offered, murder,
        "with a legal creature target Murder must open the paid cast offer"
    );
    assert_eq!(
        runner.life(P1),
        20,
        "no damage before the offer is answered"
    );
}

/// CR 601.2b + CR 601.2h + CR 608.2d: an exiled spell whose required
/// additional cost cannot be paid opens no offer. Village Rites requires
/// sacrificing a creature: with no creature on the battlefield Chandra deals 2
/// damage to P1 right away; with a creature the same setup opens the offer and
/// completes the cast.
#[test]
fn chandra_first_ability_unpayable_required_additional_cost_deals_two_without_offer() {
    // No creatures on the battlefield: Village Rites' required sacrifice
    // cannot be paid, so no paid offer may open.
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let rites = scenario
        .add_spell_to_library_top(P0, "Village Rites", true)
        .from_oracle_text(VILLAGE_RITES_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Library,
        "reach guard: Village Rites starts on top of P0's library"
    );
    assert_eq!(
        runner.state().objects[&swamp].zone,
        Zone::Battlefield,
        "reach guard: P0's Swamp is on the battlefield"
    );
    assert!(
        !runner.state().objects[&swamp].tapped,
        "reach guard: the Swamp is untapped"
    );
    assert!(
        runner.state().battlefield.iter().all(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|object| !object.card_types.core_types.contains(&CoreType::Creature))
        }),
        "reach guard: no creature is on the battlefield to sacrifice"
    );

    activate_exile_top_loyalty(&mut runner, chandra);
    resolve_without_any_offer(&mut runner, "Chandra Village Rites unpayable");
    assert_eq!(
        runner.life(P1),
        18,
        "the impossible cast is not offered, so Chandra deals 2 damage to P1 right away"
    );
    assert_eq!(runner.life(P0), 20, "P0 takes no damage");
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Exile,
        "Village Rites is exiled and not cast"
    );
    assert_no_casting_permissions(&runner, rites, "Chandra Village Rites unpayable");
    assert_priority_with_empty_stack(&runner, "Chandra Village Rites unpayable");

    // Paired positive: a fresh game with the same setup plus a P0-controlled
    // creature opens the offer, accepts it, sacrifices the creature, pays {B},
    // and resolves the draw. CR 606.3 allows only one loyalty ability of
    // Chandra per turn, and the first game already exiled Village Rites, so
    // this is a separate scenario.
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let fodder = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    // Pad P0's library below Village Rites so its draw of two does not empty
    // the library.
    scenario.add_card_to_library_top(P0, "Plains");
    scenario.add_card_to_library_top(P0, "Plains");
    let rites = scenario
        .add_spell_to_library_top(P0, "Village Rites", true)
        .from_oracle_text(VILLAGE_RITES_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let hands_before = hand_counts(&runner);
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Library,
        "reach guard: Village Rites starts on top of P0's library"
    );
    assert!(
        runner.state().objects[&fodder].zone == Zone::Battlefield
            && runner.state().objects[&fodder].controller == P0
            && runner.state().objects[&fodder]
                .card_types
                .core_types
                .contains(&CoreType::Creature),
        "reach guard: P0 controls a creature that can be sacrificed"
    );
    assert!(
        !runner.state().objects[&swamp].tapped,
        "reach guard: the Swamp is untapped"
    );

    activate_exile_top_loyalty(&mut runner, chandra);
    let offered = drive_chandra_to_paid_cast_offer(&mut runner, "Chandra Village Rites cast");
    assert_eq!(
        offered, rites,
        "with a creature to sacrifice Village Rites must open the paid cast offer"
    );
    assert_eq!(
        runner.life(P1),
        20,
        "no damage before the offer is answered"
    );
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Exile,
        "Village Rites is exiled before the answer"
    );

    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the paid cast offer");
    let mut paid_additional_cost = false;
    let mut paid_mana = false;
    let mut committed = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::PayCost {
                choices, count, ..
            } => {
                assert!(
                    !paid_additional_cost,
                    "Village Rites asks for its sacrifice cost exactly once"
                );
                assert!(
                    choices.contains(&fodder) && count == 1,
                    "the Grizzly Bears must be the eligible sacrifice, got choices {choices:?} count {count}"
                );
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![fodder],
                    })
                    .expect("sacrifice the Grizzly Bears to pay Village Rites' additional cost");
                paid_additional_cost = true;
            }
            WaitingFor::ManaPayment { .. } => {
                if !paid_mana {
                    // CR 601.2g: the player gets a chance to activate mana
                    // abilities during the mana payment window before paying.
                    runner
                        .act(GameAction::ActivateAbility {
                            source_id: swamp,
                            ability_index: 0,
                            payment_mode: CastPaymentMode::Auto,
                        })
                        .expect("tap the Swamp for {B} during the mana payment window");
                    paid_mana = true;
                } else {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("confirm the {B} mana payment");
                }
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                committed = true;
                break;
            }
            other => panic!(
                "Chandra Village Rites cast: unexpected waiting state after accepting the offer: {other:?}"
            ),
        }
    }
    assert!(
        committed,
        "Chandra Village Rites cast: payment did not settle into priority"
    );
    assert!(
        paid_additional_cost,
        "Chandra Village Rites cast: the required sacrifice cost was paid"
    );
    assert!(
        paid_mana,
        "Chandra Village Rites cast: the mana payment step completed"
    );
    assert_eq!(
        runner.state().objects[&fodder].zone,
        Zone::Graveyard,
        "the sacrifice additional cost was paid"
    );
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Stack,
        "the cast Village Rites is on the stack, not exiled"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == rites && entry.controller == P0),
        "Village Rites must be on the stack controlled by P0, got {:?}",
        runner.state().stack
    );
    assert!(
        runner.state().objects[&swamp].tapped,
        "the printed {{B}} cost was paid from the Swamp"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (20, 20),
        "CR 608.2c: the committed cast suppresses the \"If you don't\" branch — no Chandra damage before Village Rites resolves"
    );
    assert_no_casting_permissions(&runner, rites, "Chandra Village Rites cast commit");

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&rites].zone,
        Zone::Graveyard,
        "Village Rites resolves to its owner's graveyard"
    );
    let hands_after = hand_counts(&runner);
    assert_eq!(
        hands_after[0],
        hands_before[0] + 2,
        "Village Rites draws two cards for P0"
    );
    assert_eq!(hands_after[1], hands_before[1], "P1's hand is unchanged");
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (20, 20),
        "no Chandra damage after the cast completed"
    );
    assert_no_casting_permissions(&runner, rites, "Chandra Village Rites cast resolved");
    assert_priority_with_empty_stack(&runner, "Chandra Village Rites cast resolved");
}

/// CR 608.2g + CR 608.2d + CR 608.2c: Vaan, Street Thief's combat-damage
/// trigger exiles the top card of the damaged player's library and offers the
/// paid cast during resolution; declining creates a Treasure, casting pays the
/// printed cost and puts the opponent's spell on the stack without any lingering
/// permission, while an exiled land opens no offer and creates the Treasure.
#[test]
fn vaan_street_thief_first_ability_offers_paid_cast_during_resolution_and_creates_treasure_on_decline(
) {
    // Sub-case 1: decline the offer on an exiled Shock -> Treasure token.
    {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let vaan = scenario
            .add_creature_from_oracle(P0, "Vaan, Street Thief", 2, 2, VAAN_ORACLE)
            .with_subtypes(vec!["Human", "Scout"])
            .id();
        let _mountain = scenario.add_basic_land(P0, ManaColor::Red);
        let shock = scenario
            .add_spell_to_library_top(P1, "Shock", true)
            .from_oracle_text(SHOCK_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .id();
        let mut runner = scenario.build();
        assert!(
            runner.state().objects[&vaan]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Scout"),
            "reach guard: Vaan must have the printed Scout subtype so his trigger sees him"
        );
        assert_eq!(
            runner.state().objects[&shock].zone,
            Zone::Library,
            "reach guard: P1's top card starts in P1's library"
        );

        to_declare_attackers(&mut runner, P0);
        runner
            .declare_attackers(&[(vaan, AttackTarget::Player(P1))])
            .expect("Vaan must be a legal attacker");
        let offered = drive_vaan_damage_trigger_to_cast_offer(&mut runner, "Vaan Shock decline");
        assert_eq!(
            offered, shock,
            "Vaan's trigger must offer P1's exiled top card"
        );
        assert_eq!(
            runner.life(P1),
            18,
            "reach guard: Vaan dealt combat damage to P1"
        );
        assert_eq!(
            runner.state().objects[&shock].zone,
            Zone::Exile,
            "P1's top card is exiled before the answer"
        );
        assert_eq!(
            runner.life(P1),
            18,
            "no further damage before the offer is answered"
        );
        assert_eq!(
            treasure_count(&runner, P0),
            0,
            "no Treasure before the offer is answered"
        );

        runner
            .act(GameAction::GraveyardPaidCastChoice {
                choice: CastChoice::Decline,
            })
            .expect("decline Vaan's paid cast offer");
        runner.advance_until_stack_empty();

        assert_eq!(
            runner.life(P1),
            18,
            "combat damage is unchanged by the decline"
        );
        assert_eq!(runner.life(P0), 20, "P0 took no damage");
        assert_eq!(
            runner.state().objects[&shock].zone,
            Zone::Exile,
            "the declined card stays exiled"
        );
        assert_no_casting_permissions(&runner, shock, "Vaan Shock decline");
        assert_eq!(
            treasure_count(&runner, P0),
            1,
            "declining creates one Treasure token controlled by P0"
        );
        assert_priority_with_empty_stack(&runner, "Vaan Shock decline");
    }

    // Sub-case 2: cast an exiled Lightning Bolt -> paid during resolution,
    // resolves to its owner's graveyard, and Vaan's own cast trigger pays out.
    {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let vaan = scenario
            .add_creature_from_oracle(P0, "Vaan, Street Thief", 2, 2, VAAN_ORACLE)
            .with_subtypes(vec!["Human", "Scout"])
            .id();
        let mountain = scenario.add_basic_land(P0, ManaColor::Red);
        let bolt = scenario
            .add_spell_to_library_top(P1, "Lightning Bolt", true)
            .from_oracle_text(LIGHTNING_BOLT_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .id();
        let mut runner = scenario.build();
        assert!(
            runner.state().objects[&vaan]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Scout"),
            "reach guard: Vaan must have the printed Scout subtype so his trigger sees him"
        );

        to_declare_attackers(&mut runner, P0);
        runner
            .declare_attackers(&[(vaan, AttackTarget::Player(P1))])
            .expect("Vaan must be a legal attacker");
        let offered = drive_vaan_damage_trigger_to_cast_offer(&mut runner, "Vaan Bolt cast");
        assert_eq!(
            offered, bolt,
            "Vaan's trigger must offer P1's exiled top card"
        );
        assert_eq!(
            runner.life(P1),
            18,
            "reach guard: Vaan dealt combat damage to P1"
        );
        assert_eq!(
            runner.state().objects[&bolt].zone,
            Zone::Exile,
            "P1's top card is exiled before the offer"
        );

        accept_paid_offer_and_cast(&mut runner, P1, "Vaan Bolt cast");
        assert_eq!(
            runner.state().objects[&bolt].zone,
            Zone::Stack,
            "the accepted card leaves exile for the stack"
        );
        assert!(
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == bolt && entry.controller == P0),
            "the opponent's card must be on the stack controlled by P0, got {:?}",
            runner.state().stack
        );
        assert!(
            runner.state().objects[&mountain].tapped,
            "the printed {{R}} cost was paid from the Mountain"
        );
        assert_no_casting_permissions(&runner, bolt, "Vaan Bolt cast commit");
        assert_eq!(
            treasure_count(&runner, P0),
            0,
            "a committed cast does not run the decline Treasure branch"
        );

        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&bolt].zone,
            Zone::Graveyard,
            "the spell resolves to its owner's graveyard"
        );
        assert!(
            runner
                .state()
                .players
                .iter()
                .find(|player| player.id == P1)
                .expect("P1 exists")
                .graveyard
                .contains(&bolt),
            "the card must rest in its owner P1's graveyard"
        );
        assert_eq!(
            plus_one_counters(&runner, vaan),
            1,
            "Vaan's \"cast a spell you don't own\" trigger puts exactly one +1/+1 counter on each Scout, Pirate, and Rogue you control"
        );
        assert_eq!(
            power_toughness(&runner, vaan),
            (3, 3),
            "2/2 Vaan with one +1/+1 counter is 3/3"
        );
        assert_eq!(
            runner.life(P1),
            15,
            "the resolved Lightning Bolt dealt 3 to its chosen target P1 after the 2 combat damage"
        );
        assert_no_casting_permissions(&runner, bolt, "Vaan Bolt cast resolved");
        assert_priority_with_empty_stack(&runner, "Vaan Bolt cast resolved");
    }

    // Sub-case 3: exiled Island -> no offer, Treasure token created.
    {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let vaan = scenario
            .add_creature_from_oracle(P0, "Vaan, Street Thief", 2, 2, VAAN_ORACLE)
            .with_subtypes(vec!["Human", "Scout"])
            .id();
        let _mountain = scenario.add_basic_land(P0, ManaColor::Red);
        let island = scenario.add_land_to_library_top(P1, "Island").id();
        let mut runner = scenario.build();
        assert!(
            runner.state().objects[&vaan]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Scout"),
            "reach guard: Vaan must have the printed Scout subtype so his trigger sees him"
        );

        to_declare_attackers(&mut runner, P0);
        runner
            .declare_attackers(&[(vaan, AttackTarget::Player(P1))])
            .expect("Vaan must be a legal attacker");
        drive_vaan_trigger_without_offer(&mut runner, vaan, "Vaan Island");
        assert_eq!(
            runner.life(P1),
            18,
            "reach guard: Vaan dealt combat damage to P1"
        );
        assert_eq!(
            runner.state().objects[&island].zone,
            Zone::Exile,
            "the exiled land stays exiled"
        );
        assert_no_casting_permissions(&runner, island, "Vaan Island");
        assert_eq!(
            treasure_count(&runner, P0),
            1,
            "an uncastable exiled land opens no offer and creates the Treasure token"
        );
        assert_priority_with_empty_stack(&runner, "Vaan Island");
    }
}
