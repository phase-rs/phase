use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_library_at_index;
use engine::types::ability::TargetRef;
use engine::types::actions::{CastChoice, GameAction};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastOfferKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const VENGEANCE: &str =
    "Whenever you cast a spell from your graveyard, this enchantment deals 2 damage to any target.";
const EMET: &str = "Emet-Selch of the Third Seat";
const DOC: &str = "Doc Aurlock, Grizzled Genius";

fn new_game() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(
            player,
            &["Lib 1", "Lib 2", "Lib 3", "Lib 4", "Lib 5", "Lib 6"],
        );
    }
    scenario
}

fn card(scenario: &mut GameScenario, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        owner,
        name,
        zone,
        shared_card_db().expect("integration card fixture"),
    )
}

fn secrets(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    card(
        scenario,
        controller,
        "Secrets of the Dead",
        Zone::Battlefield,
    )
}

fn fund_cost(runner: &mut GameRunner, caster: PlayerId, cost: &str) {
    let ManaCost::Cost { generic, shards } = parse_mtgjson_mana_cost(cost) else {
        panic!("expected a payable test cost");
    };
    let mana = std::iter::repeat_n(ManaType::Colorless, generic as usize).chain(shards.iter().map(
        |shard| match shard {
            ManaCostShard::Green => ManaType::Green,
            ManaCostShard::Blue => ManaType::Blue,
            ManaCostShard::Red => ManaType::Red,
            ManaCostShard::White => ManaType::White,
            other => panic!("unexpected test mana shard: {other:?}"),
        },
    ));
    for kind in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(caster, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

fn triggered(runner: &GameRunner, watcher: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == watcher
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn resolve_all(runner: &mut GameRunner) {
    for _ in 0..80 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            ref other => panic!("unexpected resolution prompt: {other:?}"),
        };
        runner
            .act(action)
            .expect("resolve the cast and its triggers");
    }
    panic!("the stack did not empty");
}

fn start_attack(runner: &mut GameRunner, attacker: ObjectId, defender: PlayerId) {
    runner
        .state_mut()
        .objects
        .get_mut(&attacker)
        .unwrap()
        .summoning_sick = false;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).unwrap();
    }
}

fn wrexial_cast(
    runner: &mut GameRunner,
    wrexial: ObjectId,
    caster: PlayerId,
    victim: PlayerId,
    stolen: ObjectId,
) {
    let life = runner.life(victim);
    start_attack(runner, wrexial, victim);
    runner.combat_damage();
    assert_eq!(runner.life(victim), life - 5);
    let target = TargetRef::Object(stolen);
    if let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    {
        assert_eq!(*player, caster);
        assert!(target_slots[selection.current_slot]
            .legal_targets
            .contains(&target));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .unwrap();
    }
    // With one legal target, combat advancement may already have reached the cast offer.
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == caster)
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_eq!(runner.state().objects[&stolen].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&stolen].controller, caster);
}

fn flashback(runner: &mut GameRunner, spell: ObjectId, mana: &str) {
    fund_cost(runner, P0, mana);
    runner.cast(spell).target_player(P1).commit();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

#[test]
fn secrets_of_the_dead_ignores_an_opponents_graveyard() {
    let mut s = new_game();
    let watcher = secrets(&mut s, P0);
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let stolen = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let mut r = s.build();
    let hand = r.state().players[0].hand.len();

    wrexial_cast(&mut r, wrexial, P0, P1, stolen);
    // CR 109.5 + CR 400.3: The cast began in the damaged player's graveyard.
    assert_eq!(triggered(&r, watcher), 0);
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 1,
        "only Revitalize draws"
    );

    let top = r.state().library_of(P0)[0];
    flashback(&mut r, own, "{2}{U}");
    assert_eq!(triggered(&r, watcher), 1);
    r.resolve_top();
    assert_eq!(r.state().objects[&own].zone, Zone::Stack);
    assert!(r.state().players[0].hand.contains(&top));
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 2,
        "Secrets draws before Think Twice"
    );
    resolve_all(&mut r);
    assert_eq!(r.state().players[0].hand.len(), hand + 3);
}

#[test]
fn burning_vengeance_ignores_an_opponents_graveyard() {
    let mut s = new_game();
    let watcher = s
        .add_enchantment_from_oracle(P0, "Burning Vengeance", VENGEANCE)
        .id();
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let stolen = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let mut r = s.build();
    let life = r.life(P1);

    wrexial_cast(&mut r, wrexial, P0, P1, stolen);
    // CR 603.3d: If a trigger was offered, choose its target before counting it.
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .unwrap();
    }
    assert_eq!(triggered(&r, watcher), 0);
    resolve_all(&mut r);
    assert_eq!(r.life(P1), life - 5);

    flashback(&mut r, own, "{2}{U}");
    assert_eq!(triggered(&r, watcher), 1);
    resolve_all(&mut r);
    assert_eq!(r.life(P1), life - 7);
}

#[test]
fn sevinne_first_spell_skips_an_opponents_graveyard_cast() {
    let mut s = new_game();
    let sevinne = card(&mut s, P0, "Sevinne, the Chronoclasm", Zone::Battlefield);
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let stolen = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let first = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let second = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let mut r = s.build();
    let hand = r.state().players[0].hand.len();

    wrexial_cast(&mut r, wrexial, P0, P1, stolen);
    let history = &r.state().spells_cast_this_turn_by_player[&P0];
    assert_eq!(history[0].spell_object_id, Some(stolen));
    assert_eq!(history[0].from_zone_owner, Some(P1));
    assert_eq!(triggered(&r, sevinne), 0);
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 1,
        "Revitalize resolves once"
    );

    flashback(&mut r, first, "{2}{U}");
    assert_eq!(triggered(&r, sevinne), 1);
    let copied = (0..2).any(|_| {
        r.act(GameAction::PassPriority).unwrap().events.iter().any(|event| {
            matches!(event, GameEvent::SpellCopied { original_id, .. } if *original_id == first)
        })
    });
    assert!(copied, "Sevinne copied the first Think Twice");

    r.resolve_top();
    assert_eq!(r.state().objects[&first].zone, Zone::Stack);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 2,
        "the copy draws a card"
    );
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 3,
        "the original also draws a card"
    );
    // CR 707.10: The copy was put on the stack without being cast.
    assert_eq!(r.state().spells_cast_this_turn_by_player[&P0].len(), 2);
    flashback(&mut r, second, "{2}{U}");
    assert_eq!(triggered(&r, sevinne), 0);
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 4,
        "the second cast resolves once"
    );
}

fn tinybones_steals(reducer: &str) {
    let mut s = new_game();
    card(&mut s, P0, reducer, Zone::Battlefield);
    let tinybones = card(&mut s, P0, "Tinybones, the Pickpocket", Zone::Battlefield);
    let stolen = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
    let mut r = s.build();

    start_attack(&mut r, tinybones, P1);
    let mut offered = None;
    for _ in 0..40 {
        if r.state().objects[&stolen].zone == Zone::Stack {
            break;
        }
        let action = match r.state().waiting_for.clone() {
            // CR 603.3b + CR 603.3d: order Tinybones and Emet-Selch before
            // Emet-Selch's trigger is removed for lack of a legal target.
            WaitingFor::OrderTriggers {
                player: P0,
                triggers,
            } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection {
                player: P0,
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                player: P0,
                target_slots,
                selection,
                ..
            } => {
                let target = TargetRef::Object(stolen);
                assert!(target_slots[selection.current_slot]
                    .legal_targets
                    .contains(&target));
                GameAction::ChooseTarget {
                    target: Some(target),
                }
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
            } => {
                assert_eq!(offered.replace(hit_card), None);
                fund_cost(&mut r, P0, "{1}{G}");
                GameAction::GraveyardPaidCastChoice {
                    choice: CastChoice::Cast,
                }
            }
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            other => panic!("unexpected prompt in Tinybones' attack: {other:?}"),
        };
        r.act(action).expect("Tinybones' paid cast");
    }
    assert_eq!(offered, Some(stolen), "the paid-cast offer named the Bears");
    assert_eq!(r.state().objects[&stolen].zone, Zone::Stack);
    assert_eq!(r.state().objects[&stolen].controller, P0);
    // CR 601.2f + CR 109.5: The reducer leaves the full cost for P1's graveyard.
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

#[test]
fn emet_selch_charges_full_price_from_an_opponents_graveyard() {
    tinybones_steals(EMET);
}

#[test]
fn emet_selch_discounts_your_own_graveyard() {
    for reducer in [None, Some(EMET)] {
        let mut s = new_game();
        if let Some(name) = reducer {
            card(&mut s, P0, name, Zone::Battlefield);
        }
        let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
        let mut r = s.build();
        fund_cost(&mut r, P0, "{U}");
        let paid = r.cast(own).try_resolve().is_ok();
        assert_eq!(paid, reducer.is_some());
        assert_eq!(
            r.state().objects[&own].zone,
            if paid { Zone::Exile } else { Zone::Graveyard }
        );
    }
}

#[test]
fn doc_aurlock_reads_each_origin() {
    tinybones_steals(DOC);

    let mut s = new_game();
    card(&mut s, P0, DOC, Zone::Battlefield);
    let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let impulse = card(&mut s, P0, "Reckless Impulse", Zone::Hand);
    let exiled = card(&mut s, P0, "Revitalize", Zone::Library);
    let hand = card(&mut s, P0, "Revitalize", Zone::Hand);
    let mut r = s.build();
    move_to_library_at_index(r.state_mut(), exiled, Some(0), &mut Vec::new());

    fund_cost(&mut r, P0, "{1}{R}");
    r.cast(impulse)
        .resolve()
        .assert_zone(&[exiled], Zone::Exile);

    flashback(&mut r, own, "{U}");
    assert!(r.state().players[0].mana_pool.is_empty());
    resolve_all(&mut r);

    // CR 601.2f: the {2} exile discount removes generic mana only.
    fund_cost(&mut r, P0, "{W}");
    let cast = r.cast(exiled).commit();
    assert_eq!(
        cast.state().objects[&exiled].cast_from_zone,
        Some(Zone::Exile)
    );
    assert!(cast.state().players[0].mana_pool.is_empty());
    let outcome = cast.resolve();
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_life_delta(P0, 3);

    fund_cost(&mut r, P0, "{1}{W}");
    r.cast(hand).commit();
    assert_eq!(r.state().objects[&hand].cast_from_zone, Some(Zone::Hand));
    assert!(r.state().players[0].mana_pool.is_empty());
    resolve_all(&mut r);
}

#[test]
fn a_graveyard_still_means_any_graveyard() {
    let mut s = new_game();
    let ash = card(&mut s, P0, "Ash Zealot", Zone::Battlefield);
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let stolen = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let hand = card(&mut s, P0, "Think Twice", Zone::Hand);
    let mut r = s.build();
    let life = r.life(P0);

    wrexial_cast(&mut r, wrexial, P0, P1, stolen);
    assert_eq!(triggered(&r, ash), 1);
    // Ash Zealot deals 3 before Revitalize gains it back.
    for _ in 0..4 {
        if triggered(&r, ash) == 0 {
            break;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.life(P0), life - 3);
    resolve_all(&mut r);
    assert_eq!(r.life(P0), life);
    flashback(&mut r, own, "{2}{U}");
    assert_eq!(triggered(&r, ash), 1);
    resolve_all(&mut r);
    assert_eq!(r.life(P0), life - 3);
    fund_cost(&mut r, P0, "{1}{U}");
    r.cast(hand).commit();
    assert_eq!(r.state().objects[&hand].zone, Zone::Stack);
    assert_eq!(triggered(&r, ash), 0);
    resolve_all(&mut r);
    assert_eq!(r.life(P0), life - 3);
}

#[test]
fn a_copy_of_an_exiled_card_is_not_cast_from_a_graveyard() {
    for owner in [P0, P1] {
        let mut s = new_game();
        let watcher = secrets(&mut s, P0);
        let ritual = card(&mut s, P0, "Psionic Ritual", Zone::Hand);
        let original = card(&mut s, owner, "Revitalize", Zone::Graveyard);
        let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
        let mut r = s.build();

        fund_cost(&mut r, P0, "{4}{U}{U}");
        r.cast(ritual)
            .target_object(original)
            .commit()
            .stop_at_optional()
            .resolve();
        assert_eq!(r.state().objects[&original].zone, Zone::Exile);
        let hand = r.state().players[0].hand.len();
        let action = match &r.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player: P0, cards, ..
            } => {
                assert_eq!(cards, &[original]);
                GameAction::SelectCards {
                    cards: vec![original],
                }
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("expected the copy offer, got {other:?}"),
        };
        r.act(action).unwrap();
        let copy = r
            .state()
            .stack
            .iter()
            .find_map(|entry| {
                let obj = r.state().objects.get(&entry.id)?;
                (obj.is_copy && obj.name == "Revitalize").then_some(obj)
            })
            .expect("the copy was cast");
        // CR 707.12: the copy is cast from the zone of its original after exile.
        assert_eq!(copy.cast_from_zone, Some(Zone::Exile));
        assert_eq!(triggered(&r, watcher), 0);
        resolve_all(&mut r);
        assert_eq!(
            r.state().players[0].hand.len(),
            hand + 1,
            "Revitalize draws"
        );
        assert_eq!(r.state().objects[&ritual].zone, Zone::Exile);

        flashback(&mut r, own, "{2}{U}");
        assert_eq!(triggered(&r, watcher), 1);
        resolve_all(&mut r);
        assert_eq!(
            r.state().players[0].hand.len(),
            hand + 3,
            "Secrets and Think Twice both draw"
        );
    }
}

#[test]
fn a_shared_graveyard_is_yours_whoever_owns_the_card() {
    let shared_game = || {
        let mut s = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P0, &["Lib 1", "Lib 2", "Lib 3", "Lib 4"]);
        let spell = card(&mut s, P1, "Think Twice", Zone::Graveyard);
        (s, spell)
    };

    let (mut s, spell) = shared_game();
    card(&mut s, P0, EMET, Zone::Battlefield);
    let mut r = s.build();
    assert_eq!(r.state().objects[&spell].owner, P1);
    assert_eq!(r.state().graveyard_of(P0), r.state().graveyard_of(P1));
    assert!(r.state().graveyard_of(P0).contains(&spell));
    flashback(&mut r, spell, "{U}");
    assert!(r.state().players[0].mana_pool.is_empty());
    resolve_all(&mut r);

    let (mut s, spell) = shared_game();
    let sevinne = card(&mut s, P0, "Sevinne, the Chronoclasm", Zone::Battlefield);
    let mut r = s.build();
    assert_eq!(r.state().objects[&spell].owner, P1);
    flashback(&mut r, spell, "{2}{U}");
    assert_eq!(
        r.state().spells_cast_this_turn_by_player[&P0][0].from_zone_owner,
        None
    );
    assert_eq!(triggered(&r, sevinne), 1);
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        2,
        "both Think Twice spells resolve"
    );
}

#[test]
fn an_opponent_casting_from_your_graveyard_does_not_trigger_you() {
    let mut s = new_game();
    let ours = secrets(&mut s, P0);
    let theirs = secrets(&mut s, P1);
    let wrexial = card(&mut s, P1, "Wrexial, the Risen Deep", Zone::Battlefield);
    let stolen = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let own = card(&mut s, P0, "Think Twice", Zone::Graveyard);
    let mut r = s.build();
    let state = r.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    wrexial_cast(&mut r, wrexial, P1, P0, stolen);
    assert_eq!(triggered(&r, ours), 0, "P0 did not cast it");
    assert_eq!(triggered(&r, theirs), 0, "P1 cast it from P0's graveyard");
    resolve_all(&mut r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    r.act(GameAction::PassPriority).unwrap();
    let hand = r.state().players[0].hand.len();
    let top = r.state().library_of(P0)[0];
    flashback(&mut r, own, "{2}{U}");
    assert_eq!(triggered(&r, ours), 1);
    r.resolve_top();
    assert_eq!(r.state().objects[&own].zone, Zone::Stack);
    assert!(r.state().players[0].hand.contains(&top));
    assert_eq!(r.state().players[0].hand.len(), hand + 1, "Secrets draws");
    resolve_all(&mut r);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand + 2,
        "Think Twice also draws"
    );
}
