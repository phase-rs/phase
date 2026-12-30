//! CR 608.2c + CR 120.1 + CR 704.3 + CR 608.2b:
//! Anaphoric plural each-source retaliatory damage ("each of those creatures deals
//! damage equal to its power to ..."):
//! - Alpha Brawl (mass-damage `SelectionSnapshot` tracked-set antecedent)
//! - Living Inferno, Polukranos, World Eater, Ravenous Gigantotherium
//!   (multi-target divided-damage `ParentTarget` antecedent)
//! - Flamebreak (`CantBeRegenerated` regression guard on `TrackedSetPublicationMode::Normal`)

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

// Verbatim Oracle text from MTGJSON AtomicCards.json (5.3.0+20261201).
const ALPHA_BRAWL: &str = "Target creature an opponent controls deals damage equal to its power \
    to each other creature that player controls, then each of those creatures deals damage equal \
    to its power to that creature.";

const LIVING_INFERNO: &str = "{T}: This creature deals damage equal to its power divided as you \
    choose among any number of target creatures. Each of those creatures deals damage equal to \
    its power to this creature.";

const POLUKRANOS_WORLD_EATER: &str = "{X}{X}{G}: Monstrosity X. (If this creature isn't \
    monstrous, put X +1/+1 counters on it and it becomes monstrous.)\n\
    When Polukranos becomes monstrous, it deals X damage divided as you choose among any number \
    of target creatures your opponents control. Each of those creatures deals damage equal to its \
    power to Polukranos.";

const RAVENOUS_GIGANTOTHERIUM: &str = "Devour 3 (As this creature enters, you may sacrifice any \
    number of creatures. It enters with three times that many +1/+1 counters on it.)\n\
    When this creature enters, it deals X damage divided as you choose among up to X target \
    creatures, where X is its power. Each of those creatures deals damage equal to its power to \
    this creature.";

const FLAMEBREAK: &str = "Flamebreak deals 3 damage to each creature without flying and each \
    player. Creatures dealt damage this way can't be regenerated this turn.";

const ACOLYTES_REWARD: &str = "Prevent the next X damage that would be dealt to target creature \
    this turn, where X is your devotion to white. If damage is prevented this way, Acolyte's \
    Reward deals that much damage to any target. (Each {W} in the mana costs of permanents you \
    control counts toward your devotion to white.)";

const KHARN_THE_BETRAYER: &str = "Berzerker — Khârn the Betrayer attacks or blocks each combat \
    if able.\n\
    Sigil of Corruption — When you lose control of Khârn the Betrayer, draw two cards.\n\
    The Betrayer — If damage would be dealt to Khârn the Betrayer, prevent that damage and an \
    opponent of your choice gains control of it.";

const DRALNU_LICH_LORD: &str = "If damage would be dealt to Dralnu, sacrifice that many \
    permanents instead.\n\
    {T}: Target instant or sorcery card in your graveyard gains flashback until end of turn. \
    The flashback cost is equal to its mana cost. (You may cast that card from your graveyard \
    for its flashback cost. Then exile it.)";

const PHYTOHYDRA: &str = "If damage would be dealt to this creature, put that many +1/+1 counters \
    on it instead.";

const VIGOR: &str = "Trample\n\
    If damage would be dealt to another creature you control, prevent that damage. Put a +1/+1 \
    counter on that creature for each 1 damage prevented this way.\n\
    When Vigor is put into a graveyard from anywhere, shuffle it into its owner's library.";

const HARVEST_GWYLLION: &str = "Wither (This deals damage to creatures in the form of -1/-1 \
    counters.)";

const GIFTED_AETHERBORN: &str = "Deathtouch, lifelink";

const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";

const MURDER: &str = "Destroy target creature.";

const CUDGEL_TROLL: &str = "{G}: Regenerate this creature. (The next time this creature would be \
    destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)";

fn mana_units(n: usize, color: ManaType) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, Vec::new()))
        .collect()
}

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn add_white_devotion(scenario: &mut GameScenario, player: PlayerId, pips: usize) {
    for i in 0..pips {
        scenario
            .add_artifact_from_oracle(player, &format!("White Devotion Beacon {i}"), "")
            .with_mana_cost(cost(vec![ManaCostShard::White], 0));
    }
}

fn start_cast_with_targets(
    runner: &mut GameRunner,
    spell: ObjectId,
    targets: &[TargetRef],
) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&spell].card_id;
    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast spell")
        .events;
    let mut idx = 0usize;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        let target = targets.get(idx).cloned();
        idx += 1;
        events.extend(
            runner
                .act(GameAction::ChooseTarget { target })
                .expect("choose spell target")
                .events,
        );
    }
    assert_eq!(idx, targets.len(), "all spell targets should be consumed");
    events
}

fn damage_events_to(events: &[GameEvent], target: ObjectId) -> Vec<(ObjectId, u32)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(id),
                amount,
                ..
            } if *id == target => Some((*source_id, *amount)),
            _ => None,
        })
        .collect()
}

fn assert_settled(runner: &engine::game::scenario::GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "expected settled priority with empty stack, got waiting_for={:?}, stack_len={}",
        runner.state().waiting_for,
        runner.state().stack.len(),
    );
}

fn drain_priority(runner: &mut engine::game::scenario::GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            ref other => panic!("unexpected waiting_for while draining priority: {other:?}"),
        }
    }
    assert_settled(runner);
    events
}

// ===========================================================================
// VM-1: Alpha Brawl multi-creature retaliation & 0-power target Aegis Turtle
// ===========================================================================

#[test]
fn vm1_alpha_brawl_multi_creature_retaliates_even_after_lethal_clause_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P1, "P1 Brawler A", 3, 3).id();
    let b = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let d = scenario.add_creature(P0, "P0 Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_object(a).resolve();
    assert_settled(&runner);

    // Positive reach-guard for Clause 1: A dealt 3 to both B and C.
    assert_eq!(damage_events_to(outcome.events(), b), vec![(a, 3)]);
    assert_eq!(damage_events_to(outcome.events(), c), vec![(a, 3)]);

    // Clause 2 (CR 608.2c + CR 704.3): BOTH B (despite lethal damage) and C
    // deal damage equal to their power back to A using themselves as sources.
    let mut hits_on_a = damage_events_to(outcome.events(), a);
    hits_on_a.sort();
    let mut expected_hits = vec![(b, 2), (c, 4)];
    expected_hits.sort();
    assert_eq!(hits_on_a, expected_hits);

    // Negative: P0's creature D neither took nor dealt damage.
    assert!(damage_events_to(outcome.events(), d).is_empty());
    assert!(!outcome.events().iter().any(|e| matches!(
        e,
        GameEvent::DamageDealt { source_id, .. } if *source_id == d
    )));

    assert_eq!(outcome.zone_of(a), Zone::Graveyard);
    assert_eq!(outcome.zone_of(b), Zone::Graveyard);
    assert_eq!(outcome.zone_of(c), Zone::Battlefield);
    assert_eq!(outcome.zone_of(d), Zone::Battlefield);
}

#[test]
fn vm1_alpha_brawl_zero_power_aegis_turtle_still_retaliated_against() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let turtle = scenario.add_creature(P1, "Aegis Turtle", 0, 5).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_object(turtle).resolve();
    assert_settled(&runner);

    // Clause 1 dealt 0 damage (zero DamageDealt events to bears/baloth), yet
    // SelectionSnapshot snapshotted [bears, baloth] before Clause 1.
    assert!(damage_events_to(outcome.events(), bears).is_empty());
    assert!(damage_events_to(outcome.events(), baloth).is_empty());

    let mut hits_on_turtle = damage_events_to(outcome.events(), turtle);
    hits_on_turtle.sort();
    let mut expected = vec![(bears, 2), (baloth, 4)];
    expected.sort();
    assert_eq!(hits_on_turtle, expected);
    assert_eq!(outcome.zone_of(turtle), Zone::Graveyard);
    assert_eq!(outcome.zone_of(bears), Zone::Battlefield);
    assert_eq!(outcome.zone_of(baloth), Zone::Battlefield);
}

// ===========================================================================
// VM-2: Sequential wither power reduction (CR 120.3d + CR 608.2h)
// ===========================================================================

#[test]
fn vm2_alpha_brawl_wither_reduces_retaliating_power_before_clause_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut g = scenario.add_creature(P1, "Harvest Gwyllion", 2, 4);
    g.from_oracle_text_with_keywords(&["Wither"], HARVEST_GWYLLION);
    let gwyllion = g.id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_object(gwyllion).resolve();
    assert_settled(&runner);

    // Positive reach: Clause 1 placed two -1/-1 counters on Baloth (now 2/2)
    // and killed Grizzly Bears (now 0/0 -> graveyard after SBAs).
    assert_eq!(
        runner.state().objects[&baloth]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied()
            .unwrap_or(0),
        2
    );
    assert_eq!(outcome.zone_of(bears), Zone::Graveyard);

    // Clause 2 reads live post-wither power: Bears (0) deals nothing; Baloth (2,
    // NOT 4) deals 2 damage to Harvest Gwyllion (2/4), so Harvest Gwyllion survives.
    assert_eq!(
        damage_events_to(outcome.events(), gwyllion),
        vec![(baloth, 2)]
    );
    assert_eq!(outcome.zone_of(gwyllion), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&gwyllion].damage_marked(Reader::Outside),
        2
    );
}

// ===========================================================================
// VM-3: Per-source damage identity — deathtouch & lifelink (CR 120.1/120.3f)
// ===========================================================================

#[test]
fn vm3_alpha_brawl_deathtouch_and_lifelink_use_retaliating_creature_as_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let mut a = scenario.add_creature(P1, "Gifted Aetherborn", 2, 3);
    a.from_oracle_text_with_keywords(&["Deathtouch", "Lifelink"], GIFTED_AETHERBORN);
    let aetherborn = a.id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();
    let p0_life_before = runner.state().players[0].life;
    let p1_life_before = runner.state().players[1].life;

    let outcome = runner.cast(spell).target_object(baloth).resolve();
    assert_settled(&runner);

    // Clause 1: Baloth deals 4 lethal damage to Gifted Aetherborn.
    assert_eq!(
        damage_events_to(outcome.events(), aetherborn),
        vec![(baloth, 4)]
    );
    // Clause 2: Gifted Aetherborn is its OWN damage source (not `spell`), so
    // deathtouch kills 4/4 Baloth and lifelink gains P1 +2 life (not P0!).
    assert_eq!(
        damage_events_to(outcome.events(), baloth),
        vec![(aetherborn, 2)]
    );
    assert_eq!(outcome.zone_of(baloth), Zone::Graveyard);
    assert_eq!(outcome.zone_of(aetherborn), Zone::Graveyard);
    assert_eq!(runner.state().players[1].life - p1_life_before, 2);
    assert_eq!(runner.state().players[0].life - p0_life_before, 0);
}

// ===========================================================================
// VM-4: Prevention & redirection invariance (CR 608.2c + CR 615.5)
// ===========================================================================

#[test]
fn vm4_alpha_brawl_redirect_to_bystander_does_not_add_bystander_to_retaliators() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target_a = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let other_bear = scenario.add_creature(P1, "Other Grizzly Bears", 2, 2).id();
    let p0_bystander = scenario.add_creature(P0, "P0 Rumbling Baloth", 4, 4).id();
    add_white_devotion(&mut scenario, P0, 4);
    let acolyte = scenario
        .add_spell_to_hand_from_oracle(P0, "Acolyte's Reward", true, ACOLYTES_REWARD)
        .id();
    let brawl = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    start_cast_with_targets(
        &mut runner,
        acolyte,
        &[TargetRef::Object(bear), TargetRef::Object(p0_bystander)],
    );
    drain_priority(&mut runner);

    let outcome = runner.cast(brawl).target_object(target_a).resolve();
    assert_settled(&runner);

    // Positive reach: Acolyte's Reward redirected 4 damage to P0's bystander (killing it).
    assert_eq!(
        damage_events_to(outcome.events(), p0_bystander),
        vec![(acolyte, 4)]
    );
    // Negative: P0's bystander was NOT in Clause 1's SelectionSnapshot and deals 0 in Clause 2.
    assert!(!outcome.events().iter().any(|e| matches!(
        e,
        GameEvent::DamageDealt { source_id, .. } if *source_id == p0_bystander
    )));
    // Paired positive reach: BOTH Bear (whose damage was prevented) and Other Bear
    // still retaliate for 2 each, killing 4/4 target_a.
    let mut hits_on_a = damage_events_to(outcome.events(), target_a);
    hits_on_a.sort();
    let mut expected = vec![(bear, 2), (other_bear, 2)];
    expected.sort();
    assert_eq!(hits_on_a, expected);
    assert_eq!(outcome.zone_of(target_a), Zone::Graveyard);
}

// ===========================================================================
// VM-5: Mid-Clause-1 replacements & pause/resume (Caller + Stashed tails)
// ===========================================================================

#[test]
fn vm5_alpha_brawl_kharn_control_change_in_clause_one_still_retaliates() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Forest", "Mountain", "Island"]);
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let kharn = scenario
        .add_creature_from_oracle(P1, "Khârn the Betrayer", 5, 1, KHARN_THE_BETRAYER)
        .id();
    let brawl = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(brawl).target_object(baloth).resolve();
    assert_settled(&runner);

    // Positive reach: Khârn prevented Clause 1's 4 damage and changed controller to P0.
    assert_eq!(runner.state().objects[&kharn].controller, P0);
    assert_eq!(outcome.zone_of(kharn), Zone::Battlefield);

    // Clause 2: Khârn was in the pre-Clause-1 SelectionSnapshot, so it still deals
    // 5 damage to Baloth, killing Baloth.
    assert_eq!(damage_events_to(outcome.events(), baloth), vec![(kharn, 5)]);
    assert_eq!(outcome.zone_of(baloth), Zone::Graveyard);
}

/// Alpha Brawl from P0 at P1's `target_a` (2/2), with P1's Dralnu (3/3, pumped to
/// 6/6 by Giant Growth) and a 2/2 peer selected by Clause 1. Dralnu's replacement
/// has P1 sacrifice two of `[dralnu, peer, land1, land2]`, named by `sacrificed`.
/// Returns the damage dealt to `target_a` in Clause 2 as `[dralnu, peer]` amounts.
fn retaliation_after_dralnu_sacrifice(sacrificed: [usize; 2]) -> [Vec<u32>; 2] {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target_a = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_LICH_LORD)
        .id();
    let peer = scenario.add_creature(P1, "Peer Grizzly Bears", 2, 2).id();
    let land1 = scenario.add_land(P1, "Island").id();
    let land2 = scenario.add_land(P1, "Island").id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let brawl = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();
    start_cast_with_targets(&mut runner, growth, &[TargetRef::Object(dralnu)]);
    drain_priority(&mut runner);
    let permanents = [dralnu, peer, land1, land2];
    let sacrificed = sacrificed.map(|index| permanents[index]);
    let mut events = start_cast_with_targets(&mut runner, brawl, &[TargetRef::Object(target_a)]);

    // Pass priority until Alpha Brawl begins resolving and Dralnu pauses Clause 1.
    let mut saw_dralnu_prompt = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            WaitingFor::EffectZoneChoice {
                player,
                count,
                cards,
                ..
            } => {
                saw_dralnu_prompt = true;
                assert_eq!(
                    player, P1,
                    "Dralnu's controller chooses permanents to sacrifice"
                );
                assert_eq!(count, 2, "target_a has power 2 -> sacrifice 2 permanents");
                assert!(sacrificed.iter().all(|id| cards.contains(id)));
                events.extend(
                    runner
                        .act(GameAction::SelectCards {
                            cards: sacrificed.to_vec(),
                        })
                        .expect("sacrifice two permanents to Dralnu")
                        .events,
                );
                break;
            }
            other => panic!("unexpected waiting_for before Dralnu prompt: {other:?}"),
        }
    }
    assert!(
        saw_dralnu_prompt,
        "VM-5 reach-guard: Dralnu MUST pause Clause 1 with WaitingFor::EffectZoneChoice"
    );
    events.extend(drain_priority(&mut runner));

    // Positive reach: the chosen permanents were sacrificed to Dralnu's replacement.
    for id in sacrificed {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!(runner.state().objects[&target_a].zone, Zone::Graveyard);
    let hits = damage_events_to(&events, target_a);
    assert!(hits.iter().all(|(id, _)| [dralnu, peer].contains(id)));
    [dralnu, peer].map(|source| {
        hits.iter()
            .filter(|(id, _)| *id == source)
            .map(|(_, amount)| *amount)
            .collect()
    })
}

/// Clause 2 resumes across the `DamageTail::Caller` pause with its concrete
/// `TrackedSetId`: both selected creatures are still there and deal damage.
#[test]
fn vm5_alpha_brawl_dralnu_pause_preserves_selection_snapshot_on_caller_tail() {
    let [dralnu_hits, peer_hits] = retaliation_after_dralnu_sacrifice([2, 3]);
    assert_eq!((dralnu_hits, peer_hits), (vec![6], vec![2]));
}

/// CR 608.2h: "it's the object as it exists—or as it most recently existed—that does
/// it". A selected creature sacrificed during Clause 1 still deals damage in Clause 2,
/// equal to its last known power: Dralnu's pumped 6, not its graveyard card's 3.
#[test]
fn vm5_alpha_brawl_sacrificed_retaliators_deal_last_known_power() {
    for sacrificed in [[0, 2], [1, 2], [0, 1]] {
        let [dralnu_hits, peer_hits] = retaliation_after_dralnu_sacrifice(sacrificed);
        assert_eq!(
            (dralnu_hits, peer_hits),
            (vec![6], vec![2]),
            "sacrificed {sacrificed:?} of [dralnu, peer, land, land]"
        );
    }
}

#[test]
fn vm5_alpha_brawl_phytohydra_counters_from_clause_one_read_live_in_clause_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let hydra = scenario
        .add_creature_from_oracle(P1, "Phytohydra", 1, 1, PHYTOHYDRA)
        .id();
    let brawl = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(brawl).target_object(baloth).resolve();
    assert_settled(&runner);

    // Positive reach: Clause 1 replaced 4 damage with four +1/+1 counters (0 DamageDealt to hydra).
    assert!(damage_events_to(outcome.events(), hydra).is_empty());
    assert_eq!(
        runner.state().objects[&hydra]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        4
    );
    // Clause 2 includes Phytohydra via SelectionSnapshot and reads live power 1 + 4 = 5.
    assert_eq!(damage_events_to(outcome.events(), baloth), vec![(hydra, 5)]);
    assert_eq!(outcome.zone_of(baloth), Zone::Graveyard);
    assert_eq!(outcome.zone_of(hydra), Zone::Battlefield);
}

#[test]
fn vm5_alpha_brawl_acolyte_reward_and_vigor_replacement_choice_preserves_stashed_tail() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let mut v = scenario.add_creature(P1, "Vigor", 6, 6);
    v.from_oracle_text_with_keywords(&["Trample"], VIGOR);
    let vigor = v.id();
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    add_white_devotion(&mut scenario, P0, 4);
    let acolyte = scenario
        .add_spell_to_hand_from_oracle(P0, "Acolyte's Reward", true, ACOLYTES_REWARD)
        .id();
    let brawl = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    start_cast_with_targets(
        &mut runner,
        acolyte,
        &[TargetRef::Object(bear), TargetRef::Player(P0)],
    );
    drain_priority(&mut runner);

    let p0_life_before = runner.state().players[0].life;
    let mut events = start_cast_with_targets(&mut runner, brawl, &[TargetRef::Object(baloth)]);

    let mut saw_replacement_choice = false;
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                saw_replacement_choice = true;
                assert_eq!(
                    player, P1,
                    "CR 616.1: affected object's controller chooses order"
                );
                assert!(
                    candidates.len() >= 2,
                    "expected competing Acolyte's Reward + Vigor replacements, got {candidates:?}"
                );
                // Pick Acolyte's Reward first so its substitute chain redirects 4
                // damage to P0 across the `DamageTail::Stashed` pause.
                let acolyte_idx = candidates
                    .iter()
                    .position(|c| c.source_id != vigor)
                    .expect("Acolyte's Reward candidate must be offered alongside Vigor");
                events.extend(
                    runner
                        .act(GameAction::ChooseReplacement { index: acolyte_idx })
                        .expect("choose Acolyte's Reward replacement")
                        .events,
                );
            }
            other => panic!("unexpected waiting_for: {other:?}"),
        }
    }
    assert!(
        saw_replacement_choice,
        "VM-5 reach-guard: competing Acolyte's Reward + Vigor MUST pause with WaitingFor::ReplacementChoice"
    );
    assert_settled(&runner);

    // Positive reach for Clause 1: Acolyte's Reward's substitute chain redirected
    // 4 damage to P0 (so Bear stays 2/2 with 0 counters), and Baloth dealt 4 to Vigor.
    assert_eq!(
        p0_life_before - runner.state().players[0].life,
        4,
        "Acolyte's Reward substitute chain must deal 4 redirected damage to P0"
    );
    assert_eq!(damage_events_to(&events, vigor), vec![(baloth, 4)]);
    assert_eq!(
        runner.state().objects[&bear]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        0
    );

    // Clause 2 resumed across `DamageTail::Stashed` with concrete `TrackedSetId(k)`
    // (unclobbered by Acolyte's Reward's substitute chain): BOTH Vigor (power 6)
    // and Bear (power 2) deal damage to Baloth, which Vigor prevents and converts
    // into 6 + 2 = 8 +1/+1 counters on Baloth (CR 615.5).
    assert_eq!(
        runner.state().objects[&baloth]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        8,
        "Vigor (6) + Bear (2) retaliatory damage to Baloth converts into exactly 8 +1/+1 counters"
    );
}

// ===========================================================================
// VM-6: Flamebreak CantBeRegenerated stays Normal (excludes prevented creature)
// ===========================================================================

#[test]
fn vm6_flamebreak_cant_be_regenerated_excludes_creature_whose_damage_was_prevented() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P1, mana_units(2, ManaType::Green));
    let troll_prevented = scenario
        .add_creature_from_oracle(P1, "Cudgel Troll", 4, 3, CUDGEL_TROLL)
        .id();
    let troll_damaged = scenario
        .add_creature_from_oracle(P1, "Cudgel Troll", 4, 3, CUDGEL_TROLL)
        .id();
    add_white_devotion(&mut scenario, P0, 3);
    let acolyte = scenario
        .add_spell_to_hand_from_oracle(P0, "Acolyte's Reward", true, ACOLYTES_REWARD)
        .id();
    let flamebreak = scenario
        .add_spell_to_hand_from_oracle(P0, "Flamebreak", false, FLAMEBREAK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    // Give both trolls a regeneration shield (P1 activates after P0 passes priority,
    // or cast Acolyte's Reward so P1 gets priority to regenerate both trolls).
    start_cast_with_targets(
        &mut runner,
        acolyte,
        &[TargetRef::Object(troll_prevented), TargetRef::Player(P1)],
    );
    // Pass P0 -> P1 gets priority while Acolyte's Reward is on stack; P1 regenerates both trolls.
    runner.act(GameAction::PassPriority).expect("pass P0");
    runner
        .act(GameAction::ActivateAbility {
            source_id: troll_prevented,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("regenerate troll_prevented");
    runner
        .act(GameAction::ActivateAbility {
            source_id: troll_damaged,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("regenerate troll_damaged");
    drain_priority(&mut runner);

    // Resolve Flamebreak: 3 damage to all non-flying creatures.
    // troll_damaged takes 3 lethal -> CantBeRegenerated bypasses its shield -> dies!
    // troll_prevented has 3 damage prevented -> NOT "dealt damage this way" -> no CantBeRegenerated.
    let fb_outcome = runner.cast(flamebreak).resolve();
    assert_settled(&runner);

    assert_eq!(
        fb_outcome.zone_of(troll_damaged),
        Zone::Graveyard,
        "positive reach: unprevented troll takes 3 damage, receives CantBeRegenerated, and dies bypassing shield"
    );
    assert!(
        damage_events_to(fb_outcome.events(), troll_prevented).is_empty(),
        "troll_prevented had Flamebreak's 3 damage prevented"
    );
    assert_eq!(fb_outcome.zone_of(troll_prevented), Zone::Battlefield);

    // Proof that troll_prevented did NOT receive CantBeRegenerated: Murder triggers its
    // still-intact regeneration shield and saves it (tapped on battlefield).
    let murder_outcome = runner.cast(murder).target_object(troll_prevented).resolve();
    assert_settled(&runner);
    assert_eq!(
        murder_outcome.zone_of(troll_prevented),
        Zone::Battlefield,
        "CR 701.19c: prevented creature must NOT receive CantBeRegenerated, so its shield saves it from Murder"
    );
    assert!(runner.state().objects[&troll_prevented].tapped);
}

// ===========================================================================
// VM-7: Divided multi-target siblings (Living Inferno, Polukranos, Gigantotherium)
// ===========================================================================

#[test]
fn vm7_living_inferno_multi_target_retaliation_and_live_resolution_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let inferno = scenario
        .add_creature_from_oracle(P0, "Living Inferno", 8, 5, LIVING_INFERNO)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let p0_growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let p1_growth = scenario
        .add_spell_to_hand_from_oracle(P1, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let mut runner = scenario.build();

    // Activate Living Inferno ({T}) and divide its locked 8 power as (4, 4).
    runner
        .act(GameAction::ActivateAbility {
            source_id: inferno,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Living Inferno");

    let inferno_picks = [bears, baloth];
    let mut inferno_pick_idx = 0usize;
    let mut saw_distribute = false;
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                let next = if inferno_pick_idx < inferno_picks.len() {
                    let id = inferno_picks[inferno_pick_idx];
                    inferno_pick_idx += 1;
                    Some(TargetRef::Object(id))
                } else {
                    None
                };
                runner
                    .act(GameAction::ChooseTarget { target: next })
                    .expect("choose Living Inferno target");
            }
            WaitingFor::DistributeAmong { total, .. } => {
                saw_distribute = true;
                assert_eq!(total, 8, "Living Inferno locks power 8 at activation");
                runner
                    .act(GameAction::DistributeAmong {
                        distribution: vec![
                            (TargetRef::Object(bears), 4),
                            (TargetRef::Object(baloth), 4),
                        ],
                    })
                    .expect("divide 4 and 4");
                break;
            }
            other => panic!("unexpected waiting_for activating Living Inferno: {other:?}"),
        }
    }
    assert!(saw_distribute, "Living Inferno must prompt DistributeAmong");

    // In response: P0 Giant Growths Living Inferno (now 11/8; Clause 1 MUST stay 4+4=8!)
    // and P1 Giant Growths Bears (now 5/5; Clause 2 reads LIVE power 5!).
    start_cast_with_targets(&mut runner, p0_growth, &[TargetRef::Object(inferno)]);
    runner.act(GameAction::PassPriority).expect("pass P0");
    start_cast_with_targets(&mut runner, p1_growth, &[TargetRef::Object(bears)]);

    let events = drain_priority(&mut runner);

    // Clause 1 dealt locked 4 to Bears (5/5 survives) and 4 to Baloth (4/4 dies).
    assert_eq!(damage_events_to(&events, bears), vec![(inferno, 4)]);
    assert_eq!(damage_events_to(&events, baloth), vec![(inferno, 4)]);

    // Clause 2: Bears deals LIVE power 5 and Baloth deals 4 -> 9 lethal on 11/8 Living Inferno!
    let mut hits_on_inferno = damage_events_to(&events, inferno);
    hits_on_inferno.sort();
    let mut expected = vec![(bears, 5), (baloth, 4)];
    expected.sort();
    assert_eq!(hits_on_inferno, expected);
    assert_eq!(runner.state().objects[&inferno].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&baloth].zone, Zone::Graveyard);
}

#[test]
fn vm7_polukranos_monstrosity_multi_target_retaliates_from_each_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana_units(7, ManaType::Green));
    let mut p = scenario.add_creature(P0, "Polukranos, World Eater", 5, 5);
    p.from_oracle_text_with_keywords(&["Monstrosity"], POLUKRANOS_WORLD_EATER);
    let polukranos = p.id();
    let bear1 = scenario.add_creature(P1, "Grizzly Bears 1", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let bear2 = scenario.add_creature(P1, "Grizzly Bears 2", 2, 2).id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: polukranos,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Polukranos Monstrosity");

    let targets_to_pick = [bear1, baloth, bear2];
    let mut next_pick_idx = 0usize;
    let mut saw_x = false;
    let mut saw_distribute = false;
    let mut events = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                saw_x = true;
                events.extend(
                    runner
                        .act(GameAction::ChooseX { value: 3 })
                        .expect("choose X=3")
                        .events,
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                let target = if next_pick_idx < targets_to_pick.len() {
                    let id = targets_to_pick[next_pick_idx];
                    next_pick_idx += 1;
                    Some(TargetRef::Object(id))
                } else {
                    None
                };
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget { target })
                        .expect("choose Polukranos trigger target")
                        .events,
                );
            }
            WaitingFor::DistributeAmong { total, .. } => {
                saw_distribute = true;
                assert_eq!(total, 3, "Polukranos distributes X=3 damage");
                events.extend(
                    runner
                        .act(GameAction::DistributeAmong {
                            distribution: vec![
                                (TargetRef::Object(bear1), 1),
                                (TargetRef::Object(baloth), 1),
                                (TargetRef::Object(bear2), 1),
                            ],
                        })
                        .expect("distribute 1, 1, 1")
                        .events,
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            other => panic!("unexpected waiting_for in Polukranos test: {other:?}"),
        }
    }
    assert!(saw_x, "Polukranos Monstrosity must prompt ChooseXValue");
    assert!(
        saw_distribute,
        "Polukranos trigger must prompt DistributeAmong for 3 targets"
    );
    assert_settled(&runner);

    // Positive reach: Polukranos became monstrous (3 +1/+1 counters -> 8/8) and dealt 1 to each target.
    assert_eq!(damage_events_to(&events, bear1), vec![(polukranos, 1)]);
    assert_eq!(damage_events_to(&events, baloth), vec![(polukranos, 1)]);
    assert_eq!(damage_events_to(&events, bear2), vec![(polukranos, 1)]);

    // Clause 2: all 3 targeted creatures retaliate (2 + 4 + 2 = 8) -> kills 8/8 Polukranos!
    let mut hits_on_pol = damage_events_to(&events, polukranos);
    hits_on_pol.sort();
    let mut expected = vec![(bear1, 2), (baloth, 4), (bear2, 2)];
    expected.sort();
    assert_eq!(hits_on_pol, expected);
    assert_eq!(runner.state().objects[&polukranos].zone, Zone::Graveyard);
}

/// CR 608.2h: a creature that was a legal target as the ability began to resolve and
/// was sacrificed during Clause 1 still deals damage equal to its last known power.
#[test]
fn vm7_polukranos_target_sacrificed_in_clause_one_still_retaliates() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana_units(5, ManaType::Green));
    let mut p = scenario.add_creature(P0, "Polukranos, World Eater", 5, 5);
    p.from_oracle_text_with_keywords(&["Monstrosity"], POLUKRANOS_WORLD_EATER);
    let polukranos = p.id();
    let dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_LICH_LORD)
        .id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let mut runner = scenario.build();
    start_cast_with_targets(&mut runner, growth, &[TargetRef::Object(dralnu)]);
    drain_priority(&mut runner);

    runner
        .act(GameAction::ActivateAbility {
            source_id: polukranos,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Polukranos Monstrosity");
    let mut picks = [dralnu, baloth].into_iter();
    let mut saw_sacrifice = false;
    let mut events = Vec::new();
    for _ in 0..32 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 2 },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: picks.next().map(TargetRef::Object),
            },
            WaitingFor::DistributeAmong { .. } => GameAction::DistributeAmong {
                distribution: vec![
                    (TargetRef::Object(dralnu), 1),
                    (TargetRef::Object(baloth), 1),
                ],
            },
            WaitingFor::EffectZoneChoice { player, count, .. } => {
                assert_eq!((player, count), (P1, 1), "one damage to Dralnu");
                saw_sacrifice = true;
                GameAction::SelectCards {
                    cards: vec![dralnu],
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected waiting_for: {other:?}"),
        };
        events.extend(runner.act(action).expect("advance Polukranos").events);
    }
    assert!(saw_sacrifice, "reach-guard: Dralnu replaced its damage");
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&dralnu].zone, Zone::Graveyard);
    assert_eq!(damage_events_to(&events, baloth), vec![(polukranos, 1)]);

    let mut hits = damage_events_to(&events, polukranos);
    hits.sort();
    let mut expected = vec![(dralnu, 6), (baloth, 4)];
    expected.sort();
    assert_eq!(hits, expected);
    // 10 damage to a 7/7.
    assert_eq!(runner.state().objects[&polukranos].zone, Zone::Graveyard);
}

#[test]
fn vm7_ravenous_gigantotherium_multi_target_retaliation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana_units(5, ManaType::Colorless);
    pool.extend(mana_units(2, ManaType::Green));
    scenario.with_mana_pool(P0, pool);
    let mut b = scenario.add_creature_to_hand(P0, "Ravenous Gigantotherium", 3, 3);
    b.from_oracle_text_with_keywords(&["Devour"], RAVENOUS_GIGANTOTHERIUM)
        .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::Green], 5));
    let giga = b.id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&giga].card_id;

    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: giga,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Ravenous Gigantotherium")
        .events;

    let picks = [bears, baloth];
    let mut pick_idx = 0usize;
    let mut saw_distribute = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { .. } => {
                events.extend(
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("devour 0")
                        .events,
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                let target = if pick_idx < picks.len() {
                    let id = picks[pick_idx];
                    pick_idx += 1;
                    Some(TargetRef::Object(id))
                } else {
                    None
                };
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget { target })
                        .expect("choose Giga target")
                        .events,
                );
            }
            WaitingFor::DistributeAmong { total, .. } => {
                saw_distribute = true;
                assert_eq!(total, 3);
                events.extend(
                    runner
                        .act(GameAction::DistributeAmong {
                            distribution: vec![
                                (TargetRef::Object(bears), 1),
                                (TargetRef::Object(baloth), 2),
                            ],
                        })
                        .expect("divide 1 and 2")
                        .events,
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            other => panic!("unexpected waiting_for: {other:?}"),
        }
    }
    assert!(
        saw_distribute,
        "Giga must prompt DistributeAmong for 2 targets"
    );
    assert_settled(&runner);

    assert_eq!(damage_events_to(&events, bears), vec![(giga, 1)]);
    assert_eq!(damage_events_to(&events, baloth), vec![(giga, 2)]);

    let mut hits_on_giga = damage_events_to(&events, giga);
    hits_on_giga.sort();
    let mut expected = vec![(bears, 2), (baloth, 4)];
    expected.sort();
    assert_eq!(hits_on_giga, expected);
    assert_eq!(runner.state().objects[&giga].zone, Zone::Graveyard);
}

// ===========================================================================
// VM-8: Zero-target & 1-of-2 illegal target paths (CR 608.2b)
// ===========================================================================

#[test]
fn vm8_ravenous_gigantotherium_zero_targets_deals_no_self_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana_units(5, ManaType::Colorless);
    pool.extend(mana_units(2, ManaType::Green));
    scenario.with_mana_pool(P0, pool);
    let mut b = scenario.add_creature_to_hand(P0, "Ravenous Gigantotherium", 3, 3);
    b.from_oracle_text_with_keywords(&["Devour"], RAVENOUS_GIGANTOTHERIUM)
        .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::Green], 5));
    let giga = b.id();
    let _bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&giga].card_id;

    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: giga,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Ravenous Gigantotherium")
        .events;

    let mut saw_target_prompt = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { .. } => {
                events.extend(
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("devour 0")
                        .events,
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                saw_target_prompt = true;
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget { target: None })
                        .expect("choose 0 targets")
                        .events,
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            other => panic!("unexpected waiting_for: {other:?}"),
        }
    }
    assert!(saw_target_prompt, "ETB trigger must offer target selection");
    assert_settled(&runner);

    // Positive reach: Gigantotherium entered the battlefield and stayed alive.
    assert_eq!(runner.state().objects[&giga].zone, Zone::Battlefield);
    // Negative: choosing 0 targets deals 0 damage to Gigantotherium (previously dealt 3 to itself!).
    assert!(damage_events_to(&events, giga).is_empty());
    assert_eq!(
        runner.state().objects[&giga].damage_marked(Reader::Outside),
        0
    );
}

#[test]
fn vm8_ravenous_gigantotherium_partial_illegality_only_legal_target_retaliates() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana_units(5, ManaType::Colorless);
    pool.extend(mana_units(2, ManaType::Green));
    scenario.with_mana_pool(P0, pool);
    let mut b = scenario.add_creature_to_hand(P0, "Ravenous Gigantotherium", 3, 3);
    b.from_oracle_text_with_keywords(&["Devour"], RAVENOUS_GIGANTOTHERIUM)
        .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::Green], 5));
    let giga = b.id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&giga].card_id;

    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: giga,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Ravenous Gigantotherium")
        .events;

    let picks = [bears, baloth];
    let mut pick_idx = 0usize;
    let mut cast_murder_in_response = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { .. } => {
                events.extend(
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("devour 0")
                        .events,
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                let target = if pick_idx < picks.len() {
                    let id = picks[pick_idx];
                    pick_idx += 1;
                    Some(TargetRef::Object(id))
                } else {
                    None
                };
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget { target })
                        .expect("choose Giga target")
                        .events,
                );
            }
            WaitingFor::DistributeAmong { .. } => {
                events.extend(
                    runner
                        .act(GameAction::DistributeAmong {
                            distribution: vec![
                                (TargetRef::Object(bears), 1),
                                (TargetRef::Object(baloth), 2),
                            ],
                        })
                        .expect("divide 1 and 2")
                        .events,
                );
            }
            WaitingFor::Priority { player }
                if !cast_murder_in_response
                    && player == P0
                    && runner.state().objects[&giga].zone == Zone::Battlefield
                    && !runner.state().stack.is_empty() =>
            {
                cast_murder_in_response = true;
                events.extend(start_cast_with_targets(
                    &mut runner,
                    murder,
                    &[TargetRef::Object(baloth)],
                ));
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            other => panic!("unexpected waiting_for: {other:?}"),
        }
    }
    assert!(
        cast_murder_in_response,
        "Murder must fire before Giga's ETB resolves"
    );
    assert_settled(&runner);

    // Positive reach: Baloth died to Murder, Bears took its original 1 damage (CR 608.2b).
    assert_eq!(runner.state().objects[&baloth].zone, Zone::Graveyard);
    assert_eq!(damage_events_to(&events, bears), vec![(giga, 1)]);
    assert!(damage_events_to(&events, baloth).is_empty());

    // Clause 2 (CR 608.2b): ONLY the surviving legal target (Bears, power 2) retaliates;
    // departed Baloth deals 0, so 3/3 Gigantotherium survives with 2 damage marked.
    assert_eq!(damage_events_to(&events, giga), vec![(bears, 2)]);
    assert_eq!(runner.state().objects[&giga].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&giga].damage_marked(Reader::Outside),
        2
    );
}
