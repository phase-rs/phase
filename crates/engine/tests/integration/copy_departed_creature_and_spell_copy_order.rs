//! A token copy of a creature that left the battlefield reads that creature as it
//! last existed (Ratadrabik of Urborg), and a spell copy's following instruction
//! runs once after every copy Twinning Staff adds (Narset's Reversal, Fin Fang Foom).

use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, ShardChoice, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BOROMIR: &str = "Boromir, Warden of the Tower";
const REVERSAL: &str = "Narset's Reversal";

struct Settled {
    events: Vec<GameEvent>,
    retargets: usize,
}

fn settle(runner: &mut GameRunner) -> Settled {
    settle_choosing_bearer(runner, None)
}

/// Passes priority until the stack is empty and P0 holds priority, keeping every
/// copy's targets and choosing `bearer`, or else a token, as the Ring-bearer.
fn settle_choosing_bearer(runner: &mut GameRunner, bearer: Option<ObjectId>) -> Settled {
    let mut settled = Settled {
        events: Vec::new(),
        retargets: 0,
    };
    for _ in 0..128 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { player } if state.stack.is_empty() => {
                assert_eq!(*player, P0);
                return settled;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::CopyRetarget { .. } => {
                settled.retargets += 1;
                GameAction::KeepAllCopyTargets
            }
            WaitingFor::ScryChoice { cards, .. } => GameAction::SelectCards {
                cards: cards.clone(),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::PhyrexianPayment { shards, .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana; shards.len()],
            },
            WaitingFor::ChooseRingBearer { candidates, .. } => GameAction::ChooseRingBearer {
                target: candidates
                    .iter()
                    .copied()
                    .find(|id| bearer.map_or(state.objects[id].is_token, |b| b == *id))
                    .expect("the chosen Ring-bearer is a candidate"),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        settled
            .events
            .extend(runner.act(action).expect("legal action").events);
    }
    panic!("the stack did not empty");
}

fn copies_of(events: &[GameEvent], original: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |e| matches!(e, GameEvent::SpellCopied { original_id, .. } if *original_id == original),
        )
        .count()
}

fn bounces(events: &[GameEvent], source: Option<ObjectId>) -> usize {
    events
        .iter()
        .filter(|e| {
            matches!(e, GameEvent::EffectResolved { kind: EffectKind::Bounce, source_id, .. }
                if source.is_none_or(|s| s == *source_id))
        })
        .count()
}

fn tokens_named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && state.objects[id].name == name)
        .collect()
}

fn is_legendary(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .supertypes
        .contains(&Supertype::Legendary)
}

/// CR 707.2 + CR 608.2h: the Ratadrabik exception applied to Boromir.
fn assert_zombie_boromir_copy(runner: &GameRunner, id: ObjectId) {
    let token = &runner.state().objects[&id];
    assert_eq!(token.name, BOROMIR);
    assert_eq!(token.power(Reader::Outside), Some(2));
    assert_eq!(token.toughness(Reader::Outside), Some(2));
    assert_eq!(token.color.len(), 2);
    assert!(token.color.contains(&ManaColor::White) && token.color.contains(&ManaColor::Black));
    assert!(token.card_types.subtypes.iter().any(|s| s == "Zombie"));
    assert!(!is_legendary(runner, id));
}

fn activate(runner: &mut GameRunner, source_id: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation is legal");
}

#[test]
fn ratadrabik_copies_a_ring_bearer_token_after_it_ceased_to_exist() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ratadrabik = scenario.add_real_card(P0, "Ratadrabik of Urborg", Zone::Battlefield, db);
    let boromir = scenario.add_real_card(P0, BOROMIR, Zone::Battlefield, db);
    let mut runner = scenario.build();

    activate(&mut runner, boromir);
    settle(&mut runner);
    let first = tokens_named(&runner, BOROMIR);
    assert_eq!(first.len(), 1, "Boromir's death made one token");
    let t1 = first[0];
    // CR 701.54c: The Ring makes the Ring-bearer legendary, so its death triggers Ratadrabik.
    assert!(is_legendary(&runner, t1));

    activate(&mut runner, t1);
    // T1's own tempt goes to Ratadrabik so the new token's legendary status is its copiable one.
    settle_choosing_bearer(&mut runner, Some(ratadrabik));
    // CR 111.7: the sacrificed token ceased to exist.
    assert!(!runner.state().objects.contains_key(&t1));
    let second = tokens_named(&runner, BOROMIR);
    assert_eq!(second.len(), 1, "T1's death made one token");
    assert_ne!(second[0], t1);
    assert_zombie_boromir_copy(&runner, second[0]);
}

#[test]
fn ratadrabik_copies_a_clone_as_the_boromir_it_was_not_the_graveyard_card() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Ratadrabik of Urborg", Zone::Battlefield, db);
    let boromir = scenario.add_real_card(P0, BOROMIR, Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(clone).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyTargetChoice { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(boromir)),
        })
        .unwrap();
    // CR 704.5j: the legend rule puts the Clone-as-Boromir into the graveyard.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseLegend { .. }
    ));
    runner
        .act(GameAction::ChooseLegend { keep: boromir })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1, "Ratadrabik's trigger");

    while !runner.state().stack.is_empty() {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the trigger resolves without a prompt: {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let tokens = tokens_named(&runner, BOROMIR);
    assert_eq!(tokens.len(), 1, "the trigger made one token");
    assert_zombie_boromir_copy(&runner, tokens[0]);
}

#[test]
fn ashling_copies_a_sacrificed_clone_as_the_creature_it_copied() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Ashling, the Limitless", Zone::Battlefield, db);
    let air = scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    let seer = scenario.add_real_card(P0, "Viscera Seer", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for player in [P0, P1] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(clone).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(air)),
        })
        .unwrap();
    assert_eq!(runner.state().objects[&clone].name, "Air Elemental");

    activate(&mut runner, seer);
    runner
        .act(GameAction::SelectCards { cards: vec![clone] })
        .unwrap();
    // CR 608.2h + CR 707.2: the token copies the Clone as it last existed, so no
    // Clone replacement asks what to copy.
    settle(&mut runner);
    assert_eq!(runner.state().objects[&clone].zone, Zone::Graveyard);
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens_named(&runner, "Air Elemental").len(), 1);
}

#[test]
fn tergrid_still_finds_the_sacrificed_card_in_the_graveyard() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Tergrid, God of Fright", Zone::Battlefield, db);
    let seer = scenario.add_real_card(P1, "Viscera Seer", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    for player in [P0, P1] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    activate(&mut runner, seer);
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    settle(&mut runner);
    // CR 400.7e: the sacrifice trigger finds the card in the graveyard it moved to.
    let bears = &runner.state().objects[&bears];
    assert_eq!(bears.zone, Zone::Battlefield);
    assert_eq!(bears.controller, P0);
}

/// Passes priority until the stack is empty, whoever holds it.
fn pass_until_stack_empty(runner: &mut GameRunner) {
    while !runner.state().stack.is_empty() {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the stack resolves without a prompt: {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
}

/// CR 707.8a + CR 608.2h: Ratadrabik's token copies the Etali that died as it
/// last existed on the battlefield, so it is a double-faced token that can transform.
#[test]
fn ratadrabik_copies_a_destroyed_double_faced_creature_that_transforms() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Ratadrabik of Urborg", Zone::Battlefield, db);
    let etali = scenario.add_real_card(P0, "Etali, Primal Conqueror", Zone::Battlefield, db);
    for _ in 0..10 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(murder).target_object(etali).commit();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&etali].zone, Zone::Graveyard);
    let tokens = tokens_named(&runner, "Etali, Primal Conqueror");
    assert_eq!(tokens.len(), 1, "Etali's death made one token");
    let card_ref = runner.state().objects[&etali].printed_ref.clone();
    assert!(card_ref.is_some());
    assert_eq!(runner.state().objects[&tokens[0]].printed_ref, card_ref);

    activate(&mut runner, tokens[0]);
    settle(&mut runner);
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(token.name, "Etali, Primal Sickness");
    assert!(token.transformed);
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(2), Some(2))
    );
}

/// CR 707.8a + CR 608.2h: the token copies the countered Kessig Prowler as it
/// last existed on the stack, so it is a double-faced token that can transform.
#[test]
fn welcome_to_mini_apolis_copies_a_countered_double_faced_spell_that_transforms() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Welcome to Mini-apolis", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..5 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let counterspell = scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let prowler = scenario.add_real_card(P1, "Kessig Prowler", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    runner.cast(prowler).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(counterspell).target_object(prowler).commit();
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.state().objects[&prowler].zone, Zone::Graveyard);
    let tokens = tokens_named(&runner, "Kessig Prowler");
    assert_eq!(tokens.len(), 1, "the cast made one token");

    runner.act(GameAction::PassPriority).unwrap();
    activate(&mut runner, tokens[0]);
    pass_until_stack_empty(&mut runner);
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(token.name, "Sinuous Predator");
    assert!(token.transformed);
    assert_eq!(token.controller, P0);
}

/// CR 707.8a: a token copy of a double-faced permanent with its back face up
/// enters with its back face up, also when it copies the Conqueror as it last
/// existed on the battlefield.
#[test]
fn furnace_blessed_conquerors_copy_of_itself_enters_transformed_after_it_dies() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let guardian = scenario.add_real_card(P0, "Sun-Blessed Guardian", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();

    activate(&mut runner, guardian);
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&guardian].name,
        "Furnace-Blessed Conqueror"
    );
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(guardian, engine::game::combat::AttackTarget::Player(P1))])
        .expect("the Conqueror can attack");
    assert_eq!(runner.state().stack.len(), 1, "the attack trigger");
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(murder).target_object(guardian).commit();
    pass_until_stack_empty(&mut runner);

    assert_eq!(runner.state().objects[&guardian].zone, Zone::Graveyard);
    let tokens = tokens_named(&runner, "Furnace-Blessed Conqueror");
    assert_eq!(tokens.len(), 1, "the attack trigger made one token");
    let token = &runner.state().objects[&tokens[0]];
    assert!(token.transformed);
    assert_eq!(
        token.back_face.as_ref().map(|face| face.name.as_str()),
        Some("Sun-Blessed Guardian")
    );
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(3), Some(3))
    );
}

/// Shiko and Narset, Unified under `staffs` Twinning Staffs: P0 casts Opt, then
/// `second` (Shock at P1, or a second Opt). Returns the copies of the second spell,
/// P0's draws after it was cast, and P1's life.
fn shiko_second_spell(staffs: usize, second: &str) -> (usize, usize, i32) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Shiko and Narset, Unified", Zone::Battlefield, db);
    for _ in 0..staffs {
        scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    }
    for land in ["Mountain", "Island", "Island"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    for player in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
    let spell = scenario.add_real_card(P0, second, Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(opt).commit();
    settle(&mut runner);
    if second == "Shock" {
        runner.cast(spell).target_player(P1).commit();
    } else {
        runner.cast(spell).commit();
    }
    let settled = settle(&mut runner);
    let draws = settled
        .events
        .iter()
        .filter(|e| matches!(e, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .count();
    (
        copies_of(&settled.events, spell),
        draws,
        runner.state().players[1].life,
    )
}

#[test]
fn shiko_flurry_copies_a_targeted_spell_once_per_staff_and_draws_nothing() {
    // CR 614.1a + CR 608.2c: the condition is judged once for the copy event; every
    // copy it yields is a copy made this way, so the draw never runs.
    assert_eq!(shiko_second_spell(0, "Shock"), (1, 0, 16));
    assert_eq!(shiko_second_spell(1, "Shock"), (2, 0, 14));
    assert_eq!(shiko_second_spell(2, "Shock"), (3, 0, 12));
    // An untargeted second spell is not copied, so Flurry draws a card.
    assert_eq!(shiko_second_spell(1, "Opt"), (0, 2, 20));
}

/// A Reversal board: `staffs` Twinning Staffs and enough lands and library to cast
/// and resolve everything the tests put in hand.
fn reversal_scenario(staffs: usize, hand: &[&str]) -> (GameScenario, Vec<ObjectId>) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..20 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    for _ in 0..staffs {
        scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    }
    for _ in 0..12 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let ids = hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    (scenario, ids)
}

fn reversal_board(staffs: usize, hand: &[&str]) -> (GameRunner, Vec<ObjectId>) {
    let (scenario, ids) = reversal_scenario(staffs, hand);
    (scenario.build(), ids)
}

/// Shock at P1, then Narset's Reversal on the Shock.
fn reversal_on_shock(staffs: usize) -> (GameRunner, ObjectId, Settled) {
    let (mut runner, ids) = reversal_board(staffs, &["Shock", REVERSAL]);
    let (shock, reversal) = (ids[0], ids[1]);
    runner.cast(shock).target_player(P1).commit();
    runner.cast(reversal).target_object(shock).commit();
    let settled = settle(&mut runner);
    (runner, shock, settled)
}

fn reversal_with_bears(staffs: usize) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let (mut s, ids) = reversal_scenario(staffs, &["Shock", REVERSAL]);
    let bears = [(); 2].map(|_| {
        s.add_real_card(
            P0,
            "Phantasmal Bear",
            Zone::Battlefield,
            shared_card_db().unwrap(),
        )
    });
    (s.build(), ids[0], ids[1], bears)
}

fn copy_targets(events: &[GameEvent], copy: ObjectId) -> Vec<TargetRef> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::BecomesTarget {
                source_id, target, ..
            } if *source_id == copy => Some(target.clone()),
            _ => None,
        })
        .collect()
}

fn pending_shock(r: &GameRunner, events: &[GameEvent]) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        ..
    } = r.state().waiting_for
    else {
        panic!("expected Shock copy choice")
    };
    // CR 707.10c: The copy's targets are still undecided.
    assert!(copy_targets(events, copy_id).is_empty());
    assert!(!r
        .state()
        .deferred_triggers
        .iter()
        .any(|ctx| ctx.trigger_events.iter().any(
            |e| matches!(e, GameEvent::BecomesTarget { source_id, .. } if *source_id == copy_id)
        )));
    copy_id
}

fn start_reversal(
    r: &mut GameRunner,
    shock: ObjectId,
    reversal: ObjectId,
) -> (ObjectId, Vec<GameEvent>) {
    r.cast(reversal).target_object(shock).commit();
    let mut events = r.pass_holding_team().unwrap();
    events.extend(r.pass_holding_team().unwrap());
    (pending_shock(r, &events), events)
}

fn bear_trigger(r: &GameRunner, index: usize, bear: ObjectId, spell: ObjectId) {
    let entry = &r.state().stack[index];
    assert_eq!(entry.source_id, bear);
    assert!(matches!(
        &entry.kind,
        StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::BecomesTarget {
                source_id, target: TargetRef::Object(id), ..
            }),
            ..
        } if *source_id == spell && *id == bear
    ));
}

fn returned_shock(r: &GameRunner, shock: ObjectId, reversal: ObjectId, events: &[GameEvent]) {
    assert_eq!(bounces(events, Some(reversal)), 1);
    assert_eq!(r.state().objects[&shock].zone, Zone::Hand);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

fn reversal_targeting_bear(choice: impl FnOnce(ObjectId, ObjectId) -> (GameAction, ObjectId)) {
    let (mut r, shock, reversal, [a, b]) = reversal_with_bears(0);
    let (action, expected) = choice(a, b);
    r.cast(shock).target_object(a).commit();
    assert_eq!(r.state().stack.len(), 2);
    bear_trigger(&r, 1, a, shock);
    let original_trigger = r.state().stack[1].id;
    let (copy, mut events) = start_reversal(&mut r, shock, reversal);
    assert_eq!(r.state().stack.len(), 3);
    assert_eq!(r.state().stack[1].id, original_trigger);
    assert_eq!(r.state().stack[2].id, copy);
    events.extend(r.act(action).unwrap().events);
    returned_shock(&r, shock, reversal, &events);
    assert_eq!(copy_targets(&events, copy), [TargetRef::Object(expected)]);
    // CR 603.3: The new trigger goes above the copy. The original trigger is still waiting.
    assert_eq!(r.state().stack.len(), 3);
    assert_eq!(r.state().stack[0].id, original_trigger);
    assert_eq!(r.state().stack[1].id, copy);
    bear_trigger(&r, 2, expected, copy);
}

#[test]
fn reversal_copy_keeps_bear() {
    reversal_targeting_bear(|a, _| (GameAction::KeepAllCopyTargets, a));
}

#[test]
fn reversal_copy_changes_bear() {
    reversal_targeting_bear(|_, b| {
        (
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(b)),
            },
            b,
        )
    });
}

#[test]
fn reversal_copy_keeps_player() {
    let (mut r, shock, reversal, _) = reversal_with_bears(0);
    r.cast(shock).target_player(P1).commit();
    let (copy, mut events) = start_reversal(&mut r, shock, reversal);
    events.extend(r.act(GameAction::KeepAllCopyTargets).unwrap().events);
    returned_shock(&r, shock, reversal, &events);
    assert_eq!(r.state().stack.back().unwrap().id, copy);
    assert_eq!(copy_targets(&events, copy), [TargetRef::Player(P1)]);
}

// CR 707.10c + CR 115.9b: The copy can keep its target even though the Bear has left.
#[test]
fn reversal_copy_keeps_stale_target() {
    let (mut r, shock, reversal, [a, _]) = reversal_with_bears(0);
    r.cast(shock).target_object(a).commit();
    bear_trigger(&r, 1, a, shock);
    r.resolve_top();
    assert_eq!(r.state().objects[&a].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.back().unwrap().id, shock);
    let (copy, mut events) = start_reversal(&mut r, shock, reversal);
    events.extend(r.act(GameAction::KeepAllCopyTargets).unwrap().events);
    returned_shock(&r, shock, reversal, &events);
    assert_eq!(r.state().stack.back().unwrap().id, copy);
    assert!(copy_targets(&events, copy).is_empty());
    // CR 608.2b: Shock's sole target is illegal.
    let mut resolved = r.pass_holding_team().unwrap();
    resolved.extend(r.pass_holding_team().unwrap());
    assert!(resolved.iter().any(|e| matches!(
        e,
        GameEvent::StackResolved {
            object_id,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        } if *object_id == copy
    )));
    assert!(
        r.state().stack.is_empty() && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
    );
}

// CR 707.10c + CR 702.26b: The copy keeps a phased-out target without announcing it.
#[test]
fn guildmage_copy_keeps_phased_out_target() {
    let (mut scenario, ids) = reversal_scenario(0, &["Shock", "Slip Out the Back"]);
    let (shock, slip) = (ids[0], ids[1]);
    let guildmage = scenario.add_real_card(
        P0,
        "Nivix Guildmage",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut r = scenario.build();
    r.cast(shock).target_object(guildmage).commit();
    // Shock is the only instant or sorcery spell the Guildmage can copy.
    r.act(GameAction::ActivateAbility {
        source_id: guildmage,
        ability_index: 1,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.cast(slip).target_object(guildmage).commit();
    r.resolve_top();
    assert!(r.state().objects[&guildmage].is_phased_out());

    let mut events = r.pass_holding_team().unwrap();
    events.extend(r.pass_holding_team().unwrap());
    // CR 707.10c: The copy can keep Shock's now-illegal target.
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: copy,
        can_keep_rest: true,
        ..
    } = r.state().waiting_for
    else {
        panic!("expected the choice to keep Shock's target")
    };
    events.extend(r.act(GameAction::KeepAllCopyTargets).unwrap().events);
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::SpellCopied { original_id, object_id, .. }
            if *original_id == shock && *object_id == copy
    )));
    let entry = r.state().stack.back().unwrap();
    assert_eq!(entry.id, copy);
    assert_eq!(
        declared_targets_in_chain(entry.ability().unwrap()),
        [TargetRef::Object(guildmage)]
    );
    // CR 702.26b: The phased-out Guildmage cannot become a target now.
    assert!(r.state().objects[&guildmage].is_phased_out());
    assert_eq!(
        copy_targets(&events, copy),
        [],
        "the copy announced a phased-out target"
    );
    assert!(!events.iter().any(|e| matches!(
        e,
        GameEvent::BecomesTarget { target: TargetRef::Object(id), .. } if *id == guildmage
    )));

    // CR 608.2b: Neither Shock resolves with its only target phased out.
    for spell in [copy, shock] {
        let mut resolved = r.pass_holding_team().unwrap();
        resolved.extend(r.pass_holding_team().unwrap());
        assert!(resolved.iter().any(|e| matches!(
            e,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::AllTargetsIllegal,
            } if *object_id == spell
        )));
        assert!(!resolved
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
    }
    assert!(
        r.state().stack.is_empty() && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
    );
    // CR 702.26d: Phasing preserves the permanent and Slip's counter.
    let object = &r.state().objects[&guildmage];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(object.is_phased_out());
    assert_eq!(plus_counters(&r, guildmage), 1);
    assert_eq!(object.damage_marked(Reader::Outside), 0);
}

// CR 603.2c + CR 603.3: Collect each sacrifice as it triggers and place both after Reversal.
#[test]
fn reversal_copy_waits_for_staff_choice() {
    let (mut r, shock, reversal, [a, b]) = reversal_with_bears(1);
    r.cast(shock).target_player(P1).commit();
    let (first, mut events) = start_reversal(&mut r, shock, reversal);
    let choose = |id| GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    };
    events.extend(r.act(choose(a)).unwrap().events);
    let second = pending_shock(&r, &events);
    assert_ne!(first, second);
    assert_eq!(copy_targets(&events, first), [TargetRef::Object(a)]);
    let waiting = &r.state().deferred_triggers;
    let [observer] = &waiting[..] else {
        panic!("first Bear observer must wait through the second choice")
    };
    assert_eq!(observer.pending.source_id, a);
    assert!(matches!(
        observer.trigger_events.as_slice(),
        [GameEvent::BecomesTarget { source_id, target: TargetRef::Object(id), .. }]
            if *source_id == first && *id == a
    ));
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 3);
    assert_eq!(
        [stack[0].id, stack[1].id, stack[2].id],
        [shock, first, second]
    );
    events.extend(r.act(choose(b)).unwrap().events);
    if let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &r.state().waiting_for
    {
        assert_eq!(triggers.len(), 2);
        events.extend(
            r.act(GameAction::OrderTriggers { order: vec![0, 1] })
                .unwrap()
                .events,
        );
    }
    returned_shock(&r, shock, reversal, &events);
    assert_eq!(copies_of(&events, shock), 2);
    assert_eq!(copy_targets(&events, first), [TargetRef::Object(a)]);
    assert_eq!(copy_targets(&events, second), [TargetRef::Object(b)]);
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 4);
    assert_eq!([stack[0].id, stack[1].id], [first, second]);
    for (bear, spell) in [(a, first), (b, second)] {
        let index = stack.iter().position(|e| e.source_id == bear).unwrap();
        assert!(index >= 2);
        bear_trigger(&r, index, bear, spell);
    }
}

#[test]
fn narsets_reversal_under_one_staff_copies_twice_then_returns_once() {
    let (runner, shock, settled) = reversal_on_shock(1);
    // CR 614.1a + CR 608.2c: Staff adds a copy; the return follows both copies.
    assert_eq!(copies_of(&settled.events, shock), 2);
    assert_eq!(settled.retargets, 2);
    assert_eq!(bounces(&settled.events, None), 1);
    // The Narset's Reversal ruling: the original Shock is in its owner's hand.
    assert_eq!(runner.state().objects[&shock].zone, Zone::Hand);
    assert_eq!(runner.state().players[1].life, 16);
}

#[test]
fn narsets_reversal_under_two_staffs_copies_three_times_then_returns_once() {
    let (runner, shock, settled) = reversal_on_shock(2);
    assert_eq!(copies_of(&settled.events, shock), 3);
    assert_eq!(settled.retargets, 3);
    assert_eq!(bounces(&settled.events, None), 1);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Hand);
    assert_eq!(runner.state().players[1].life, 14);
}

#[test]
fn narsets_reversal_without_a_staff_copies_once_then_returns_once() {
    let (runner, shock, settled) = reversal_on_shock(0);
    assert_eq!(copies_of(&settled.events, shock), 1);
    assert_eq!(bounces(&settled.events, None), 1);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Hand);
    assert_eq!(runner.state().players[1].life, 18);
}

#[test]
fn narsets_reversal_copying_another_reversal_under_a_staff_copies_it_twice() {
    let (mut runner, ids) = reversal_board(1, &["Opt", REVERSAL, REVERSAL]);
    let (opt, first, second) = (ids[0], ids[1], ids[2]);
    runner.cast(opt).commit();
    runner.cast(first).target_object(opt).commit();
    runner.cast(second).target_object(first).commit();
    let settled = settle(&mut runner);
    assert_eq!(copies_of(&settled.events, first), 2);
    assert_eq!(bounces(&settled.events, Some(second)), 1);
    assert_eq!(runner.state().objects[&first].zone, Zone::Hand);
}

#[test]
fn copies_without_a_retarget_pause_or_a_following_instruction_are_unchanged() {
    // Twincast has no instruction after its copy.
    let (mut runner, ids) = reversal_board(1, &["Opt", REVERSAL, "Twincast"]);
    let (opt, reversal, twincast) = (ids[0], ids[1], ids[2]);
    runner.cast(opt).commit();
    runner.cast(reversal).target_object(opt).commit();
    runner.cast(twincast).target_object(reversal).commit();
    let settled = settle(&mut runner);
    assert_eq!(copies_of(&settled.events, reversal), 2);

    // A copy of Opt has no target, so no copy pauses for a retarget.
    let (mut runner, ids) = reversal_board(1, &["Opt", REVERSAL]);
    let (opt, reversal) = (ids[0], ids[1]);
    runner.cast(opt).commit();
    runner.cast(reversal).target_object(opt).commit();
    let settled = settle(&mut runner);
    assert_eq!(copies_of(&settled.events, opt), 2);
    assert_eq!(settled.retargets, 0);
    assert_eq!(bounces(&settled.events, Some(reversal)), 1);
}

struct FoomShatter {
    copies: usize,
    at_prompts: Vec<u32>,
    /// Fin Fang Foom's +1/+1 counters and the stack's size right after the last
    /// copy's target choice.
    after_last_answer: (u32, usize),
    counters: u32,
}

/// Fin Fang Foom under `staffs` Twinning Staffs; P0 casts Shatter at P1's Ornithopter.
/// Returns the copies of Shatter, Fin Fang Foom's +1/+1 counters at each copy's
/// target choice and right after the last one, and its +1/+1 counters once the
/// stack is empty.
fn fin_fang_foom_shatter(staffs: usize) -> FoomShatter {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..20 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    for _ in 0..staffs {
        scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    }
    let foom = scenario.add_real_card(P0, "Fin Fang Foom", Zone::Battlefield, db);
    let thopter = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let shatter = scenario.add_real_card(P0, "Shatter", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(thopter).commit();
    let counters = |runner: &GameRunner| plus_counters(runner, foom);
    let mut at_prompts = Vec::new();
    let mut after_last_answer = None;
    let mut events = Vec::new();
    for _ in 0..128 {
        let state = runner.state();
        let answer = match &state.waiting_for {
            WaitingFor::Priority { .. } if state.stack.is_empty() => {
                return FoomShatter {
                    copies: copies_of(&events, shatter),
                    at_prompts,
                    after_last_answer: after_last_answer.expect("a copy chose its targets"),
                    counters: counters(&runner),
                };
            }
            WaitingFor::Priority { .. } => false,
            WaitingFor::CopyRetarget { .. } => {
                at_prompts.push(counters(&runner));
                true
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        let action = if answer {
            GameAction::KeepAllCopyTargets
        } else {
            GameAction::PassPriority
        };
        events.extend(runner.act(action).expect("legal action").events);
        if answer {
            after_last_answer = Some((counters(&runner), runner.state().stack.len()));
        }
    }
    panic!("the stack did not empty");
}

#[test]
fn fin_fang_foom_puts_its_counters_once_after_every_staff_copy() {
    // CR 614.5 + CR 616.1: each Staff replaces the trigger's one copy event once;
    // CR 707.10: the copies are not cast; CR 608.2c: the counters follow the copy once.
    for staffs in 0..3 {
        let run = fin_fang_foom_shatter(staffs);
        assert_eq!(run.copies, staffs + 1);
        assert_eq!(
            run.at_prompts.len(),
            run.copies,
            "each copy chose its targets"
        );
        assert!(
            run.at_prompts.iter().all(|&count| count == 0),
            "{:?}",
            run.at_prompts
        );
        // Shatter and every copy are still on the stack when the counters land.
        assert_eq!(run.after_last_answer, (2, run.copies + 1));
        assert_eq!(run.counters, 2);
    }
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn target_apprentice(r: &mut GameRunner, apprentice: ObjectId, copy: ObjectId) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::TriggerTargetSelection {
            player: P0, source_id: Some(source),
            trigger_event: Some(GameEvent::SpellCopied { object_id, .. }), ..
        } if source == apprentice && object_id == copy),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(apprentice)),
    })
    .unwrap();
}

// CR 608.2c + CR 608.2n + CR 603.3: return the spell and finish Reversal before Magecraft.
fn reversal_before_magecraft(spell: &str, retarget: Option<GameAction>) {
    let (mut scenario, ids) = reversal_scenario(0, &[spell, REVERSAL]);
    let (original, reversal) = (ids[0], ids[1]);
    scenario.add_real_card(
        P1,
        "Wind Drake",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let apprentice = scenario.add_real_card(
        P0,
        "Silverquill Apprentice",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut r = scenario.build();
    r.cast(original).target_object(apprentice).commit();
    assert_eq!(r.state().stack.last().unwrap().source_id, apprentice);
    r.resolve_top();
    r.cast(reversal)
        .target_object(original)
        .target_object(apprentice)
        .commit();
    assert_eq!(r.state().stack.last().unwrap().source_id, apprentice);
    r.resolve_top();
    assert_eq!(r.state().stack.last().unwrap().id, reversal);
    let mut events = r.pass_holding_team().unwrap();
    events.extend(r.pass_holding_team().unwrap());
    let p1_life = r.state().players[1].life;
    let shock = retarget.map(|action| {
        let WaitingFor::CopyRetarget {
            player: P0,
            copy_id,
            ..
        } = r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        let (target, zone, life) = match action {
            GameAction::KeepAllCopyTargets => {
                (TargetRef::Object(apprentice), Zone::Graveyard, p1_life)
            }
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            } => (TargetRef::Player(P1), Zone::Battlefield, p1_life - 2),
            _ => panic!("unexpected Shock choice: {action:?}"),
        };
        events.extend(r.act(action).unwrap().events);
        (copy_id, target, zone, life)
    });
    assert_eq!(copies_of(&events, original), 1);
    assert_eq!(bounces(&events, Some(reversal)), 1);
    assert_eq!(r.state().objects[&original].zone, Zone::Hand);
    assert_eq!(r.state().objects[&reversal].zone, Zone::Graveyard);
    assert!(r.state().resolving_stack_entry.is_none());
    let copy = &r.state().stack[0];
    // CR 707.10c: The published copy has the chosen target.
    if let Some((id, target, _, _)) = &shock {
        assert_eq!((copy.id, copy.controller), (*id, P0));
        assert_eq!(
            declared_targets_in_chain(copy.ability().unwrap()),
            std::slice::from_ref(target)
        );
    }
    let copy_id = copy.id;
    target_apprentice(&mut r, apprentice, copy_id);
    assert_eq!(bounces(&settle(&mut r).events, None), 0);
    // CR 704.5g + CR 120.3a: Shock kills the 2/2 or costs P1 two life.
    if let Some((_, _, zone, life)) = shock {
        assert_eq!(r.state().objects[&apprentice].zone, zone);
        assert_eq!(r.state().players[1].life, life);
    }
}

#[test]
fn reversal_returns_shock_before_magecraft() {
    reversal_before_magecraft("Shock", Some(GameAction::KeepAllCopyTargets));
    reversal_before_magecraft(
        "Shock",
        Some(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        }),
    );
}

#[test]
fn reversal_returns_opt_before_magecraft() {
    reversal_before_magecraft("Opt", None);
}

fn resolve_copy_trigger(
    r: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
    copier: ObjectId,
    apprentice: ObjectId,
) {
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    })
    .unwrap();
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(triggers.len(), 2);
    let first = triggers.iter().position(|t| t.source_id == copier).unwrap();
    assert_eq!(triggers[1 - first].source_id, apprentice);
    r.act(GameAction::OrderTriggers {
        order: vec![first, 1 - first],
    })
    .unwrap();
    assert!(
        matches!(r.state().waiting_for, WaitingFor::TriggerTargetSelection { player: P0, source_id: Some(source), .. } if source == apprentice)
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(apprentice)),
    })
    .unwrap();
    assert_eq!(r.state().stack.last().unwrap().source_id, apprentice);
    r.resolve_top();
    assert_eq!(r.state().stack.last().unwrap().source_id, copier);
    r.resolve_top();
}

fn order_magecraft(r: &mut GameRunner, apprentice: ObjectId, copies: Vec<ObjectId>) {
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::OrderTriggers { player: P0, triggers }
            if triggers.len() == 2 && triggers.iter().all(|t| t.source_id == apprentice)),
        "expected one order for both copies, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    for id in copies.into_iter().rev() {
        target_apprentice(r, apprentice, id);
    }
}

// CR 603.2c + CR 603.3b: both Growth copies trigger Magecraft before either trigger is placed.
#[test]
fn zada_copies_before_magecraft() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let zada = scenario.add_real_card(P0, "Zada, Hedron Grinder", Zone::Battlefield, db);
    let apprentice = scenario.add_real_card(P0, "Silverquill Apprentice", Zone::Battlefield, db);
    let elf = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut r = scenario.build();
    resolve_copy_trigger(&mut r, growth, zada, zada, apprentice);
    let stack = &r.state().stack;
    assert_eq!(stack[0].id, growth);
    assert_eq!(
        stack.len(),
        3,
        "expected both copies before {:?}",
        r.state().waiting_for
    );
    let copies = vec![stack[1].id, stack[2].id];
    assert_ne!(copies[0], copies[1]);
    order_magecraft(&mut r, apprentice, copies);
    settle(&mut r);
    for (id, power) in [(zada, 6), (apprentice, 8), (elf, 4)] {
        assert_eq!(r.state().objects[&id].power(Reader::Outside), Some(power));
    }
}

// CR 608.2c + CR 603.2 + CR 603.3b: Both copies trigger Magecraft before the counters
// are placed; both Magecraft abilities go on the stack afterward.
#[test]
fn foom_adds_counters_before_magecraft() {
    let db = shared_card_db().unwrap();
    let (mut scenario, ids) = reversal_scenario(1, &["Shatter"]);
    let shatter = ids[0];
    let foom = scenario.add_real_card(P0, "Fin Fang Foom", Zone::Battlefield, db);
    let apprentice = scenario.add_real_card(P0, "Silverquill Apprentice", Zone::Battlefield, db);
    let thopter = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    let mut r = scenario.build();
    resolve_copy_trigger(&mut r, shatter, thopter, foom, apprentice);
    let mut copies = Vec::new();
    for _ in 0..2 {
        let WaitingFor::CopyRetarget {
            player: P0,
            copy_id,
            ..
        } = r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        copies.push(copy_id);
        assert_eq!(plus_counters(&r, foom), 0);
        r.act(GameAction::KeepAllCopyTargets).unwrap();
    }
    assert_ne!(copies[0], copies[1]);
    assert_eq!(plus_counters(&r, foom), 2);
    order_magecraft(&mut r, apprentice, copies);
    settle(&mut r);
    assert_eq!(plus_counters(&r, foom), 2);
}
