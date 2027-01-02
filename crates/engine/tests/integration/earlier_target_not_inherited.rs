//! A later instruction acts on what it names, not on an earlier instruction's target.

use engine::database::synthesis::synthesize_planechase;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::object_reads::Reader;
use engine::game::planechase::{restamp_planar_objects_to_controller, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameRng, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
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

const JADE_MONOLITH: &str = "{1}: The next time a source of your choice would deal damage to target creature this turn, that source deals that damage to you instead.";

const SHAMAN_EN_KOR: &str = "{0}: The next 1 damage that would be dealt to this creature this turn is dealt to target creature you control instead.\n{1}{W}: The next time a source of your choice would deal damage to target creature this turn, that damage is dealt to this creature instead.";

const SLIP_OUT_THE_BACK: &str = "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)";

const PROVOKE_THE_TROLLS: &str = "Provoke the Trolls deals 3 damage to any target. If a creature is dealt damage this way, it gets +5/+0 until end of turn.";

const PLAY_WITH_FIRE: &str = "Play with Fire deals 2 damage to any target. If a player is dealt damage this way, scry 1. (Look at the top card of your library. You may put that card on the bottom.)";

const DARKSTEEL_MYR: &str = "Indestructible (Damage and effects that say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still dies.)";

const BURN_FROM_WITHIN: &str = "Burn from Within deals X damage to any target. If a creature is dealt damage this way, it loses indestructible until end of turn. If that creature would die this turn, exile it instead.";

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

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|ty| ManaUnit::new(*ty, ObjectId(0), false, vec![]))
        .collect()
}

/// CR 609.7a: P1 responds to `spell` with `ability` of `source` on `target`, choosing the
/// spell as the damage source.
fn redirect(
    runner: &mut GameRunner,
    source: ObjectId,
    ability: usize,
    target: ObjectId,
    spell: ObjectId,
) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let outcome = runner
        .activate(source, ability)
        .target_object(target)
        .resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&spell)
    ));
    runner
        .act(GameAction::ChooseDamageSource { source: spell })
        .expect("the spell is a legal source");
}

/// Where the picked redirect sends the damage: to P1 (Jade Monolith) or to Shaman en-Kor.
fn redirect_destination(pick_jade: bool, shaman: ObjectId) -> TargetFilter {
    if pick_jade {
        TargetFilter::SpecificPlayer { id: P1 }
    } else {
        TargetFilter::SpecificObject { id: shaman }
    }
}

/// CR 616.1: P1 picks the redirect that sends the paused damage to `destination`. Both sit on
/// the damaged creature with the same label; only their destination differs.
fn pick_redirect(runner: &mut GameRunner, destination: TargetFilter) {
    let state = runner.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: P1,
                candidate_count: 2,
                ..
            }
        ),
        "got {:?}",
        state.waiting_for
    );
    let pending = state.pending_replacement.as_ref().expect("paused damage");
    let index = pending
        .candidates
        .iter()
        .position(|rid| {
            state.objects[&rid.source].replacement_definitions[rid.index as usize]
                .redirect_target
                .as_ref()
                == Some(&destination)
        })
        .expect("the redirect is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the redirect is a legal choice");
}

/// P1's red Hill Giant and white Shaman en-Kor with `counters` +1/+1 counters, plus the mana
/// for Shaman's second ability.
fn add_giant_and_shaman(scenario: &mut GameScenario, counters: u32) -> [ObjectId; 2] {
    let giant = scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .with_color(vec![ManaColor::Red])
        .id();
    let shaman = scenario
        .add_creature_from_oracle(P1, "Shaman en-Kor", 1, 2, SHAMAN_EN_KOR)
        .with_color(vec![ManaColor::White])
        .with_plus_counters(counters)
        .id();
    scenario.with_mana_pool(P1, mana(&[ManaType::White, ManaType::Colorless]));
    [giant, shaman]
}

fn add_free_spell(
    scenario: &mut GameScenario,
    name: &str,
    is_instant: bool,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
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

/// CR 614.9: Jade Monolith sends all of the damage to P1, so no permanent was dealt damage
/// this way and P0 keeps both Mountains.
#[test]
fn redcap_melee_keeps_the_land_when_the_damage_is_redirected_to_a_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario
        .add_creature(P1, "Wall of Omens", 0, 4)
        .with_color(vec![ManaColor::White])
        .id();
    let jade = scenario
        .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
        .id();
    let lands = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Red));
    let melee = add_free_spell(&mut scenario, "Redcap Melee", true, REDCAP_MELEE);
    scenario.with_mana_pool(P1, mana(&[ManaType::Colorless]));
    let mut runner = scenario.build();

    runner.cast(melee).target_object(wall).commit();
    redirect(&mut runner, jade, 0, wall, melee);
    let (_, offered) = settle(&mut runner, wall, lands[0]);

    assert_eq!(zone(&runner, melee), Zone::Graveyard);
    assert_eq!(runner.life(P1), 16);
    assert_eq!(damage(&runner, wall), 0);
    assert!(offered.is_empty());
    for land in lands {
        assert_eq!(zone(&runner, land), Zone::Battlefield);
    }
}

/// CR 614.9: the target is red, but the nonred Shaman en-Kor is dealt the damage instead.
#[test]
fn redcap_melee_sacrifices_when_the_damage_is_redirected_to_a_nonred_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [giant, shaman] = add_giant_and_shaman(&mut scenario, 0);
    let lands = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Red));
    let melee = add_free_spell(&mut scenario, "Redcap Melee", true, REDCAP_MELEE);
    let mut runner = scenario.build();

    runner.cast(melee).target_object(giant).commit();
    redirect(&mut runner, shaman, 1, giant, melee);
    let (_, offered) = settle(&mut runner, giant, lands[0]);

    assert_eq!(zone(&runner, shaman), Zone::Graveyard);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(damage(&runner, giant), 0);
    assert_eq!(offered, lands);
    assert_eq!(zone(&runner, lands[0]), Zone::Graveyard);
    assert_eq!(zone(&runner, lands[1]), Zone::Battlefield);
}

/// CR 616.1: with two redirects on one target, the damaged creature's controller picks which
/// applies. The damage pauses for that choice, and Redcap Melee then reads who was dealt it.
#[test]
fn redcap_melee_reads_the_recipient_after_the_affected_player_picks_a_redirect() {
    for pick_jade in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let [giant, shaman] = add_giant_and_shaman(&mut scenario, 0);
        let jade = scenario
            .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
            .id();
        let lands = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Red));
        let melee = add_free_spell(&mut scenario, "Redcap Melee", true, REDCAP_MELEE);
        scenario.with_mana_pool(P1, mana(&[ManaType::Colorless]));
        let mut runner = scenario.build();

        runner.cast(melee).target_object(giant).commit();
        redirect(&mut runner, shaman, 1, giant, melee);
        redirect(&mut runner, jade, 0, giant, melee);
        runner.pass_both_players();

        pick_redirect(&mut runner, redirect_destination(pick_jade, shaman));
        let (_, offered) = settle(&mut runner, giant, lands[0]);

        assert_eq!(zone(&runner, melee), Zone::Graveyard);
        assert_eq!(damage(&runner, giant), 0);
        assert_eq!(zone(&runner, lands[1]), Zone::Battlefield);
        if pick_jade {
            assert_eq!(runner.life(P1), 16);
            assert_eq!(zone(&runner, shaman), Zone::Battlefield);
            assert!(offered.is_empty());
            assert_eq!(zone(&runner, lands[0]), Zone::Battlefield);
        } else {
            assert_eq!(runner.life(P1), 20);
            assert_eq!(zone(&runner, shaman), Zone::Graveyard);
            assert_eq!(offered, lands);
            assert_eq!(zone(&runner, lands[0]), Zone::Graveyard);
        }
    }
}

/// CR 614.9 + CR 616.1: "if a player is dealt damage this way" reads who was dealt the damage
/// after P1 picked where it goes. The spell's target is a creature either way.
#[test]
fn play_with_fire_scries_only_if_the_picked_redirect_sends_the_damage_to_a_player() {
    for pick_jade in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Top", "Second"]);
        let [giant, shaman] = add_giant_and_shaman(&mut scenario, 0);
        let jade = scenario
            .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
            .id();
        let fire = add_free_spell(&mut scenario, "Play with Fire", true, PLAY_WITH_FIRE);
        scenario.with_mana_pool(P1, mana(&[ManaType::Colorless]));
        let mut runner = scenario.build();
        let library = |runner: &GameRunner| -> Vec<ObjectId> {
            runner.state().players[0].library.iter().copied().collect()
        };
        let before = library(&runner);

        runner.cast(fire).target_object(giant).commit();
        redirect(&mut runner, shaman, 1, giant, fire);
        redirect(&mut runner, jade, 0, giant, fire);
        runner.pass_both_players();
        pick_redirect(&mut runner, redirect_destination(pick_jade, shaman));

        if pick_jade {
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::ScryChoice {
                    player: P0,
                    cards: vec![before[0]],
                }
            );
            // Nothing is kept on top.
            runner
                .act(GameAction::SelectCards { cards: vec![] })
                .expect("the card can go to the bottom");
        }
        // Without a scry prompt, `settle` meets no choice at all.
        settle(&mut runner, giant, giant);

        assert_eq!(zone(&runner, fire), Zone::Graveyard);
        assert_eq!(damage(&runner, giant), 0);
        if pick_jade {
            assert_eq!(runner.life(P1), 18);
            assert_eq!(zone(&runner, shaman), Zone::Battlefield);
            assert_eq!(library(&runner), [before[1], before[0]]);
        } else {
            assert_eq!(runner.life(P1), 20);
            assert_eq!(zone(&runner, shaman), Zone::Graveyard);
            assert_eq!(library(&runner), before);
        }
    }
}

/// CR 608.2c + CR 614.9: "it" is the creature that was dealt damage, not the target.
#[test]
fn provoke_the_trolls_pumps_the_creature_that_was_dealt_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [giant, shaman] = add_giant_and_shaman(&mut scenario, 2);
    let provoke = add_free_spell(
        &mut scenario,
        "Provoke the Trolls",
        true,
        PROVOKE_THE_TROLLS,
    );
    let mut runner = scenario.build();

    runner.cast(provoke).target_object(giant).commit();
    redirect(&mut runner, shaman, 1, giant, provoke);
    settle(&mut runner, giant, giant);

    let power = |id: ObjectId| runner.state().objects[&id].power(Reader::Outside);
    assert_eq!(damage(&runner, shaman), 3);
    assert_eq!(power(shaman), Some(8));
    assert_eq!(damage(&runner, giant), 0);
    assert_eq!(power(giant), Some(3));
}

/// CR 608.2c + CR 614.9: "it" and "that creature" are the one that was dealt damage. Darksteel
/// Myr loses indestructible, so 1 damage would destroy it (CR 704.5g, CR 702.12b), and it is
/// exiled instead. The target dies as usual later in the turn.
#[test]
fn burn_from_within_strips_indestructible_from_the_creature_that_was_dealt_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [_, shaman] = add_giant_and_shaman(&mut scenario, 0);
    let myr = scenario
        .add_creature(P1, "Darksteel Myr", 0, 1)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Indestructible"], DARKSTEEL_MYR)
        .id();
    let burn = scenario
        .add_spell_to_hand_from_oracle(P0, "Burn from Within", false, BURN_FROM_WITHIN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let bolt = add_free_spell(&mut scenario, "Lightning Bolt", true, LIGHTNING_BOLT);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red, ManaType::Red]));
    let mut runner = scenario.build();
    assert!(runner.state().objects[&myr].has_keyword(&Keyword::Indestructible));

    runner.cast(burn).x(1).target_object(shaman).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.activate(shaman, 0).target_object(myr).resolve();
    settle(&mut runner, shaman, shaman);
    assert_eq!(zone(&runner, burn), Zone::Graveyard);
    assert_eq!(zone(&runner, myr), Zone::Exile);
    assert_eq!(damage(&runner, shaman), 0);
    assert_eq!(zone(&runner, shaman), Zone::Battlefield);

    runner.cast(bolt).target_object(shaman).resolve();
    assert_eq!(zone(&runner, shaman), Zone::Graveyard);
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

/// CR 702.26b: a phased-out Loyal Sentry is treated as though it doesn't exist, so its trigger
/// destroys only the attacker.
#[test]
fn loyal_sentry_does_not_destroy_itself_while_phased_out() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let sentry = scenario
        .add_creature_from_oracle(P1, "Loyal Sentry", 1, 1, LOYAL_SENTRY)
        .id();
    let slip = add_free_spell(&mut scenario, "Slip Out the Back", true, SLIP_OUT_THE_BACK);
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
    assert_eq!(runner.state().stack.len(), 1, "the block trigger waits");
    runner.cast(slip).target_object(sentry).commit();
    settle(&mut runner, attacker, attacker);

    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    assert_eq!(zone(&runner, attacker), Zone::Graveyard);
    assert_eq!(zone(&runner, sentry), Zone::Battlefield);
    assert!(runner.state().objects[&sentry].is_phased_out());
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
