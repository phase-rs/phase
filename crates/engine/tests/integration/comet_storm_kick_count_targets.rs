//! phase-rs/phase#6758 (Comet Storm): a kick count that sizes the target list is
//! announced before the targets (CR 601.2b + CR 601.2c), every chosen target is
//! affected, and each cost is offered and charged once.
//!
//! Three players, the real cast pipeline, verbatim printed text. The kicker is
//! set with `with_additional_cost`, as in the Batroc tests.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityCost, AdditionalCost, AdditionalCostRepeatability, ChosenAttribute, Effect,
    KickerVariant, MultiTargetSpec, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const COMET: &str = "Multikicker {1} (You may pay an additional {1} any number of times as you cast this spell.)\nChoose any target, then choose another target for each time this spell was kicked. Comet Storm deals X damage to each of them.";
const TAJURU: &str = "Multikicker {1} (You may pay an additional {1} any number of times as you cast this spell.)\nChoose target creature, then choose another target creature for each time this spell was kicked. Put X +1/+1 counters on each of them.";
const FIRESTORM: &str = "Kicker {1}{W} and/or {1}{U} (You may pay an additional {1}{W} and/or {1}{U} as you cast this spell.)\nChoose up to X creatures and/or planeswalkers you control, where X is the number of times this spell was kicked. Those permanents phase out.\nTemporal Firestorm deals 5 damage to each creature and each planeswalker.";
const PRISONERS: &str = "Each opponent secretly chooses silence or snitch, then the choices are revealed. If each opponent chose silence, Prisoner's Dilemma deals 4 damage to each of them. If each opponent chose snitch, Prisoner's Dilemma deals 8 damage to each of them. Otherwise, Prisoner's Dilemma deals 12 damage to each opponent who chose silence.\nFlashback {5}{R}{R}";
const TERROR: &str = "Flying\nSpells your opponents cast that target this creature cost an additional 3 life to cast.\nWhenever another creature you control enters, this creature deals damage equal to that creature's power to any target.";
const ANHELO: &str = "Deathtouch\nThe first instant or sorcery spell you cast each turn has casualty 2. (As you cast that spell, you may sacrifice a creature with power 2 or greater. When you do, copy the spell and you may choose new targets for the copy.)";
const DJINN: &str = "({U/R} can be paid with either {U} or {R}.)\nFlying\nEach instant and sorcery spell you cast has replicate. The replicate cost is equal to its mana cost. (When you cast it, copy it for each time you paid its replicate cost. You may choose new targets for the copies.)";
const THIRST: &str = "Kicker {2}{B} (You may pay an additional {2}{B} as you cast this spell.)\nDestroy target creature or planeswalker with mana value 2 or less. If this spell was kicked, instead destroy target creature or planeswalker.";
const SHIVAN_FIRE: &str = "Kicker {4} (You may pay an additional {4} as you cast this spell.)\nShivan Fire deals 2 damage to target creature. If this spell was kicked, it deals 4 damage instead.";
const GECKO: &str = "The first kicked spell you cast each turn costs {1} less to cast.\nWhenever you cast a kicked spell, put a +1/+1 counter on this creature.";
const BLAST: &str = "Choose any target. Draw three cards, then discard a card. Blast of Genius deals damage equal to the discarded card's mana value to that permanent or player.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const MURDER: &str = "Destroy target creature.";

fn mana(generic: u32, shards: Vec<ManaCostShard>) -> ManaCost {
    ManaCost::Cost { generic, shards }
}

fn scenario() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 6758);
    s.at_phase(Phase::PreCombatMain);
    s
}

fn fund(r: &mut GameRunner, letters: &str) {
    for letter in letters.chars() {
        let color = match letter {
            'W' => ManaType::White,
            'U' => ManaType::Blue,
            'B' => ManaType::Black,
            'R' => ManaType::Red,
            'G' => ManaType::Green,
            'C' => ManaType::Colorless,
            other => panic!("no mana letter {other}"),
        };
        let unit = ManaUnit::new(color, ObjectId(9_999), false, vec![]);
        let _ = r.state_mut().add_mana_to_pool(P0, unit);
    }
}

fn pool_size(r: &GameRunner) -> usize {
    r.state().players[0].mana_pool.units().count()
}

fn kicker(costs: Vec<ManaCost>, repeatability: AdditionalCostRepeatability) -> AdditionalCost {
    AdditionalCost::Kicker {
        costs: costs
            .into_iter()
            .map(|cost| AbilityCost::Mana { cost })
            .collect(),
        repeatability,
    }
}

fn multikick() -> AdditionalCost {
    kicker(
        vec![mana(1, vec![])],
        AdditionalCostRepeatability::Repeatable,
    )
}

fn spell(
    s: &mut GameScenario,
    name: &str,
    text: &str,
    cost: ManaCost,
    additional: Option<AdditionalCost>,
) -> ObjectId {
    let mut card = s.add_spell_to_hand_from_oracle(P0, name, true, text);
    card.with_mana_cost(cost);
    if let Some(additional) = additional {
        card.with_additional_cost(additional);
    }
    card.id()
}

fn comet(s: &mut GameScenario) -> ObjectId {
    let cost = mana(
        0,
        vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
    );
    spell(s, "Comet Storm", COMET, cost, Some(multikick()))
}

fn tajuru(s: &mut GameScenario) -> ObjectId {
    let cost = mana(
        0,
        vec![ManaCostShard::X, ManaCostShard::Green, ManaCostShard::Green],
    );
    spell(s, "Strength of the Tajuru", TAJURU, cost, Some(multikick()))
}

fn thirst(s: &mut GameScenario) -> ObjectId {
    let cost = mana(0, vec![ManaCostShard::Black]);
    let extra = kicker(
        vec![mana(2, vec![ManaCostShard::Black])],
        AdditionalCostRepeatability::Once,
    );
    spell(s, "Bloodchief's Thirst", THIRST, cost, Some(extra))
}

fn creature(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_vanilla(player, 1, 10)
}

fn permanent(r: &mut GameRunner, player: PlayerId, name: &str, core_type: CoreType) -> ObjectId {
    let state = r.state_mut();
    let card_id = CardId(9_000);
    let id = create_object(state, card_id, player, name.to_string(), Zone::Battlefield);
    let object = state.objects.get_mut(&id).unwrap();
    object.card_types.core_types.push(core_type);
    object.base_card_types = object.card_types.clone();
    id
}

/// A Siege controlled by P1 and protected by P2, an opponent (CR 310.12a), with defense 10.
fn battle(r: &mut GameRunner) -> ObjectId {
    let id = permanent(r, P1, "Invasion of Gobakhan", CoreType::Battle);
    let object = r.state_mut().objects.get_mut(&id).unwrap();
    object.card_types.subtypes = vec!["Siege".to_string()];
    object.base_card_types = object.card_types.clone();
    object.set_defense(Some(10));
    object.base_defense = Some(10);
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Defense, 10);
    object.chosen_attributes.push(ChosenAttribute::Player(P2));
    id
}

#[derive(Default)]
struct Script {
    pays: Vec<bool>,
    targets: Vec<TargetRef>,
    x: u32,
    sacrifice: Option<ObjectId>,
}

/// The announcement prompts in order, and each target slot's legal targets.
#[derive(Default)]
struct Prompts {
    log: Vec<&'static str>,
    slots: Vec<Vec<TargetRef>>,
}

impl Prompts {
    /// The kicker, optional-cost and target prompts, without sacrifice and X.
    fn declarations(&self) -> Vec<&'static str> {
        self.log
            .iter()
            .copied()
            .filter(|entry| !matches!(*entry, "sacrifice" | "x"))
            .collect()
    }
}

fn assert_priority(r: &GameRunner) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "priority belongs to P0, got {:?}",
        r.state().waiting_for
    );
}

fn start(r: &mut GameRunner, card: ObjectId) {
    let card_id = r.state().objects[&card].card_id;
    r.act(GameAction::CastSpell {
        object_id: card,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("the cast is accepted");
}

fn act(r: &mut GameRunner, action: GameAction) {
    r.act(action).expect("the action is accepted");
}

/// Casts `card`, answering every announcement prompt from `script`, until P0
/// has priority again.
fn cast(r: &mut GameRunner, card: ObjectId, script: Script) -> Prompts {
    start(r, card);
    let mut prompts = Prompts::default();
    let mut pays = script.pays.into_iter();
    for _ in 0..32 {
        let action = match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                assert_priority(r);
                assert_eq!(pays.next(), None, "an expected cost prompt was not shown");
                return prompts;
            }
            WaitingFor::OptionalCostChoice { cost, .. } => {
                prompts
                    .log
                    .push(if matches!(cost, AdditionalCost::Kicker { .. }) {
                        "kicker"
                    } else {
                        "optional"
                    });
                let pay = pays.next().expect("an unscripted cost prompt");
                GameAction::DecideOptionalCost {
                    index: usize::from(!pay),
                }
            }
            WaitingFor::PayCost { .. } => {
                prompts.log.push("sacrifice");
                GameAction::SelectCards {
                    cards: vec![script.sacrifice.expect("an unscripted sacrifice")],
                }
            }
            WaitingFor::TargetSelection { target_slots, .. } => {
                prompts.log.push("targets");
                prompts.slots = target_slots
                    .iter()
                    .map(|slot| slot.legal_targets.clone())
                    .collect();
                GameAction::SelectTargets {
                    targets: script.targets.clone(),
                }
            }
            WaitingFor::ChooseXValue { .. } => {
                prompts.log.push("x");
                GameAction::ChooseX { value: script.x }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        act(r, action);
    }
    panic!("the cast did not finish");
}

/// Resolves until the stack holds `left` entries; returns each action's events.
fn resolve_to(r: &mut GameRunner, left: usize, discard: Option<ObjectId>) -> Vec<Vec<GameEvent>> {
    let mut batches = Vec::new();
    for _ in 0..64 {
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } if r.state().stack.len() <= left => {
                assert_priority(r);
                return batches;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            WaitingFor::DiscardChoice { .. } => GameAction::SelectCards {
                cards: vec![discard.expect("an unscripted discard")],
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        batches.push(r.act(action).expect("the action is accepted").events);
    }
    panic!("the stack did not resolve");
}

fn resolve(r: &mut GameRunner) -> Vec<Vec<GameEvent>> {
    resolve_to(r, 0, None)
}

fn damage(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].damage_marked(Reader::Outside)
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn object(id: ObjectId) -> TargetRef {
    TargetRef::Object(id)
}

fn player(id: PlayerId) -> TargetRef {
    TargetRef::Player(id)
}

#[test]
fn comet_storm_kicked_twice_damages_three_targets_in_one_event() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let victim = creature(&mut s, P1);
    let bystander = creature(&mut s, P1);
    let walker = s
        .add_creature(P0, "Jace Beleren", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 10)
        .id();
    let mut r = s.build();
    fund(&mut r, "RRCCCCCC");

    let prompts = cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, true, false],
            targets: vec![object(victim), player(P2), object(walker)],
            x: 4,
            ..Script::default()
        },
    );
    assert_eq!(
        prompts.declarations(),
        ["kicker", "kicker", "kicker", "targets"]
    );
    assert_eq!(prompts.slots.len(), 3);
    assert_eq!(pool_size(&r), 0, "{{6}}{{R}}{{R}} is paid");

    let batches = resolve(&mut r);
    assert_eq!(damage(&r, victim), 4);
    assert_eq!(r.life(P2), 16);
    assert_eq!(r.state().objects[&walker].loyalty(Reader::Outside), Some(6));
    assert_eq!(damage(&r, bystander), 0);
    assert_eq!(r.life(P1), 20);
    let damage_counts: Vec<usize> = batches
        .iter()
        .map(|events| {
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
                .count()
        })
        .filter(|&count| count > 0)
        .collect();
    assert_eq!(damage_counts, [3], "one damage event");
}

#[test]
fn the_same_target_cannot_be_chosen_twice() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let mut r = s.build();
    fund(&mut r, "RRCC");
    start(&mut r, storm);
    act(&mut r, GameAction::DecideOptionalCost { index: 0 });
    act(&mut r, GameAction::DecideOptionalCost { index: 1 });
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    assert!(r
        .act(GameAction::SelectTargets {
            targets: vec![player(P1), player(P1)],
        })
        .is_err());
}

#[test]
fn unkicked_comet_storm_has_one_target() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let mut r = s.build();
    fund(&mut r, "RRCCC");
    let prompts = cast(
        &mut r,
        storm,
        Script {
            pays: vec![false],
            targets: vec![player(P1)],
            x: 3,
            ..Script::default()
        },
    );
    assert_eq!(prompts.declarations(), ["kicker", "targets"]);
    assert_eq!(prompts.slots.len(), 1);
    resolve(&mut r);
    assert_eq!(r.life(P1), 17);
}

/// CR 115.4: creature, player, planeswalker or battle, and nothing else.
#[test]
fn every_comet_slot_uses_the_any_target_domain() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let mut r = s.build();
    let siege = battle(&mut r);
    let land = permanent(&mut r, P1, "Island", CoreType::Land);
    let artifact = permanent(&mut r, P1, "Sol Ring", CoreType::Artifact);
    fund(&mut r, "RRCCC");

    let prompts = cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, false],
            targets: vec![object(siege), player(P2)],
            x: 2,
            ..Script::default()
        },
    );
    assert_eq!(prompts.slots.len(), 2);
    for slot in &prompts.slots {
        assert!(slot.contains(&object(siege)) && slot.contains(&player(P2)));
        assert!(!slot.contains(&object(land)));
        assert!(!slot.contains(&object(artifact)));
    }
    resolve(&mut r);
    assert_eq!(r.state().objects[&siege].defense(Reader::Outside), Some(8));
    assert_eq!(r.life(P2), 18);
}

/// Casts Strength of the Tajuru on `creatures` creatures with `letters` floating.
fn tajuru_prompts(creatures: usize, letters: &str, pays: Vec<bool>, x: u32) {
    let mut s = scenario();
    let card = tajuru(&mut s);
    let ids: Vec<ObjectId> = (0..creatures).map(|_| creature(&mut s, P0)).collect();
    let mut r = s.build();
    fund(&mut r, letters);
    let kicks = pays.iter().filter(|&&pay| pay).count();
    let offers = pays.len();
    let prompts = cast(
        &mut r,
        card,
        Script {
            pays,
            targets: ids.iter().take(kicks + 1).map(|&id| object(id)).collect(),
            x,
            ..Script::default()
        },
    );
    let mut expected = vec!["kicker"; offers];
    if creatures > 1 {
        expected.push("targets");
        assert_eq!(prompts.slots.len(), kicks + 1);
    }
    assert_eq!(prompts.declarations(), expected);
    assert_eq!(zone(&r, card), Zone::Stack);
}

#[test]
fn a_kick_without_enough_legal_targets_is_not_offered() {
    tajuru_prompts(2, "GGCCCCCC", vec![true], 1);
    tajuru_prompts(3, "GGCCCCCC", vec![true, true], 1);
    tajuru_prompts(1, "GGC", vec![], 1);
}

#[test]
fn a_kick_without_mana_for_it_and_the_earlier_ones_is_not_offered() {
    tajuru_prompts(4, "GGC", vec![true], 0);
    tajuru_prompts(4, "GGCC", vec![true, true], 0);
}

#[test]
fn the_kick_count_is_this_spells_own() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let decoy = creature(&mut s, P1);
    let mut r = s.build();
    r.state_mut().objects.get_mut(&decoy).unwrap().kickers_paid = vec![KickerVariant::First; 3];
    fund(&mut r, "RRCCC");
    let prompts = cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, true, false],
            targets: vec![player(P0), player(P1), player(P2)],
            x: 1,
            ..Script::default()
        },
    );
    assert_eq!(prompts.slots.len(), 3);
}

/// CR 608.2b: `destroyed` of the three targets leave before resolution.
fn comet_with_departed_targets(destroyed: usize) {
    let mut s = scenario();
    let storm = comet(&mut s);
    let victims: Vec<ObjectId> = (0..3).map(|_| creature(&mut s, P1)).collect();
    let murders: Vec<ObjectId> = (0..destroyed)
        .map(|_| spell(&mut s, "Murder", MURDER, ManaCost::generic(0), None))
        .collect();
    let mut r = s.build();
    fund(&mut r, "RRCCCCC");
    cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, true, false],
            targets: victims.iter().map(|&id| object(id)).collect(),
            x: 3,
            ..Script::default()
        },
    );
    for (&murder, &victim) in murders.iter().zip(&victims) {
        cast(
            &mut r,
            murder,
            Script {
                targets: vec![object(victim)],
                ..Script::default()
            },
        );
        resolve_to(&mut r, 1, None);
        assert_eq!(zone(&r, victim), Zone::Graveyard);
    }
    let batches = resolve(&mut r);
    let dealt = batches
        .iter()
        .flatten()
        .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
        .count();
    assert_eq!(dealt, 3 - destroyed);
    for &survivor in &victims[destroyed..] {
        assert_eq!(damage(&r, survivor), 3);
    }
}

#[test]
fn remaining_targets_take_full_damage() {
    comet_with_departed_targets(1);
    comet_with_departed_targets(3);
}

#[test]
fn tajuru_puts_x_counters_on_each_of_three_creatures() {
    let mut s = scenario();
    let card = tajuru(&mut s);
    let ids: Vec<ObjectId> = (0..4).map(|_| creature(&mut s, P0)).collect();
    let mut r = s.build();
    fund(&mut r, "GGCCCCCC");
    let prompts = cast(
        &mut r,
        card,
        Script {
            pays: vec![true, true, false],
            targets: ids[..3].iter().map(|&id| object(id)).collect(),
            x: 4,
            ..Script::default()
        },
    );
    assert_eq!(prompts.slots.len(), 3);
    assert!(prompts
        .slots
        .iter()
        .flatten()
        .all(|target| matches!(target, TargetRef::Object(_))));
    assert_eq!(pool_size(&r), 0, "{{6}}{{G}}{{G}} is paid");
    resolve(&mut r);
    let counters = |id: ObjectId| {
        r.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    for &id in &ids[..3] {
        assert_eq!(counters(id), 4);
    }
    assert_eq!(counters(ids[3]), 0);
}

/// CR 707.10: the copy keeps the kicks and the targets.
#[test]
fn a_copied_comet_storm_damages_both_targets_twice() {
    let mut s = scenario();
    let storm = comet(&mut s);
    let twincast = spell(&mut s, "Twincast", TWINCAST, ManaCost::generic(0), None);
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "RRCCC");
    cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, false],
            targets: vec![object(victim), player(P2)],
            x: 2,
            ..Script::default()
        },
    );
    cast(&mut r, twincast, Script::default());
    // Twincast resolves, then its copy.
    resolve_to(&mut r, 1, None);
    assert_eq!((damage(&r, victim), r.life(P2)), (2, 18));
    resolve(&mut r);
    assert_eq!((damage(&r, victim), r.life(P2)), (4, 16));
}

/// Temporal Firestorm with `kicks` accepted; returns the two P0 creatures' phase
/// and damage after resolution.
fn firestorm(letters: &str, pays: Vec<bool>, choose: bool) -> [(bool, u32); 2] {
    let mut s = scenario();
    let extra = kicker(
        vec![
            mana(1, vec![ManaCostShard::White]),
            mana(1, vec![ManaCostShard::Blue]),
        ],
        AdditionalCostRepeatability::Once,
    );
    let cost = mana(3, vec![ManaCostShard::Red, ManaCostShard::Red]);
    let card = spell(&mut s, "Temporal Firestorm", FIRESTORM, cost, Some(extra));
    let ids = [creature(&mut s, P0), creature(&mut s, P0)];
    let mut r = s.build();
    fund(&mut r, letters);
    let kicks = pays.iter().filter(|&&pay| pay).count();
    let prompts = cast(
        &mut r,
        card,
        Script {
            pays,
            targets: if choose { vec![object(ids[0])] } else { vec![] },
            ..Script::default()
        },
    );
    assert_eq!(prompts.slots.len(), kicks, "up to one choice per kick");
    resolve(&mut r);
    ids.map(|id| {
        (
            r.state().objects[&id].phase_status.is_phased_out(),
            damage(&r, id),
        )
    })
}

#[test]
fn temporal_firestorm_chooses_up_to_the_kick_count() {
    // Mana for one kicker: the second is not offered.
    assert_eq!(
        firestorm("RRCCCWCU", vec![true], true),
        [(true, 0), (false, 5)]
    );
    assert_eq!(
        firestorm("RRCCCWCUC", vec![true, true], true),
        [(true, 0), (false, 5)]
    );
    assert_eq!(
        firestorm("RRCCCWCU", vec![true], false),
        [(false, 5), (false, 5)]
    );
    assert_eq!(
        firestorm("RRCCCWCUC", vec![false, false], false),
        [(false, 5), (false, 5)]
    );
}

/// Casts Comet Storm (`Some(kicks)`) or a kicked Bloodchief's Thirst (`None`)
/// at P1's Terror of the Peaks or at another creature; returns P0's life loss.
fn at_terror(comet_kicks: Option<usize>, at_terror: bool) -> i32 {
    let mut s = scenario();
    let terror = s
        .add_creature(P1, "Terror of the Peaks", 5, 4)
        .from_oracle_text(TERROR)
        .id();
    let other = creature(&mut s, P1);
    let card = match comet_kicks {
        Some(_) => comet(&mut s),
        None => thirst(&mut s),
    };
    let mut r = s.build();
    let target = object(if at_terror { terror } else { other });
    let (pays, targets) = match comet_kicks {
        Some(kicks) => {
            fund(&mut r, if kicks == 0 { "RRC" } else { "RRCCC" });
            let mut pays = vec![true; kicks];
            pays.push(false);
            let mut targets = vec![target];
            targets.extend([player(P1), player(P2)].into_iter().take(kicks));
            (pays, targets)
        }
        None => {
            fund(&mut r, "BBCC");
            (vec![true], vec![target])
        }
    };
    cast(
        &mut r,
        card,
        Script {
            pays,
            targets,
            x: 1,
            ..Script::default()
        },
    );
    let lost = 20 - r.life(P0);
    if comet_kicks.is_none() {
        resolve(&mut r);
        assert_eq!(
            zone(&r, if at_terror { terror } else { other }),
            Zone::Graveyard
        );
    }
    lost
}

#[test]
fn an_imposed_life_cost_is_paid_once() {
    assert_eq!(at_terror(Some(2), true), 3);
    assert_eq!(at_terror(Some(0), true), 3);
    assert_eq!(at_terror(None, true), 3);
    assert_eq!(at_terror(None, false), 0);
}

#[test]
fn an_unpayable_imposed_cost_reverses_a_kicked_cast() {
    let mut s = scenario();
    s.with_life(P0, 2);
    let terror = s
        .add_creature(P1, "Terror of the Peaks", 5, 4)
        .from_oracle_text(TERROR)
        .id();
    creature(&mut s, P1);
    let card = thirst(&mut s);
    let mut r = s.build();
    fund(&mut r, "BBCC");
    cast(
        &mut r,
        card,
        Script {
            pays: vec![true],
            targets: vec![object(terror)],
            ..Script::default()
        },
    );
    assert_eq!(zone(&r, card), Zone::Hand);
    assert!(r.state().stack.is_empty());
    assert!(r.state().objects[&card].kickers_paid.is_empty());
    assert_eq!((pool_size(&r), r.life(P0)), (4, 2));
}

fn anhelo(s: &mut GameScenario) -> ObjectId {
    s.add_creature(P0, "Anhelo, the Painter", 1, 3)
        .as_legendary()
        .from_oracle_text(ANHELO);
    s.add_vanilla(P0, 2, 2)
}

#[test]
fn casualty_and_kicker_are_each_declared_before_targets() {
    let mut s = scenario();
    let fodder = anhelo(&mut s);
    let storm = comet(&mut s);
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "RRCCC");
    let prompts = cast(
        &mut r,
        storm,
        Script {
            pays: vec![true, true, false],
            targets: vec![object(victim), player(P2)],
            x: 2,
            sacrifice: Some(fodder),
        },
    );
    assert_eq!(
        prompts.declarations(),
        ["optional", "kicker", "kicker", "targets"]
    );
    assert_eq!(prompts.slots.len(), 2);
    assert_eq!(zone(&r, fodder), Zone::Graveyard);
    resolve(&mut r);
    assert_eq!((damage(&r, victim), r.life(P2)), (4, 16));
}

#[test]
fn replicate_and_kicker_are_each_declared_once() {
    let mut s = scenario();
    s.add_creature(P0, "Djinn Illuminatus", 3, 5)
        .from_oracle_text(DJINN);
    let card = thirst(&mut s);
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "BBBCC");
    let prompts = cast(
        &mut r,
        card,
        Script {
            pays: vec![true, false, true],
            targets: vec![object(victim)],
            ..Script::default()
        },
    );
    assert_eq!(
        prompts.declarations(),
        ["optional", "optional", "kicker", "targets"]
    );
    assert_eq!(pool_size(&r), 0, "{{B}} + {{2}}{{B}} + {{B}} is paid");
    resolve(&mut r);
    assert_eq!(zone(&r, victim), Zone::Graveyard);
}

/// CR 702.33e: a paid casualty is not a kick.
fn thirst_with_casualty(kick: bool) {
    let mut s = scenario();
    let fodder = anhelo(&mut s);
    let card = thirst(&mut s);
    let small = creature(&mut s, P1);
    creature(&mut s, P1);
    let big = s
        .add_creature(P1, "Big", 5, 5)
        .with_mana_cost(ManaCost::generic(5))
        .id();
    let mut r = s.build();
    fund(&mut r, "BBCC");
    let chosen = if kick { big } else { small };
    let prompts = cast(
        &mut r,
        card,
        Script {
            pays: vec![true, kick],
            targets: vec![object(chosen)],
            sacrifice: Some(fodder),
            ..Script::default()
        },
    );
    assert_eq!(prompts.declarations(), ["optional", "kicker", "targets"]);
    assert_eq!(prompts.slots[0].contains(&object(big)), kick);
    assert_eq!(zone(&r, fodder), Zone::Graveyard);
    resolve(&mut r);
    assert_eq!(zone(&r, chosen), Zone::Graveyard);
}

#[test]
fn a_paid_casualty_does_not_act_as_a_kick() {
    thirst_with_casualty(false);
    thirst_with_casualty(true);
}

#[test]
fn shivan_fire_with_casualty_and_no_kick_deals_two() {
    let mut s = scenario();
    let fodder = anhelo(&mut s);
    let extra = kicker(vec![mana(4, vec![])], AdditionalCostRepeatability::Once);
    let cost = mana(0, vec![ManaCostShard::Red]);
    let card = spell(&mut s, "Shivan Fire", SHIVAN_FIRE, cost, Some(extra));
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "RCCCC");
    cast(
        &mut r,
        card,
        Script {
            pays: vec![true, false],
            targets: vec![object(victim)],
            sacrifice: Some(fodder),
            ..Script::default()
        },
    );
    resolve(&mut r);
    assert_eq!(
        damage(&r, victim),
        4,
        "two damage from the copy and two more"
    );
}

/// CR 733.1: cancelling restores the card, the mana and the kick declaration.
#[test]
fn cancelling_a_kicked_comet_storm_forgets_the_kick() {
    for at_second_prompt in [true, false] {
        let mut s = scenario();
        let storm = comet(&mut s);
        let mut r = s.build();
        fund(&mut r, "RRCCC");
        start(&mut r, storm);
        act(&mut r, GameAction::DecideOptionalCost { index: 0 });
        if !at_second_prompt {
            act(&mut r, GameAction::DecideOptionalCost { index: 1 });
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ));
        }
        act(&mut r, GameAction::CancelCast);
        assert_priority(&r);
        assert_eq!(zone(&r, storm), Zone::Hand);
        assert!(r.state().stack.is_empty());
        assert_eq!(pool_size(&r), 5);
        assert!(r.state().objects[&storm].kickers_paid.is_empty());

        let prompts = cast(
            &mut r,
            storm,
            Script {
                pays: vec![false],
                targets: vec![player(P1)],
                x: 1,
                ..Script::default()
            },
        );
        assert_eq!(prompts.slots.len(), 1);
    }
}

#[test]
fn cancelling_after_casualty_restores_the_sacrificed_creature() {
    let mut s = scenario();
    let fodder = anhelo(&mut s);
    let storm = comet(&mut s);
    let mut r = s.build();
    fund(&mut r, "RRCCC");
    start(&mut r, storm);
    act(&mut r, GameAction::DecideOptionalCost { index: 0 });
    if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
        act(
            &mut r,
            GameAction::SelectCards {
                cards: vec![fodder],
            },
        );
    }
    act(&mut r, GameAction::DecideOptionalCost { index: 0 });
    act(&mut r, GameAction::DecideOptionalCost { index: 1 });
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    act(&mut r, GameAction::CancelCast);
    assert_priority(&r);
    assert_eq!(zone(&r, fodder), Zone::Battlefield);
    assert_eq!(zone(&r, storm), Zone::Hand);
}

/// CR 601.2f: Vine Gecko reduces the total once, however many kicks.
#[test]
fn a_first_kicked_spell_reduction_applies_once() {
    let mut s = scenario();
    s.add_creature(P0, "Vine Gecko", 1, 1)
        .from_oracle_text(GECKO);
    let first = tajuru(&mut s);
    let second = tajuru(&mut s);
    let ids: Vec<ObjectId> = (0..3).map(|_| creature(&mut s, P0)).collect();
    let mut r = s.build();
    let script = |pays: Vec<bool>, x: u32| {
        let kicks = pays.iter().filter(|&&pay| pay).count();
        Script {
            pays,
            targets: ids.iter().take(kicks + 1).map(|&id| object(id)).collect(),
            x,
            ..Script::default()
        }
    };
    fund(&mut r, "GGCCC");
    cast(&mut r, first, script(vec![true, true, false], 2));
    assert_eq!(pool_size(&r), 0, "X=2 kicked twice costs five");
    resolve(&mut r);

    fund(&mut r, "GGC");
    cast(&mut r, second, script(vec![true], 0));
    assert_eq!(pool_size(&r), 0, "no reduction for the second kicked spell");
}

/// CR 115.4: "choose any target" is a creature, player, planeswalker or battle,
/// and "that permanent or player" is that same target.
#[test]
fn blast_of_genius_cannot_target_a_land_or_artifact() {
    let mut s = scenario();
    let cost = mana(4, vec![ManaCostShard::Blue, ManaCostShard::Red]);
    let blast = spell(&mut s, "Blast of Genius", BLAST, cost, None);
    // The discard: Murder, mana value 3.
    let murder_cost = mana(1, vec![ManaCostShard::Black, ManaCostShard::Black]);
    let discard = spell(&mut s, "Murder", MURDER, murder_cost, None);
    for n in 0..3 {
        s.add_card_to_library_top(P0, &format!("Library {n}"));
    }
    let victim = creature(&mut s, P1);
    let walker = s
        .add_creature(P1, "Jace Beleren", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 10)
        .id();
    let mut r = s.build();
    let siege = battle(&mut r);
    let land = permanent(&mut r, P1, "Island", CoreType::Land);
    let artifact = permanent(&mut r, P1, "Sol Ring", CoreType::Artifact);
    fund(&mut r, "URCCCC");
    let prompts = cast(
        &mut r,
        blast,
        Script {
            targets: vec![player(P1)],
            ..Script::default()
        },
    );
    assert_eq!(prompts.slots.len(), 1);
    let legal = &prompts.slots[0];
    for target in [object(victim), object(walker), object(siege), player(P1)] {
        assert!(legal.contains(&target), "{target:?}");
    }
    assert!(!legal.contains(&object(land)));
    assert!(!legal.contains(&object(artifact)));
    resolve_to(&mut r, 0, Some(discard));
    assert_eq!(r.life(P1), 17);
}

/// Blast of Genius in hand with a Murder to discard (mana value 3) and three
/// cards to draw.
fn blast_with_discard(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let cost = mana(4, vec![ManaCostShard::Blue, ManaCostShard::Red]);
    let blast = spell(s, "Blast of Genius", BLAST, cost, None);
    let murder_cost = mana(1, vec![ManaCostShard::Black, ManaCostShard::Black]);
    let discard = spell(s, "Murder", MURDER, murder_cost, None);
    for n in 0..3 {
        s.add_card_to_library_top(P0, &format!("Library {n}"));
    }
    (blast, discard)
}

#[test]
fn blast_of_genius_damages_the_chosen_creature_only() {
    let mut s = scenario();
    let (blast, discard) = blast_with_discard(&mut s);
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "URCCCC");
    cast(
        &mut r,
        blast,
        Script {
            targets: vec![object(victim)],
            ..Script::default()
        },
    );
    resolve_to(&mut r, 0, Some(discard));
    assert_eq!(damage(&r, victim), 3);
    assert_eq!(r.life(P1), 20);
}

/// CR 608.2b: with its only target gone, the spell does not resolve.
#[test]
fn blast_of_genius_with_a_departed_target_does_nothing() {
    let mut s = scenario();
    let (blast, discard) = blast_with_discard(&mut s);
    let murder = spell(&mut s, "Murder", MURDER, ManaCost::generic(0), None);
    let victim = creature(&mut s, P1);
    let mut r = s.build();
    fund(&mut r, "URCCCC");
    cast(
        &mut r,
        blast,
        Script {
            targets: vec![object(victim)],
            ..Script::default()
        },
    );
    cast(
        &mut r,
        murder,
        Script {
            targets: vec![object(victim)],
            ..Script::default()
        },
    );
    resolve_to(&mut r, 1, None);
    assert_eq!(zone(&r, victim), Zone::Graveyard);

    let batches = resolve(&mut r);
    assert_eq!(zone(&r, blast), Zone::Graveyard);
    assert_eq!(zone(&r, discard), Zone::Hand);
    assert_eq!(r.state().players[0].library.len(), 3);
    assert!(!batches
        .iter()
        .flatten()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
    assert_eq!(r.life(P1), 20);
}

/// CR 702.11b: an opponent's hexproof creature is not a legal target.
#[test]
fn blast_of_genius_cannot_target_a_hexproof_opposing_creature() {
    let mut s = scenario();
    let (blast, _) = blast_with_discard(&mut s);
    let open = creature(&mut s, P1);
    let hexproof = s.add_creature(P1, "Hexproof Bear", 2, 2).hexproof().id();
    let mut r = s.build();
    fund(&mut r, "URCCCC");
    let prompts = cast(
        &mut r,
        blast,
        Script {
            targets: vec![player(P1)],
            ..Script::default()
        },
    );
    assert!(prompts.slots[0].contains(&object(open)));
    assert!(!prompts.slots[0].contains(&object(hexproof)));
}

#[test]
fn counted_choices_parse_as_one_declaration() {
    for (name, text) in [("Comet Storm", COMET), ("Strength of the Tajuru", TAJURU)] {
        let parsed = parse_oracle_text(
            text,
            name,
            &["Multikicker".to_string()],
            &["Instant".to_string()],
            &[],
        );
        let root = parsed
            .abilities
            .iter()
            .find(|ability| matches!(*ability.effect, Effect::TargetOnly { .. }))
            .expect("a target declaration");
        assert_eq!(
            root.multi_target,
            Some(MultiTargetSpec::exact(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::KickerCount
                }),
                offset: 1,
            }))
        );
        if name == "Comet Storm" {
            assert_eq!(
                *root.effect,
                Effect::TargetOnly {
                    target: TargetFilter::Or {
                        filters: vec![
                            TargetFilter::Player,
                            TargetFilter::Typed(TypedFilter::any_target_permanent()),
                        ],
                    },
                }
            );
        }
        let payoff = root.sub_ability.as_deref().expect("the payoff");
        assert!(
            matches!(
                *payoff.effect,
                Effect::DealDamage {
                    target: TargetFilter::ParentTarget,
                    ..
                } | Effect::PutCounter {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "{:?}",
            payoff.effect
        );
        assert!(!format!("{:?}", parsed.parse_warnings).contains("TargetFallback"));
    }
}

/// "Them" names opponents here, not chosen targets, so the population stays.
#[test]
fn each_of_them_without_chosen_targets_stays_a_population() {
    let parsed = parse_oracle_text(
        PRISONERS,
        "Prisoner's Dilemma",
        &["Flashback".to_string()],
        &["Sorcery".to_string()],
        &[],
    );
    assert!(format!("{:?}", parsed.abilities).contains("DamageAll"));
}
