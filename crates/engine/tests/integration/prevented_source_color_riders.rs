//! CR 615.5 + CR 609.7: "If damage from a red/black source is prevented this way, ..."
//! gates the shield's additional effect on the color of the prevented damage's source. CR 608.2h:
//! a source that has left is read as it last existed.
//!
//! P0 is protected; P1 and P2 control sources. Oracle texts are verbatim from MTGJSON.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    DamageTargetFilter, DamageTargetPlayerScope, SourceExclusion, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const HONORABLE_PASSAGE: &str = "The next time a source of your choice would deal damage to any target this turn, prevent that damage. If damage from a red source is prevented this way, Honorable Passage deals that much damage to the source's controller.";
const SHADOWBANE: &str = "The next time a source of your choice would deal damage to you and/or creatures you control this turn, prevent that damage. If damage from a black source is prevented this way, you gain that much life.";
const MOGG_FANATIC: &str = "Sacrifice this creature: It deals 1 damage to any target.";
const CERULEAN_WISPS: &str =
    "Target creature becomes blue until end of turn. Untap that creature.\nDraw a card.";
const APHOTIC_WISPS: &str = "Target creature becomes black and gains fear until end of turn. (It can't be blocked except by artifact creatures and/or black creatures.)\nDraw a card.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const PESTILENCE: &str = "At the beginning of the end step, if no creatures are on the battlefield, sacrifice this enchantment.\n{B}: This enchantment deals 1 damage to each creature and each player.";
const COMEUPPANCE: &str = "Prevent all damage that would be dealt to you and planeswalkers you control this turn by sources you don't control. If damage from a creature source is prevented this way, Comeuppance deals that much damage to that creature. If damage from a noncreature source is prevented this way, Comeuppance deals that much damage to the source's controller.";
const SEARING_BLOOD: &str = "Searing Blood deals 2 damage to target creature. When that creature dies this turn, Searing Blood deals 3 damage to the creature's controller.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const DEFLECTING_PALM: &str = "The next time a source of your choice would deal damage to you this turn, prevent that damage. If damage is prevented this way, Deflecting Palm deals that much damage to that source's controller.";
const AJANIS_PRIDEMATE: &str = "Whenever you gain life, put a +1/+1 counter on this creature.";
const BLOODFIRE_COLOSSUS: &str =
    "{R}, Sacrifice this creature: It deals 6 damage to each creature and each player.";
const FLARING_PAIN: &str = "Damage can't be prevented this turn.\nFlashback {R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

/// Three players in P0's precombat main phase, each with cards left to draw.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    }
    scenario
}

fn instant(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .id()
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    color: ManaColor,
) -> ObjectId {
    scenario
        .add_creature(player, name, 3, 3)
        .with_color(vec![color])
        .id()
}

fn mogg_fanatic(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P1, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
        .with_color(vec![ManaColor::Red])
        .id()
}

fn pestilence(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P1, "Pestilence", PESTILENCE)
        .with_color(vec![ManaColor::Black])
        .id()
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    let label = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{label}: {error:?}"))
        .events
}

/// Pass until `player` holds priority. The stack must not change on the way.
fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    let depth = runner.state().stack.len();
    for _ in 0..3 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                act(runner, GameAction::PassPriority);
            }
            ref other => panic!("expected priority, got {other:?}"),
        }
        assert_eq!(runner.state().stack.len(), depth);
    }
    panic!("{player:?} never got priority");
}

/// Make it `player`'s precombat main phase, before anything has happened in it.
fn start_main_of(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

/// Resolve the top of the stack, or stop at the choice it asks for.
fn resolve_top(runner: &mut GameRunner) -> Vec<GameEvent> {
    let depth = runner.state().stack.len();
    assert!(depth > 0, "nothing to resolve");
    let mut events = Vec::new();
    for _ in 0..3 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        events.extend(act(runner, GameAction::PassPriority));
        if runner.state().stack.len() < depth
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
    }
    panic!("the top of the stack never resolved");
}

/// All three players pass once, resolving the top of the stack even when a trigger
/// takes its place.
fn pass_all(runner: &mut GameRunner) -> Vec<GameEvent> {
    [P0, P1, P2]
        .iter()
        .flat_map(|_| act(runner, GameAction::PassPriority))
        .collect()
}

/// The active player has priority and nothing is on the stack.
fn assert_quiet(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == state.active_player),
        "got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "got {:?}", state.stack);
}

/// P0 is asked for the damage source and names `source`.
fn choose_source(runner: &mut GameRunner, source: ObjectId) {
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a source choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert!(options.contains(&source), "offered {options:?}");
    act(runner, GameAction::ChooseDamageSource { source });
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// P0 casts Honorable Passage targeting P0 and names `source`.
fn cast_passage(runner: &mut GameRunner, passage: ObjectId, source: ObjectId) {
    give_priority(runner, P0);
    runner.cast(passage).target_player(P0).commit();
    resolve_top(runner);
    choose_source(runner, source);
    assert_quiet(runner);
}

/// P0 casts `spell` (Shadowbane, Deflecting Palm), which has no target, and names `source`.
fn cast_untargeted(runner: &mut GameRunner, spell: ObjectId, source: ObjectId) {
    give_priority(runner, P0);
    runner.cast(spell).commit();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the spell asks for no target, got {:?}",
        runner.state().waiting_for
    );
    let targets = runner
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone())
        .expect("the spell on the stack");
    assert!(targets.is_empty(), "got {targets:?}");
    resolve_top(runner);
    choose_source(runner, source);
    assert_quiet(runner);
}

/// `caster` casts `spell` on `target` and it resolves.
fn cast_on(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId, target: ObjectId) {
    give_priority(runner, caster);
    runner.cast(spell).target_object(target).commit();
    resolve_top(runner);
    assert_quiet(runner);
}

/// `controller` sacrifices Mogg Fanatic to deal 1 damage to P0.
fn fanatic_hits_p0(
    runner: &mut GameRunner,
    controller: PlayerId,
    fanatic: ObjectId,
) -> Vec<GameEvent> {
    give_priority(runner, controller);
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: fanatic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let WaitingFor::TargetSelection { player, .. } = runner.state().waiting_for else {
        panic!(
            "expected a target choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, controller);
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    );
    assert_eq!(zone_of(runner, fanatic), Zone::Graveyard);
    let events = resolve_top(runner);
    assert_quiet(runner);
    events
}

/// P1 activates Pestilence once.
fn pestilence_hit(runner: &mut GameRunner, pestilence: ObjectId) -> Vec<GameEvent> {
    give_priority(runner, P1);
    let unit = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
    assert!(runner.state_mut().add_mana_to_pool(P1, unit).is_some());
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: pestilence,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let events = resolve_top(runner);
    assert_quiet(runner);
    events
}

/// P1's `attacker` attacks `defender` unblocked and deals its combat damage.
fn attack(runner: &mut GameRunner, attacker: ObjectId, defender: PlayerId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    let mut attacked = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { player, .. } => {
                assert_eq!(player, P1);
                assert!(!attacked);
                attacked = true;
                events.extend(
                    runner
                        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
                        .expect("declare the attack")
                        .events,
                );
            }
            WaitingFor::DeclareBlockers { player, .. } => {
                assert_eq!(player, defender);
                events.extend(
                    runner
                        .declare_blockers(&[])
                        .expect("declare no blocks")
                        .events,
                );
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::CombatDamage => {
                assert!(attacked);
                events.extend(runner.pass_combat_damage_window());
                assert_quiet(runner);
                return events;
            }
            WaitingFor::Priority { .. } => {
                events.extend(act(runner, GameAction::PassPriority));
            }
            ref other => panic!("unexpected choice in combat: {other:?}"),
        }
    }
    panic!("combat never reached its damage");
}

fn lives(runner: &GameRunner) -> [i32; 3] {
    [P0, P1, P2].map(|player| runner.life(player))
}

fn prevented(events: &[GameEvent]) -> u32 {
    events
        .iter()
        .map(|event| match event {
            GameEvent::DamagePrevented { amount, .. } => *amount,
            _ => 0,
        })
        .sum()
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn damage_on(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object].damage_marked(Reader::Outside)
}

// ---------------------------------------------------------------------------
// Honorable Passage
// ---------------------------------------------------------------------------

/// P0 casts Honorable Passage in P1's turn naming P1's 3/3 of `color`, which attacks P0.
fn passage_against_attacker(color: ManaColor) -> ([i32; 3], u32) {
    let mut scenario = board();
    let passage = instant(&mut scenario, P0, "Honorable Passage", HONORABLE_PASSAGE);
    let attacker = creature(&mut scenario, P1, "Attacker", color);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    cast_passage(&mut runner, passage, attacker);
    let events = attack(&mut runner, attacker, P0);
    (lives(&runner), prevented(&events))
}

#[test]
fn passage_reflects_damage_to_a_red_sources_controller() {
    assert_eq!(passage_against_attacker(ManaColor::Red), ([20, 17, 20], 3));
}

#[test]
fn passage_reflects_nothing_for_a_green_source() {
    assert_eq!(
        passage_against_attacker(ManaColor::Green),
        ([20, 20, 20], 3)
    );
}

/// P1's Mogg Fanatic, optionally made blue, hits P0 through Honorable Passage.
fn passage_against_fanatic(wisps: bool) -> [i32; 3] {
    let mut scenario = board();
    let passage = instant(&mut scenario, P0, "Honorable Passage", HONORABLE_PASSAGE);
    let cerulean = instant(&mut scenario, P1, "Cerulean Wisps", CERULEAN_WISPS);
    let fanatic = mogg_fanatic(&mut scenario);
    let mut runner = scenario.build();
    if wisps {
        cast_on(&mut runner, P1, cerulean, fanatic);
        assert_eq!(runner.state().objects[&fanatic].color, [ManaColor::Blue]);
    }
    cast_passage(&mut runner, passage, fanatic);
    let events = fanatic_hits_p0(&mut runner, P1, fanatic);
    assert_eq!(prevented(&events), 1);
    // The card in the graveyard has its printed color again.
    assert_eq!(runner.state().objects[&fanatic].color, [ManaColor::Red]);
    lives(&runner)
}

/// CR 608.2h: the Fanatic was blue when it last existed, though the card is red.
#[test]
fn passage_reads_the_departed_sources_last_color() {
    assert_eq!(passage_against_fanatic(true), [20, 20, 20]);
}

#[test]
fn passage_reflects_damage_of_a_departed_red_source() {
    assert_eq!(passage_against_fanatic(false), [20, 19, 20]);
}

/// CR 608.2h: "the source's controller" is who last controlled it, not its owner.
#[test]
fn passage_hits_the_departed_sources_last_controller() {
    let mut scenario = board();
    let passage = instant(&mut scenario, P0, "Honorable Passage", HONORABLE_PASSAGE);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P2, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    let fanatic = mogg_fanatic(&mut scenario);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P2);
    cast_on(&mut runner, P2, treason, fanatic);
    assert_eq!(runner.state().objects[&fanatic].controller, P2);
    cast_passage(&mut runner, passage, fanatic);
    let events = fanatic_hits_p0(&mut runner, P2, fanatic);
    assert_eq!(prevented(&events), 1);
    assert_eq!(runner.state().objects[&fanatic].owner, P1);
    assert_eq!(lives(&runner), [20, 20, 19]);
}

// ---------------------------------------------------------------------------
// Shadowbane
// ---------------------------------------------------------------------------

/// CR 615.1a: one activation of a black sweeper is prevented for P0 and P0's creatures only.
#[test]
fn shadowbane_covers_you_and_your_creatures() {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let mine = [
        creature(&mut scenario, P0, "Bear A", ManaColor::Green),
        creature(&mut scenario, P0, "Bear B", ManaColor::Green),
    ];
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Test Walker", "Test", 3, "[+1]: You gain 1 life.")
        .id();
    let theirs = [
        creature(&mut scenario, P1, "Bear C", ManaColor::Green),
        creature(&mut scenario, P2, "Bear D", ManaColor::Green),
    ];
    let source = pestilence(&mut scenario);
    let mut runner = scenario.build();
    cast_untargeted(&mut runner, shadowbane, source);

    let shields: Vec<_> = runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter(|shield| !shield.is_consumed)
        .map(|shield| shield.damage_target_filter.clone())
        .collect();
    assert_eq!(
        shields,
        [Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
            player: DamageTargetPlayerScope::Controller,
            permanent_type: Some(CoreType::Creature),
            source_scope: SourceExclusion::Include,
        })]
    );

    let events = pestilence_hit(&mut runner, source);
    assert_eq!(prevented(&events), 3);
    assert_eq!(lives(&runner), [23, 19, 19]);
    assert_eq!(mine.map(|id| damage_on(&runner, id)), [0, 0]);
    assert_eq!(theirs.map(|id| damage_on(&runner, id)), [1, 1]);
    assert_eq!(zone_of(&runner, walker), Zone::Battlefield);

    // CR 615.8: that was the source's next damage; its damage after that is dealt normally.
    let events = pestilence_hit(&mut runner, source);
    assert_eq!(prevented(&events), 0);
    assert_eq!(lives(&runner), [22, 18, 18]);
    assert_eq!(mine.map(|id| damage_on(&runner, id)), [1, 1]);
}

/// P0 casts Shadowbane in P1's turn naming P1's 3/3 of `color`, which attacks `defender`.
fn shadowbane_against_attacker(color: ManaColor, defender: PlayerId) -> ([i32; 3], u32) {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let attacker = creature(&mut scenario, P1, "Attacker", color);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    cast_untargeted(&mut runner, shadowbane, attacker);
    let events = attack(&mut runner, attacker, defender);
    (lives(&runner), prevented(&events))
}

#[test]
fn shadowbane_gains_nothing_for_a_red_source() {
    assert_eq!(
        shadowbane_against_attacker(ManaColor::Red, P0),
        ([20, 20, 20], 3)
    );
}

#[test]
fn shadowbane_leaves_damage_to_another_player() {
    assert_eq!(
        shadowbane_against_attacker(ManaColor::Black, P2),
        ([20, 20, 17], 0)
    );
}

/// CR 608.2h: the Fanatic was black when it last existed, though the card is red.
#[test]
fn shadowbane_reads_the_departed_sources_last_color() {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let aphotic = instant(&mut scenario, P1, "Aphotic Wisps", APHOTIC_WISPS);
    let fanatic = mogg_fanatic(&mut scenario);
    let mut runner = scenario.build();
    cast_on(&mut runner, P1, aphotic, fanatic);
    assert_eq!(runner.state().objects[&fanatic].color, [ManaColor::Black]);
    cast_untargeted(&mut runner, shadowbane, fanatic);
    let events = fanatic_hits_p0(&mut runner, P1, fanatic);
    assert_eq!(prevented(&events), 1);
    assert_eq!(runner.state().objects[&fanatic].color, [ManaColor::Red]);
    assert_eq!(lives(&runner), [21, 20, 20]);
}

/// CR 615.12: damage that can't be prevented is dealt, and no life is gained for it.
#[test]
fn shadowbane_gains_nothing_for_unpreventable_damage() {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let pain = scenario
        .add_spell_to_hand_from_oracle(P1, "Flaring Pain", true, "")
        .from_oracle_text_with_keywords(&["Flashback"], FLARING_PAIN)
        .id();
    let source = pestilence(&mut scenario);
    let mut runner = scenario.build();
    cast_untargeted(&mut runner, shadowbane, source);
    give_priority(&mut runner, P1);
    runner.cast(pain).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);

    let events = pestilence_hit(&mut runner, source);
    assert_eq!(prevented(&events), 0);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, target: TargetRef::Player(P0), amount: 1, .. }
            if *source_id == source
    )));
    assert_eq!(lives(&runner), [19, 19, 19]);
}

// ---------------------------------------------------------------------------
// One prevented instance, and sources that have left
// ---------------------------------------------------------------------------

/// CR 615.5 + CR 615.8: one instance hitting P0 and two creatures is prevented once, so
/// its additional effect happens once.
#[test]
fn shadowbane_gains_life_once_for_one_instance() {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let pridemate = scenario
        .add_creature_from_oracle(P0, "Ajani's Pridemate", 2, 2, AJANIS_PRIDEMATE)
        .id();
    creature(&mut scenario, P0, "Bear", ManaColor::Green);
    let source = pestilence(&mut scenario);
    let mut runner = scenario.build();
    cast_untargeted(&mut runner, shadowbane, source);

    give_priority(&mut runner, P1);
    let unit = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
    assert!(runner.state_mut().add_mana_to_pool(P1, unit).is_some());
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    // The ability resolves and the Pridemate trigger takes its place on the stack.
    let events = pass_all(&mut runner);
    assert_eq!(prevented(&events), 3);
    let gains: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *amount > 0 => Some((*player_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(gains, [(P0, 3)]);

    // One Pridemate trigger.
    assert_eq!(runner.state().stack.len(), 1);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    let counters = runner.state().objects[&pridemate]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied();
    assert_eq!(counters, Some(1));
    assert_eq!(lives(&runner), [23, 19, 19]);
}

/// `controller` sacrifices Bloodfire Colossus to damage each creature and each player.
fn colossus_sweeps(
    runner: &mut GameRunner,
    controller: PlayerId,
    colossus: ObjectId,
) -> Vec<GameEvent> {
    give_priority(runner, controller);
    let unit = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
    assert!(runner
        .state_mut()
        .add_mana_to_pool(controller, unit)
        .is_some());
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: colossus,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert_eq!(zone_of(runner, colossus), Zone::Graveyard);
    let events = resolve_top(runner);
    assert_quiet(runner);
    events
}

fn bloodfire_colossus(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P1, "Bloodfire Colossus", 6, 6, BLOODFIRE_COLOSSUS)
        .with_color(vec![ManaColor::Red])
        .id()
}

/// CR 608.2h: the aggregate rider of a sweep reads a chosen source that has left as it last
/// existed: "that source's controller" is P2, not the card's owner.
#[test]
fn deflecting_palm_hits_the_departed_sweepers_last_controller() {
    let mut scenario = board();
    let palm = instant(&mut scenario, P0, "Deflecting Palm", DEFLECTING_PALM);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P2, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    let colossus = bloodfire_colossus(&mut scenario);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P2);
    cast_on(&mut runner, P2, treason, colossus);
    cast_untargeted(&mut runner, palm, colossus);
    let events = colossus_sweeps(&mut runner, P2, colossus);
    assert_eq!(prevented(&events), 6);
    assert_eq!(lives(&runner), [20, 14, 8]);
}

/// CR 608.2h: the aggregate rider's color condition reads the departed sweeper's last color.
#[test]
fn shadowbane_reads_the_departed_sweepers_last_color() {
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let aphotic = instant(&mut scenario, P1, "Aphotic Wisps", APHOTIC_WISPS);
    let colossus = bloodfire_colossus(&mut scenario);
    let mut runner = scenario.build();
    cast_on(&mut runner, P1, aphotic, colossus);
    cast_untargeted(&mut runner, shadowbane, colossus);
    let events = colossus_sweeps(&mut runner, P1, colossus);
    assert_eq!(prevented(&events), 6);
    assert_eq!(lives(&runner), [26, 14, 14]);

    // CR 400.7c + CR 609.7a: the chosen source was the Colossus spell; the permanent it
    // became is read the same way.
    let mut scenario = board();
    let shadowbane = instant(&mut scenario, P0, "Shadowbane", SHADOWBANE);
    let aphotic = instant(&mut scenario, P1, "Aphotic Wisps", APHOTIC_WISPS);
    let colossus = scenario
        .add_creature_to_hand_from_oracle(P1, "Bloodfire Colossus", 6, 6, BLOODFIRE_COLOSSUS)
        .with_mana_cost(ManaCost::zero())
        .with_color(vec![ManaColor::Red])
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    runner.cast(colossus).commit();
    give_priority(&mut runner, P0);
    runner.cast(shadowbane).commit();
    resolve_top(&mut runner);
    choose_source(&mut runner, colossus);
    let spell_incarnation = runner.state().objects[&colossus].incarnation;
    assert_eq!(zone_of(&runner, colossus), Zone::Stack);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, colossus), Zone::Battlefield);
    assert_ne!(
        runner.state().objects[&colossus].incarnation,
        spell_incarnation
    );

    cast_on(&mut runner, P1, aphotic, colossus);
    let events = colossus_sweeps(&mut runner, P1, colossus);
    assert_eq!(prevented(&events), 6);
    assert_eq!(lives(&runner), [26, 14, 14]);
}

/// CR 615.5: Honorable Passage's damage is itself prevented by P1's Comeuppance, whose
/// additional effect then happens too, both after the combat damage that started it.
#[test]
fn passage_rider_damage_can_be_prevented_in_turn() {
    let mut scenario = board();
    let passage = instant(&mut scenario, P0, "Honorable Passage", HONORABLE_PASSAGE);
    let comeuppance = instant(&mut scenario, P1, "Comeuppance", COMEUPPANCE);
    let attacker = creature(&mut scenario, P1, "Attacker", ManaColor::Red);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    runner.cast(comeuppance).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);
    cast_passage(&mut runner, passage, attacker);

    let events = attack(&mut runner, attacker, P0);
    let prevented_from: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { target, amount, .. } => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        prevented_from,
        [(TargetRef::Player(P0), 3), (TargetRef::Player(P1), 3)]
    );
    assert_eq!(lives(&runner), [17, 20, 20]);
}

/// CR 608.2h: when no record of the dealing incarnation survives, the rider reads the
/// current card. Searing Blood dealt the 3 damage as a spell that left the stack in an
/// earlier step.
#[test]
fn comeuppance_reads_the_current_card_when_no_record_survives() {
    let mut scenario = board();
    let comeuppance = instant(&mut scenario, P0, "Comeuppance", COMEUPPANCE);
    let blood = instant(&mut scenario, P1, "Searing Blood", SEARING_BLOOD);
    let bolt = instant(&mut scenario, P1, "Lightning Bolt", LIGHTNING_BOLT);
    let bear = creature(&mut scenario, P0, "Bear", ManaColor::Green);
    let mut runner = scenario.build();
    cast_on(&mut runner, P1, blood, bear);
    assert_eq!(damage_on(&runner, bear), 2);
    give_priority(&mut runner, P0);
    runner.cast(comeuppance).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);

    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("declare no attackers");
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    give_priority(&mut runner, P1);
    runner.cast(bolt).target_object(bear).commit();
    let _ = pass_all(&mut runner);
    assert_eq!(zone_of(&runner, bear), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    let events = resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(prevented(&events), 3);
    assert_eq!(lives(&runner), [20, 17, 20]);
}
