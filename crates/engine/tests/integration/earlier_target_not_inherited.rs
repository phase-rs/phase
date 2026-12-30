//! A later instruction acts on what it names, not on an earlier instruction's target.

use engine::database::synthesis::synthesize_planechase;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::object_reads::Reader;
use engine::game::planechase::{restamp_planar_objects_to_controller, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameRng, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const REDCAP_MELEE: &str = "Redcap Melee deals 4 damage to target creature or planeswalker. If a nonred permanent is dealt damage this way, you sacrifice a land.";

const VENGEFUL_VILLAGERS: &str = "Whenever this creature attacks, choose target creature an opponent controls. Tap it, then you may sacrifice an artifact or creature. If you do, put a stun counter on the chosen creature. (If a permanent with a stun counter would become untapped, remove one from it instead.)";

const GRAB_THE_REINS: &str = "Choose one —\n• Until end of turn, you gain control of target creature and it gains haste.\n• Sacrifice a creature. Grab the Reins deals damage equal to that creature's power to any target.\nEntwine {2}{R} (Choose both if you pay the entwine cost.)";

const DARKSTEEL_RELIC: &str =
    "Indestructible (Effects that say \"destroy\" don't destroy this artifact.)";

const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

const LOYAL_SENTRY: &str =
    "When this creature blocks a creature, destroy that creature and this creature.";

const HOTEL_OF_FEARS: &str = "At the beginning of your upkeep, exile the top card of your library. You lose life equal to its mana value. You may play that card this turn.\nPraise Him — Whenever chaos ensues, choose a color. Put X +1/+1 counters on target creature you control, where X is your devotion to that color. Then sacrifice another creature. (Your devotion to a color is the number of mana symbols of that color in the mana costs of permanents you control.)";

/// Passes priority until the stack is empty, choosing `target` and "Green", accepting every
/// "you may", and sacrificing `victim`. Returns the "you may" count and the cards offered.
fn settle(runner: &mut GameRunner, target: ObjectId, victim: ObjectId) -> (usize, Vec<ObjectId>) {
    let (mut optional, mut offered) = (0, Vec::new());
    for _ in 0..30 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                offered.sort();
                return (optional, offered);
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::NamedChoice { .. } => GameAction::ChooseOption {
                choice: "Green".to_string(),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                optional += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                offered.extend(cards);
                GameAction::SelectCards {
                    cards: vec![victim],
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is legal");
    }
    panic!("the stack never emptied");
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn counters(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    let counters = runner.state().objects[&id].counters(Reader::Outside);
    counters.get(&kind).copied().unwrap_or(0)
}

/// CR 608.2d: the caster picks one of their lands as Redcap Melee resolves, whoever controls
/// the damaged creature.
#[test]
fn redcap_melee_sacrifices_a_land_and_not_the_damaged_creature() {
    for controller in [P1, P0] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let creature = scenario.add_creature(controller, "Wall", 0, 5).id();
        let lands = [
            scenario.add_basic_land(P0, ManaColor::Red),
            scenario.add_basic_land(P0, ManaColor::Red),
        ];
        let melee = scenario
            .add_spell_to_hand_from_oracle(P0, "Redcap Melee", true, REDCAP_MELEE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(melee).target_object(creature).commit();
        let (_, offered) = settle(&mut runner, creature, lands[0]);

        assert_eq!(offered, lands, "creature of {controller:?}");
        assert_eq!(zone(&runner, lands[0]), Zone::Graveyard);
        assert_eq!(zone(&runner, lands[1]), Zone::Battlefield);
        assert_eq!(zone(&runner, creature), Zone::Battlefield);
        let damaged = &runner.state().objects[&creature];
        assert_eq!(damaged.damage_marked(Reader::Outside), 4);
    }
}

/// CR 608.2c: the sacrifice is P0's own artifact or creature, and the stun counter still goes
/// on the chosen creature.
#[test]
fn vengeful_villagers_sacrifices_before_the_stun_counter() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let villagers = scenario
        .add_creature_from_oracle(P0, "Vengeful Villagers", 3, 3, VENGEFUL_VILLAGERS)
        .id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let relic = scenario
        .add_artifact_from_oracle(P0, "Darksteel Relic", DARKSTEEL_RELIC)
        .id();
    let target = scenario.add_creature(P1, "Target", 2, 2).id();
    scenario.add_creature(P1, "Bystander", 2, 2);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(villagers, AttackTarget::Player(P1))])
        .expect("Villagers can attack");
    let (optional, offered) = settle(&mut runner, target, bear);

    assert_eq!(optional, 1);
    assert_eq!(offered, [villagers, bear, relic]);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert_eq!(zone(&runner, target), Zone::Battlefield);
    assert!(runner.state().objects[&target].tapped);
    assert_eq!(counters(&runner, target, CounterType::Stun), 1);
}

/// CR 608.2d: with no artifact or creature left, "you may sacrifice" is not a legal choice.
#[test]
fn vengeful_villagers_offers_nothing_without_a_permanent_to_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let villagers = scenario
        .add_creature_from_oracle(P0, "Vengeful Villagers", 3, 3, VENGEFUL_VILLAGERS)
        .id();
    let target = scenario.add_creature(P1, "Target", 2, 2).id();
    scenario.add_creature(P1, "Bystander", 2, 2);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(villagers, AttackTarget::Player(P1))])
        .expect("Villagers can attack");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the target is legal");
    runner.cast(bolt).target_object(villagers).commit();
    let (optional, offered) = settle(&mut runner, target, villagers);

    assert_eq!(zone(&runner, villagers), Zone::Graveyard);
    assert!(
        runner.state().objects[&target].tapped,
        "the trigger resolved"
    );
    assert_eq!(optional, 0);
    assert!(offered.is_empty());
    assert_eq!(counters(&runner, target, CounterType::Stun), 0);
}

/// CR 700.7: "this creature" is Loyal Sentry. Both are destroyed before combat damage.
#[test]
fn loyal_sentry_destroys_the_creature_it_blocks_and_itself() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let sentry = scenario
        .add_creature_from_oracle(P1, "Loyal Sentry", 1, 1, LOYAL_SENTRY)
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the creature can attack");
    for _ in 0..4 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner.act(GameAction::PassPriority).expect("priority");
        }
    }
    runner
        .declare_blockers(&[(sentry, attacker)])
        .expect("Loyal Sentry can block");
    let (_, offered) = settle(&mut runner, attacker, attacker);

    assert!(offered.is_empty());
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    assert_eq!(zone(&runner, attacker), Zone::Graveyard);
    assert_eq!(zone(&runner, sentry), Zone::Graveyard);
}

/// Puts Hotel of Fears face up with P0 as planar controller.
fn install_hotel(runner: &mut GameRunner) {
    let name = "Hotel of Fears";
    let parsed = parse_oracle_text(HOTEL_OF_FEARS, name, &[], &["Plane".to_string()], &[]);
    let mut face = CardFace {
        name: name.to_string(),
        card_type: CardType {
            core_types: vec![CoreType::Plane],
            ..Default::default()
        },
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        ..CardFace::default()
    };
    synthesize_planechase(&mut face);

    let state = runner.state_mut();
    let plane = create_planar_deck_card(state, &face, P0);
    state.planar_deck.retain(|id| *id != plane);
    state.objects.get_mut(&plane).unwrap().face_down = false;
    state.command_zone.push_back(plane);
    state.planar_controller = Some(P0);
    restamp_planar_objects_to_controller(state);
    engine::game::layers::mark_layers_full(state);
}

/// CR 901.9b: P0 rolls the planar die and gets chaos, using a seed found on a cloned game.
fn roll_chaos(runner: &mut GameRunner) {
    let rolled_chaos = |events: &[GameEvent]| {
        events.iter().any(|event| {
            matches!(event, GameEvent::PlanarDieRolled { player_id, face }
                if *player_id == P0 && *face == PlanarDieFace::Chaos)
        })
    };
    let seed = (0..512)
        .find(|seed| {
            let mut probe = GameRunner::from_state(runner.state().clone());
            probe.state_mut().rng = GameRng::seed_from_u64(*seed);
            probe
                .act(GameAction::RollPlanarDie)
                .is_ok_and(|result| rolled_chaos(&result.events))
        })
        .expect("some seed rolls chaos");
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    let result = runner
        .act(GameAction::RollPlanarDie)
        .expect("the planar die roll is legal");
    assert!(rolled_chaos(&result.events));
}

/// CR 608.2c + CR 311.2: a plane is not a creature, so "another creature" means other than the
/// creature that got the counters.
#[test]
fn hotel_of_fears_does_not_offer_the_creature_that_got_the_counters() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Filler"; 8]);
    }
    let a = scenario
        .add_creature(P0, "A", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let b = scenario.add_creature(P0, "B", 2, 2).id();
    let c = scenario.add_creature(P0, "C", 2, 2).id();
    let mut runner = scenario.build();
    install_hotel(&mut runner);

    roll_chaos(&mut runner);
    let (_, offered) = settle(&mut runner, a, b);

    assert_eq!(offered, [b, c]);
    assert_eq!(zone(&runner, b), Zone::Graveyard);
    assert_eq!(zone(&runner, a), Zone::Battlefield);
    assert_eq!(counters(&runner, a, CounterType::Plus1Plus1), 1);
}

/// CR 608.2d: with both modes chosen, the sacrifice isn't limited to the stolen creature, and
/// the damage is the sacrificed creature's power.
#[test]
fn grab_the_reins_can_sacrifice_a_creature_it_did_not_steal() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let own = scenario.add_vanilla(P0, 3, 3);
    let stolen = scenario.add_vanilla(P1, 2, 2);
    let reins = scenario
        .add_spell_to_hand_from_oracle(P0, "Grab the Reins", true, GRAB_THE_REINS)
        .from_oracle_text_with_keywords(&["Entwine"], GRAB_THE_REINS)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();

    runner
        .cast(reins)
        .modes(&[0, 1])
        .target_object(stolen)
        .target_player(P1)
        .effect_zone(&[own])
        .resolve();

    assert_eq!(zone(&runner, own), Zone::Graveyard);
    assert_eq!(zone(&runner, stolen), Zone::Battlefield);
    assert_eq!(runner.state().objects[&stolen].controller, P0);
    assert_eq!(runner.life(P1), 17);
}
