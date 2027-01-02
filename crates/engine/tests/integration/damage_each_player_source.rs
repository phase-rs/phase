//! Runtime `/card-test` coverage for non-self `damage_source: Option<DamageSource>`
//! on `Effect::DamageEachPlayer` (CR 120.1, CR 120.2b, CR 120.3a/b/f, CR 400.7,
//! CR 601.2c, CR 608.2b/h/k, CR 614.1, CR 616.1e, CR 702.15b/c, CR 702.16e, CR 702.90b).
//!
//! Covers Verification Matrix rows V1–V9 end-to-end through `GameRunner` and public
//! `GameAction` entry points using verbatim printed Oracle text:
//! - V1: Ingris Stingerquill multi-attacker source attribution & lifelink (+ hostile control)
//! - V2: Ingris Stingerquill infect (`Glistener Elf`) & protection from red (`Seht's Tiger` vs
//!   colorless `Cadet` token and red `Raging Goblin`)
//! - V3: Ingris Stingerquill + `Torbran, Thane of Red Fell` replacement checks attacker color
//! - V4: Ingris Stingerquill departed (`Murder`) & blinked (`Cloudshift` + Aura `Lifelink`) LKI
//! - V5: Champion of the Path ETB non-self `"it"` source + departed LKI (+ non-Elemental control)
//! - V6: Sorcerer Class Level 3 cast-spell source + countered-spell LKI + protection from red
//! - V7: Pause/resume replacement continuation (`Urza's Armor` + `Furnace of Rath`) preserves
//!   non-self source and departed-attacker LKI across remaining opponents
//! - V8: Kediss, Emberclaw Familiar (`OpponentOtherThanTriggering`, noncombat) & Hawkeye's Bow
//! - V9: Origin of Thor Chapter III (`DamageSource::Target`, 1 target slot, illegal-target fizzle)

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const INGRIS_ORACLE: &str = "Flying\n\
Whenever a creature you control attacks, that creature deals 1 damage to each opponent.\n\
{4}: Create a 2/2 colorless Wizard Soldier creature token named Cadet. Then creatures you control gain haste until end of turn.";

const CHAMPION_OF_THE_PATH_ORACLE: &str = "As an additional cost to cast this spell, behold an Elemental and exile it. (Exile an Elemental you control or an Elemental card from your hand.)\n\
Whenever another Elemental you control enters, it deals damage equal to its power to each opponent.\n\
When this creature leaves the battlefield, return the exiled card to its owner's hand.";

const RAKDOS_RAGEMUTT_ORACLE: &str = "Lifelink, haste";

const SORCERER_CLASS_ORACLE: &str = "(Gain the next level as a sorcery to add its ability.)\n\
When this Class enters, draw two cards, then discard two cards.\n\
{U}{R}: Level 2\n\
Creatures you control have \"{T}: Add {U} or {R}. Spend this mana only to cast an instant or sorcery spell or to gain a Class level.\"\n\
{3}{U}{R}: Level 3\n\
Whenever you cast an instant or sorcery spell, that spell deals damage to each opponent equal to the number of instant and sorcery spells you've cast this turn.";

const KEDISS_ORACLE: &str = "Whenever a commander you control deals combat damage to an opponent, it deals that much damage to each other opponent.\n\
Partner (You can have two commanders if both have partner.)";

const HAWKEYES_BOW_ORACLE: &str = "Equipped creature gets +1/+0 and has reach.\n\
Whenever equipped creature becomes tapped, it deals 1 damage to each opponent.\n\
Equip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";

const ORIGIN_OF_THOR_ORACLE: &str =
    "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\n\
I — You may discard a card. If you do, draw two cards.\n\
II — Whenever you cast a spell this turn, put a +1/+1 counter on target creature you control.\n\
III — Target creature you control deals damage equal to its power to each opponent.";

const PYROTECHNIC_PERFORMER_ORACLE: &str = "Disguise {R} (You may cast this card face down for {3} as a 2/2 creature with ward {2}. Turn it face up any time for its disguise cost.)\n\
Whenever this creature or another creature you control is turned face up, that creature deals damage equal to its power to each opponent.";

fn mana_units(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&mt| ManaUnit::new(mt, ObjectId(0), false, vec![]))
        .collect()
}

fn add_ingris(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Ingris Stingerquill", 1, 4)
        .as_legendary()
        .with_subtypes(vec!["Elder", "Sphinx"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Red, ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&["Flying"], INGRIS_ORACLE)
        .id()
}

fn add_sorcerer_class(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Sorcerer Class", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Class"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&[], SORCERER_CLASS_ORACLE)
        .id()
}

fn level_bar_index(runner: &GameRunner, source: ObjectId, level: u8) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(
            |a| matches!(a.effect.as_ref(), Effect::SetClassLevel { level: l } if *l == level),
        )
        .unwrap_or_else(|| {
            panic!(
                "Class permanent must expose Level {level} bar, got {:?}",
                runner.state().objects[&source].abilities
            )
        })
}

fn drive_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..64 {
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to DeclareAttackers");
            }
            ref other => panic!("expected Priority or DeclareAttackers, got {other:?}"),
        }
    }
    panic!("did not reach DeclareAttackers");
}

fn resolve_stack_collecting_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return events;
                }
                let res = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while draining stack");
                events.extend(res.events);
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let res = runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order simultaneous triggers");
                events.extend(res.events);
            }
            WaitingFor::ScryChoice { .. } => {
                let res = runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("keep scry card on top");
                events.extend(res.events);
            }
            other => panic!("unexpected prompt while draining stack: {other:?}"),
        }
    }
    panic!("stack did not drain within 128 steps");
}

fn pass_priority_until(runner: &mut GameRunner, target_player: PlayerId) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player } if player == target_player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to target player");
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order simultaneous triggers");
            }
            ref other => panic!("expected Priority for P{}, got {other:?}", target_player.0),
        }
    }
    panic!("did not reach priority for P{}", target_player.0);
}

fn resolve_top_entry_collecting_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top_id = runner
        .state()
        .stack
        .last()
        .expect("stack must be non-empty to resolve top")
        .id;
    let mut events = Vec::new();
    for _ in 0..32 {
        if runner.state().stack.iter().all(|e| e.id != top_id) {
            return events;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let res = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve top stack entry");
                events.extend(res.events);
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let res = runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
                events.extend(res.events);
            }
            other => panic!("unexpected prompt while resolving top: {other:?}"),
        }
    }
    panic!("top stack entry did not resolve");
}

fn assert_settled(runner: &GameRunner, what: &str) {
    assert!(
        runner.state().stack.is_empty(),
        "{what}: stack must be empty, found {:?}",
        runner.stack_names()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{what}: expected Priority after settlement, found {:?}",
        runner.state().waiting_for
    );
}

fn damage_events_to_players(events: &[GameEvent]) -> Vec<(ObjectId, PlayerId, u32, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(pid),
                amount,
                is_combat,
                ..
            } => Some((*source_id, *pid, *amount, *is_combat)),
            _ => None,
        })
        .collect()
}

// ============================================================================
// V1 — Ingris Stingerquill: multi-attacker source attribution & lifelink
// ============================================================================

/// CR 120.1 + CR 120.2b + CR 508.1 + CR 702.15b: Attacking with both Healer's
/// Hawk (lifelink) and Grizzly Bears (vanilla) under Ingris Stingerquill
/// attributes each triggered 1-damage wave to its own attacking creature —
/// never to Ingris — so P0 gains exactly +2 life (from Hawk's 1 damage to P1
/// and P2) and 0 life from Grizzly Bears.
#[test]
fn v1_ingris_multi_attacker_attributes_lifelink_and_source_id_per_attacker() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let ingris = add_ingris(&mut scenario, P0);
    let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[
            (hawk, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P2)),
        ])
        .expect("declare both attackers");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V1 multi-attacker Ingris triggers");

    assert_eq!(runner.life(P1), 18, "P1 takes 1 from Hawk + 1 from Bears");
    assert_eq!(runner.life(P2), 18, "P2 takes 1 from Hawk + 1 from Bears");
    assert_eq!(
        runner.life(P0),
        22,
        "CR 702.15b: P0 gains +2 life from Healer's Hawk ONLY (+1 per opponent), 0 from Grizzly Bears"
    );

    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits.len(),
        4,
        "expected 4 player damage events, got {hits:?}"
    );
    assert!(
        hits.iter().all(|(src, _, _, _)| *src != ingris),
        "CR 120.1: Ingris Stingerquill must never be attributed as damage source: {hits:?}"
    );
    for (expected_src, label) in [(hawk, "Healer's Hawk"), (bears, "Grizzly Bears")] {
        for opp in [P1, P2] {
            assert!(
                hits.iter()
                    .any(|&(src, pid, amt, combat)| src == expected_src
                        && pid == opp
                        && amt == 1
                        && !combat),
                "expected 1 noncombat damage from {label} to P{}, got {hits:?}",
                opp.0
            );
        }
    }
}

/// CR 120.1 + CR 702.15b (Hostile multi-authority control): Giving Ingris
/// Stingerquill lifelink (via the Aura Lifelink) while vanilla Grizzly Bears
/// attacks must NOT grant P0 lifelink life, while the paired reach-guard proves
/// Grizzly Bears still dealt 1 damage to each opponent.
#[test]
fn v1_hostile_ingris_with_lifelink_does_not_grant_lifelink_to_vanilla_attacker() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 43);
    scenario.at_phase(Phase::PreCombatMain);

    let ingris = add_ingris(&mut scenario, P0);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_units(&[ManaType::White]));

    let mut runner = scenario.build();
    runner.cast(lifelink_aura).target_object(ingris).resolve();
    assert!(
        runner.state().objects[&ingris]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: Ingris Stingerquill must have lifelink from Aura"
    );

    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("declare Grizzly Bears");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V1 hostile control");

    // Paired positive reach-guard: both opponents took 1 damage from Grizzly Bears.
    assert_eq!(runner.life(P1), 19, "reach-guard: P1 lost 1 life");
    assert_eq!(runner.life(P2), 19, "reach-guard: P2 lost 1 life");
    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits,
        vec![(bears, P1, 1, false), (bears, P2, 1, false)],
        "reach-guard: Grizzly Bears is the damage source for both opponents"
    );
    // Negative assertion: Ingris's lifelink does NOT apply to Grizzly Bears' damage.
    assert_eq!(
        runner.life(P0),
        20,
        "CR 120.1 + CR 702.15b: Ingris's lifelink must not grant life when vanilla Bears deals the damage"
    );
}

// ============================================================================
// V2 — Ingris Stingerquill: infect & protection inspect attacker, not Ingris
// ============================================================================

/// CR 120.3b + CR 702.90b: Glistener Elf (infect) attacking under Ingris
/// Stingerquill deals 1 poison counter (0 life loss) to each opponent with
/// `source_id == glistener_elf`.
#[test]
fn v2a_ingris_infect_attacker_gives_poison_counters_instead_of_life_loss() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 44);
    scenario.at_phase(Phase::PreCombatMain);

    let ingris = add_ingris(&mut scenario, P0);
    let elf = scenario.add_real_card(P0, "Glistener Elf", Zone::Battlefield, db);

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[(elf, AttackTarget::Player(P1))])
        .expect("declare Glistener Elf");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V2a infect");

    assert_eq!(runner.life(P1), 20, "CR 702.90b: infect deals 0 life loss");
    assert_eq!(runner.life(P2), 20, "CR 702.90b: infect deals 0 life loss");
    assert_eq!(
        runner.state().players[P1.0 as usize].poison_counters,
        1,
        "CR 702.90b: P1 receives 1 poison counter from Glistener Elf"
    );
    assert_eq!(
        runner.state().players[P2.0 as usize].poison_counters,
        1,
        "CR 702.90b: P2 receives 1 poison counter from Glistener Elf"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits,
        vec![(elf, P1, 1, false), (elf, P2, 1, false)],
        "DamageDealt must contain exactly 2 noncombat infect hits attributed to Glistener Elf, not Ingris: {hits:?}"
    );
    assert!(
        hits.iter().all(|(src, _, _, _)| *src != ingris),
        "Ingris Stingerquill must never be attributed as the damage source"
    );
}

/// CR 702.16e + CR 120.7: In a 3-player game (`P0`, `P1`, `P2`), P1 casts Seht's
/// Tiger choosing Red (which prevents damage from black/red Ingris Stingerquill)
/// while P2 is unprotected. P0 activates Ingris's `{4}` ability to create a
/// colorless Cadet token and attacks with both Cadet and red Raging Goblin:
/// - Protected P1 takes 1 from colorless Cadet and 0 from red Raging Goblin.
/// - Unprotected P2 takes 1 from colorless Cadet AND 1 from red Raging Goblin,
///   proving Raging Goblin's trigger actually reached damage resolution.
#[test]
fn v2b_ingris_protection_from_red_allows_colorless_cadet_and_prevents_red_goblin() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 61);
    scenario.at_phase(Phase::PreCombatMain);

    let ingris = add_ingris(&mut scenario, P0);
    let goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Battlefield, db);
    let seht = scenario.add_real_card(P1, "Seht's Tiger", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        mana_units(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(
        P1,
        mana_units(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::White,
        ]),
    );

    let mut runner = scenario.build();

    // Activate Ingris's {4} ability to create a 2/2 colorless Cadet token with haste.
    runner.activate(ingris, 0).resolve();
    assert_settled(&runner, "Cadet token creation");
    let cadet = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Cadet")
        .expect("reach-guard: Ingris's {4} ability created the Cadet token");
    assert!(
        runner.state().objects[&cadet].color.is_empty(),
        "reach-guard: Cadet token must be colorless"
    );

    // P0 passes priority so P1 flashes in Seht's Tiger choosing Red (P2 stays unprotected).
    pass_priority_until(&mut runner, P1);
    runner.cast(seht).choose_option("Red").resolve();
    assert_settled(&runner, "Seht's Tiger protection from red");

    // Attack with both colorless Cadet and red Raging Goblin.
    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[
            (cadet, AttackTarget::Player(P1)),
            (goblin, AttackTarget::Player(P2)),
        ])
        .expect("declare Cadet and Raging Goblin");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V2b protection triggers");

    // Positive: colorless Cadet's triggered damage is NOT prevented by P1's protection from red;
    // red Raging Goblin IS prevented on P1 while landing on unprotected P2.
    assert_eq!(
        runner.life(P1),
        19,
        "CR 702.16e: colorless Cadet deals 1 damage through protection from red, while red Raging Goblin is prevented"
    );
    assert_eq!(
        runner.life(P2),
        18,
        "reach-guard: unprotected P2 takes 1 from Cadet + 1 from red Raging Goblin"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits.len(),
        3,
        "expected exactly 3 player damage events (Cadet->P1, Cadet->P2, Goblin->P2), got {hits:?}"
    );
    assert!(
        hits.contains(&(cadet, P1, 1, false))
            && hits.contains(&(cadet, P2, 1, false))
            && hits.contains(&(goblin, P2, 1, false)),
        "expected Cadet->P1, Cadet->P2, Goblin->P2, got {hits:?}"
    );
    assert!(
        !hits
            .iter()
            .any(|&(src, pid, _, _)| src == goblin && pid == P1),
        "red Raging Goblin must be prevented on protected P1: {hits:?}"
    );
    assert!(
        hits.iter().all(|(src, _, _, _)| *src != ingris),
        "Ingris Stingerquill must never be attributed as damage source: {hits:?}"
    );
}

// ============================================================================
// V3 — Ingris Stingerquill + Torbran: replacement checks attacker color
// ============================================================================

/// CR 614.1 + CR 120.7: Under Ingris Stingerquill (black/red) and Torbran,
/// Thane of Red Fell, white Savannah Lions deals 1 triggered damage (NOT 3),
/// while red Raging Goblin in the same combat gets Torbran's +2 (deals 3).
#[test]
fn v3_ingris_torbran_replacement_checks_attacker_color_not_ingris() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let ingris = add_ingris(&mut scenario, P0);
    let _torbran = scenario.add_real_card(P0, "Torbran, Thane of Red Fell", Zone::Battlefield, db);
    let lions = scenario.add_real_card(P0, "Savannah Lions", Zone::Battlefield, db);
    let goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Battlefield, db);

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[
            (lions, AttackTarget::Player(P1)),
            (goblin, AttackTarget::Player(P1)),
        ])
        .expect("declare Savannah Lions and Raging Goblin");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V3 Torbran + Ingris");

    assert_eq!(
        runner.life(P1),
        16,
        "P1 takes 1 from white Savannah Lions + 3 (1+2) from red Raging Goblin"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits.len(),
        2,
        "expected 2 player damage events, got {hits:?}"
    );
    assert!(
        hits.contains(&(lions, P1, 1, false)),
        "CR 614.1: white Savannah Lions must deal 1 (no Torbran bonus), got {hits:?}"
    );
    assert!(
        hits.contains(&(goblin, P1, 3, false)),
        "reach-guard: red Raging Goblin must receive Torbran's +2 (deals 3), got {hits:?}"
    );
    assert!(
        hits.iter().all(|(src, _, _, _)| *src != ingris),
        "Ingris must never be the damage source: {hits:?}"
    );
}

// ============================================================================
// V4 — Ingris Stingerquill: departed & blinked attacker LKI (CR 608.2h / 400.7)
// ============================================================================

/// CR 608.2h + CR 702.15c: If Healer's Hawk attacks under Ingris Stingerquill
/// and is destroyed by Murder before the trigger resolves, the trigger still
/// deals 1 damage to each opponent from departed LKI and P0 still gains +2 life.
#[test]
fn v4a_ingris_destroyed_attacker_uses_departed_lki_for_lifelink() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 45);
    scenario.at_phase(Phase::PreCombatMain);

    let _ingris = add_ingris(&mut scenario, P0);
    let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(hawk, AttackTarget::Player(P1))])
        .expect("declare Healer's Hawk");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Ingris trigger is on the stack"
    );

    // P0 passes; P1 responds with Murder destroying Healer's Hawk.
    pass_priority_until(&mut runner, P1);
    runner.cast(murder).target_object(hawk).commit();
    resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(
        runner.state().objects[&hawk].zone,
        Zone::Graveyard,
        "reach-guard: Healer's Hawk is in the graveyard before Ingris's trigger resolves"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Ingris's trigger is still on the stack"
    );

    let events = resolve_stack_collecting_events(&mut runner);
    assert_settled(&runner, "V4a departed attacker LKI");

    assert_eq!(runner.life(P1), 19, "P1 loses 1 life from departed Hawk");
    assert_eq!(runner.life(P2), 19, "P2 loses 1 life from departed Hawk");
    assert_eq!(
        runner.life(P0),
        22,
        "CR 702.15c: P0 gains +2 life from departed Healer's Hawk LKI"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(hits, vec![(hawk, P1, 1, false), (hawk, P2, 1, false)]);
}

/// CR 400.7 + CR 608.2h + CR 702.15c (Hostile invalidation): Grizzly Bears
/// enchanted with Aura Lifelink attacks under Ingris Stingerquill, then is
/// blinked by Cloudshift before the trigger resolves. The new incarnation on
/// the battlefield has NO lifelink, yet the trigger reads the old incarnation's
/// exit LKI and still grants P0 +2 life.
#[test]
fn v4b_ingris_blinked_attacker_reads_old_incarnation_exit_lki_not_new_object() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 46);
    scenario.at_phase(Phase::PreCombatMain);

    let _ingris = add_ingris(&mut scenario, P0);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }

    let mut runner = scenario.build();
    runner.cast(lifelink_aura).target_object(bears).resolve();
    assert!(
        runner.state().objects[&bears]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: enchanted Grizzly Bears has lifelink before attacking"
    );

    drive_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("declare enchanted Grizzly Bears");
    assert_eq!(runner.state().stack.len(), 1);

    // P0 blinks Grizzly Bears with Cloudshift in response; Aura Lifelink falls off.
    runner.cast(cloudshift).target_object(bears).commit();
    resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert!(
        !runner.state().objects[&bears]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: new incarnation of Grizzly Bears has NO lifelink after Cloudshift"
    );
    assert_eq!(
        runner.state().objects[&lifelink_aura].zone,
        Zone::Graveyard,
        "reach-guard: Aura Lifelink fell off into graveyard"
    );

    let events = resolve_stack_collecting_events(&mut runner);
    assert_settled(&runner, "V4b blinked attacker LKI");

    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.life(P2), 19);
    assert_eq!(
        runner.life(P0),
        22,
        "CR 400.7 + CR 608.2h: old incarnation's exit LKI had lifelink (+2 life), not the new blinked object"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(hits, vec![(bears, P1, 1, false), (bears, P2, 1, false)]);
}

// ============================================================================
// V5 — Champion of the Path: ETB non-self "it" source & departed LKI
// ============================================================================

/// CR 120.1 + CR 608.2k + CR 608.2h + CR 702.15c (Champion of the Path
/// 2025-11-17 ruling):
/// (a) Non-Elemental Healer's Hawk entering does NOT trigger Champion; Elemental
///     Rakdos Ragemutt (3/3 lifelink) entering deals 3 damage to each opponent
///     attributed to Rakdos Ragemutt (+6 lifelink life for P0).
/// (b) If Rakdos Ragemutt is destroyed by Murder before Champion's trigger
///     resolves, departed LKI supplies both its power (3) and lifelink (+6 life).
#[test]
fn v5_champion_of_the_path_etb_non_self_source_and_departed_lki() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): live ETB + non-Elemental negative control ---
    {
        let mut scenario = GameScenario::new_n_player(3, 47);
        scenario.at_phase(Phase::PreCombatMain);

        let champion = scenario
            .add_creature(P0, "Champion of the Path", 7, 3)
            .with_subtypes(vec!["Elemental", "Sorcerer"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 3,
            })
            .from_oracle_text_with_keywords(&["Behold"], CHAMPION_OF_THE_PATH_ORACLE)
            .id();
        let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Hand, db);
        let ragemutt = scenario
            .add_creature_to_hand(P0, "Rakdos Ragemutt", 3, 3)
            .with_subtypes(vec!["Elemental", "Dog"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Red],
                generic: 3,
            })
            .from_oracle_text_with_keywords(&["Lifelink", "Haste"], RAKDOS_RAGEMUTT_ORACLE)
            .id();
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::White,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Black,
                ManaType::Red,
            ]),
        );

        let mut runner = scenario.build();

        // Negative control: non-Elemental Healer's Hawk enters -> Champion does NOT trigger.
        runner.cast(hawk).resolve();
        assert_settled(&runner, "V5a non-Elemental control");
        assert_eq!(runner.life(P1), 20);
        assert_eq!(runner.life(P2), 20);
        assert_eq!(runner.life(P0), 20);

        // Positive reach-guard: Elemental Rakdos Ragemutt enters -> Champion triggers!
        let outcome = runner.cast(ragemutt).resolve();
        assert_settled(&runner, "V5a Rakdos Ragemutt ETB");
        assert_eq!(runner.life(P1), 17, "Rakdos Ragemutt deals 3 to P1");
        assert_eq!(runner.life(P2), 17, "Rakdos Ragemutt deals 3 to P2");
        assert_eq!(
            runner.life(P0),
            26,
            "CR 702.15b: P0 gains +6 life from Rakdos Ragemutt's lifelink (Champion has no lifelink)"
        );
        let hits = damage_events_to_players(outcome.events());
        assert_eq!(
            hits,
            vec![(ragemutt, P1, 3, false), (ragemutt, P2, 3, false)]
        );
        assert!(hits.iter().all(|(src, _, _, _)| *src != champion));
    }

    // --- Sub-case (b): Rakdos Ragemutt destroyed before Champion's trigger resolves ---
    {
        let mut scenario = GameScenario::new_n_player(3, 48);
        scenario.at_phase(Phase::PreCombatMain);

        let _champion = scenario
            .add_creature(P0, "Champion of the Path", 7, 3)
            .with_subtypes(vec!["Elemental", "Sorcerer"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 3,
            })
            .from_oracle_text_with_keywords(&["Behold"], CHAMPION_OF_THE_PATH_ORACLE)
            .id();
        let ragemutt = scenario
            .add_creature_to_hand(P0, "Rakdos Ragemutt", 3, 3)
            .with_subtypes(vec!["Elemental", "Dog"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Red],
                generic: 3,
            })
            .from_oracle_text_with_keywords(&["Lifelink", "Haste"], RAKDOS_RAGEMUTT_ORACLE)
            .id();
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Black,
                ManaType::Red,
            ]),
        );
        scenario.with_mana_pool(
            P1,
            mana_units(&[ManaType::Colorless, ManaType::Black, ManaType::Black]),
        );

        let mut runner = scenario.build();
        runner.cast(ragemutt).commit();
        // Resolve the creature spell so Rakdos Ragemutt enters and stacks Champion's trigger.
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(runner.state().objects[&ragemutt].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Champion's ETB trigger is on the stack"
        );

        // P1 responds with Murder destroying Rakdos Ragemutt.
        pass_priority_until(&mut runner, P1);
        runner.cast(murder).target_object(ragemutt).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&ragemutt].zone,
            Zone::Graveyard,
            "reach-guard: Rakdos Ragemutt died before Champion's trigger resolved"
        );

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "V5b departed Elemental LKI");

        assert_eq!(
            runner.life(P1),
            17,
            "2025-11-17 ruling: departed Elemental LKI power (3) deals 3 to P1"
        );
        assert_eq!(runner.life(P2), 17);
        assert_eq!(
            runner.life(P0),
            26,
            "CR 702.15c: departed Elemental LKI lifelink grants +6 life"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(
            hits,
            vec![(ragemutt, P1, 3, false), (ragemutt, P2, 3, false)]
        );
    }
}

// ============================================================================
// V6 — Sorcerer Class Level 3: spell source, countered LKI, protection
// ============================================================================

/// CR 120.1 + CR 400.7 + CR 608.2h + CR 702.15c + CR 702.16e (Sorcerer Class
/// 2021-07-23 ruling):
/// (a) At Level 2 casting Shock does not trigger; at Level 3 with Radiant
///     Scrollwielder (instant/sorcery spells have lifelink), Shock deals the
///     triggered damage (`source_id == shock`, +lifelink life for P0).
/// (b) When Counterspell counters Shock before Level 3 trigger resolves, the
///     countered spell's stack incarnation LKI still deals damage with lifelink.
/// (c) Against P1 with protection from red (Seht's Tiger), mono-blue Opt deals
///     damage despite `{U}{R}` Sorcerer Class being red, while red Shock is prevented.
#[test]
fn v6_sorcerer_class_level3_spell_source_lifelink_countered_lki_and_protection() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): Level 2 negative + Level 3 live spell lifelink ---
    {
        let mut scenario = GameScenario::new_n_player(3, 49);
        scenario.at_phase(Phase::PreCombatMain);

        let class = add_sorcerer_class(&mut scenario, P0);
        let _scrollwielder =
            scenario.add_real_card(P0, "Radiant Scrollwielder", Zone::Battlefield, db);
        let shock1 = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        let shock2 = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        // Mana for Level 2 ({U}{R}) + Shock1 ({R}) + Level 3 ({3}{U}{R}) + Shock2 ({R})
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Blue,
                ManaType::Red,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Red,
                ManaType::Red,
            ]),
        );

        let mut runner = scenario.build();
        let lvl2_idx = level_bar_index(&runner, class, 2);
        let lvl3_idx = level_bar_index(&runner, class, 3);

        // Advance to Level 2; casting Shock1 does NOT fire Level 3 trigger.
        runner.activate(class, lvl2_idx).resolve();
        assert_eq!(runner.state().objects[&class].class_level, Some(2));
        runner.cast(shock1).target_player(P1).resolve();
        assert_settled(&runner, "V6a Level 2 negative");
        assert_eq!(runner.life(P1), 18, "Shock1 deals only its own 2 to P1");
        assert_eq!(runner.life(P2), 20, "Level 2 must not trigger");
        assert_eq!(runner.life(P0), 22, "Shock1 lifelink gains +2");

        // Advance to Level 3; casting Shock2 (2nd instant this turn) triggers Level 3 for 2.
        runner.activate(class, lvl3_idx).resolve();
        assert_eq!(runner.state().objects[&class].class_level, Some(3));
        let outcome = runner.cast(shock2).target_player(P1).resolve();
        assert_settled(&runner, "V6a Level 3 live spell lifelink");

        // Level 3 deals 2 to P1 and 2 to P2 (+4 life), then Shock2 deals 2 to P1 (+2 life).
        assert_eq!(runner.life(P1), 14, "P1: 18 - 2 (Level 3) - 2 (Shock2)");
        assert_eq!(runner.life(P2), 18, "P2: 20 - 2 (Level 3)");
        assert_eq!(
            runner.life(P0),
            28,
            "P0: 22 + 4 (Level 3 lifelink from Shock2) + 2 (Shock2 lifelink)"
        );
        let hits = damage_events_to_players(outcome.events());
        assert_eq!(
            hits,
            vec![
                (shock2, P1, 2, false),
                (shock2, P2, 2, false),
                (shock2, P1, 2, false),
            ],
            "expected exactly 3 noncombat hits (Level 3 to P1 & P2, then Shock2 to P1), all attributed to Shock2, never Sorcerer Class: {hits:?}"
        );
        assert!(
            hits.iter().all(|(src, _, _, _)| *src != class),
            "Sorcerer Class must never be attributed as damage source"
        );
    }

    // --- Sub-case (b): Counterspell counters Shock before Level 3 resolves (2021-07-23 ruling) ---
    {
        let mut scenario = GameScenario::new_n_player(3, 50);
        scenario.at_phase(Phase::PreCombatMain);

        let class = add_sorcerer_class(&mut scenario, P0);
        let _scrollwielder =
            scenario.add_real_card(P0, "Radiant Scrollwielder", Zone::Battlefield, db);
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Blue,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Red,
                ManaType::Red,
            ]),
        );
        scenario.with_mana_pool(P1, mana_units(&[ManaType::Blue, ManaType::Blue]));

        let mut runner = scenario.build();
        let lvl2_idx = level_bar_index(&runner, class, 2);
        let lvl3_idx = level_bar_index(&runner, class, 3);
        runner.activate(class, lvl2_idx).resolve();
        runner.activate(class, lvl3_idx).resolve();

        // P0 casts Shock; stack now holds [Shock, Sorcerer Class Level 3 trigger].
        runner.cast(shock).target_player(P1).commit();
        assert_eq!(
            runner.state().stack.len(),
            2,
            "reach-guard: Shock + Level 3 trigger on stack"
        );

        // P1 counters Shock before Level 3 trigger resolves.
        pass_priority_until(&mut runner, P1);
        runner.cast(counterspell).target_object(shock).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&shock].zone,
            Zone::Graveyard,
            "reach-guard: Shock was countered into the graveyard"
        );
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Sorcerer Class Level 3 trigger remains on stack"
        );

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "V6b countered spell LKI");

        assert_eq!(runner.life(P1), 19, "countered Shock still deals 1 to P1");
        assert_eq!(runner.life(P2), 19, "countered Shock still deals 1 to P2");
        assert_eq!(
            runner.life(P0),
            22,
            "2021-07-23 ruling + CR 702.15c: countered Shock retains stack LKI lifelink (+2 life)"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(shock, P1, 1, false), (shock, P2, 1, false)]);
    }

    // --- Sub-case (c): 3-player Protection from red — mono-blue Opt lands on P1 & P2;
    // red Shock is prevented on P1 while landing on unprotected P2 ---
    {
        let mut scenario = GameScenario::new_n_player(3, 62);
        scenario.at_phase(Phase::PreCombatMain);

        let class = add_sorcerer_class(&mut scenario, P0);
        let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        scenario.add_card_to_library_top(P0, "Island");
        let seht = scenario.add_real_card(P1, "Seht's Tiger", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Blue,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Red,
                ManaType::Blue,
                ManaType::Red,
            ]),
        );
        scenario.with_mana_pool(
            P1,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::White,
                ManaType::White,
            ]),
        );

        let mut runner = scenario.build();
        let lvl2_idx = level_bar_index(&runner, class, 2);
        let lvl3_idx = level_bar_index(&runner, class, 3);
        runner.activate(class, lvl2_idx).resolve();
        runner.activate(class, lvl3_idx).resolve();

        // P1 flashes in Seht's Tiger choosing Red (blocks {U}{R} Sorcerer Class itself!);
        // P2 remains unprotected.
        pass_priority_until(&mut runner, P1);
        runner.cast(seht).choose_option("Red").resolve();
        assert_settled(&runner, "V6c Seht's Tiger");

        // P0 casts mono-blue Opt -> Level 3 damage attributed to Opt (blue) lands on both P1 and P2!
        runner.cast(opt).commit();
        let opt_events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "V6c Opt");
        assert_eq!(
            runner.life(P1),
            19,
            "CR 702.16e: mono-blue Opt's Level 3 damage is NOT prevented by protection from red"
        );
        assert_eq!(runner.life(P2), 19, "unprotected P2 takes 1 from Opt");
        let opt_hits = damage_events_to_players(&opt_events);
        assert_eq!(opt_hits, vec![(opt, P1, 1, false), (opt, P2, 1, false)]);

        // P0 casts red Shock (targeting P0 since P1 has protection from red) ->
        // Level 3 damage (2) attributed to red Shock IS prevented on protected P1
        // while landing for 2 on unprotected P2 (proving Level 3 reached resolution).
        let shock_outcome = runner.cast(shock).target_player(P0).resolve();
        assert_settled(&runner, "V6c red Shock prevented on P1, lands on P2");
        assert_eq!(
            runner.life(P1),
            19,
            "CR 702.16e: red Shock's Level 3 damage IS prevented by P1's protection from red"
        );
        assert_eq!(
            runner.life(P2),
            17,
            "reach-guard: unprotected P2 takes 2 noncombat damage from Shock's Level 3 trigger"
        );
        assert_eq!(runner.life(P0), 18, "Shock's own 2 damage resolves onto P0");
        let shock_hits = damage_events_to_players(shock_outcome.events());
        assert_eq!(
            shock_hits,
            vec![(shock, P2, 2, false), (shock, P0, 2, false)],
            "P1 must receive zero DamageDealt from red Shock while unprotected P2 receives 2: {shock_hits:?}"
        );
    }
}

// ============================================================================
// V7 — Pause/resume replacement continuation preserves non-self source & LKI
// ============================================================================

/// CR 616.1e + CR 120.1 + CR 608.2h:
/// (a) In a 3-player game with Furnace of Rath (global) and Urza's Armor (P1),
///     Healer's Hawk attacking under Ingris Stingerquill unconditionally raises
///     `WaitingFor::ReplacementChoice` for P1. After P1 chooses Furnace first
///     (1*2-1 = 1), resumed damage to P2 (doubled to 2) still attributes to
///     Healer's Hawk (NOT reverted to Ingris via host latch!) and grants P0 +3
///     total lifelink life (+1 from P1 + +2 from P2).
/// (b) Hostile departed-source case: P1 destroys Healer's Hawk with Murder
///     before Ingris's trigger resolves, then chooses Urza's Armor first
///     (1-1 = 0). Resumed damage to P2 (2) STILL reads departed Hawk's pinned
///     `source_incarnation` exit LKI and grants P0 +2 lifelink life.
#[test]
fn v7_ingris_replacement_pause_resume_preserves_non_self_source_and_departed_lki() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): live attacker across ReplacementChoice pause/resume ---
    {
        let mut scenario = GameScenario::new_n_player(3, 51);
        scenario.at_phase(Phase::PreCombatMain);

        let ingris = add_ingris(&mut scenario, P0);
        let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
        let _furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let _armor = scenario.add_real_card(P1, "Urza's Armor", Zone::Battlefield, db);

        let mut runner = scenario.build();
        drive_to_declare_attackers(&mut runner);
        runner
            .declare_attackers(&[(hawk, AttackTarget::Player(P1))])
            .expect("declare Healer's Hawk");

        // Advance until P1's ReplacementChoice prompt surfaces.
        let mut events = Vec::new();
        for _ in 0..32 {
            match runner.state().waiting_for {
                WaitingFor::ReplacementChoice { .. } => break,
                WaitingFor::Priority { .. } => {
                    let res = runner.act(GameAction::PassPriority).expect("pass priority");
                    events.extend(res.events);
                }
                ref other => panic!("expected Priority or ReplacementChoice, got {other:?}"),
            }
        }
        let furnace_idx = match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                assert_eq!(
                    *player, P1,
                    "affected opponent P1 chooses replacement order"
                );
                let names: Vec<&str> = candidates.iter().map(|c| c.source_name.as_str()).collect();
                assert!(
                    names.contains(&"Urza's Armor"),
                    "reach-guard: Urza's Armor must be a candidate, got {names:?}"
                );
                names
                    .iter()
                    .position(|&n| n == "Furnace of Rath")
                    .unwrap_or_else(|| {
                        panic!("reach-guard: Furnace of Rath must be a candidate, got {names:?}")
                    })
            }
            other => panic!("must unconditionally pause on ReplacementChoice, got {other:?}"),
        };

        // P1 chooses Furnace of Rath first (1*2 - 1 = 1 to P1); P2 resumes behind the pause (1*2 = 2).
        let choice_res = runner
            .act(GameAction::ChooseReplacement { index: furnace_idx })
            .expect("submit Furnace-first replacement choice");
        events.extend(choice_res.events);
        events.extend(resolve_stack_collecting_events(&mut runner));
        assert_settled(&runner, "V7a pause/resume live");

        assert_eq!(runner.life(P1), 19, "P1: (1 * 2) - 1 = 1 damage");
        assert_eq!(runner.life(P2), 18, "P2: 1 * 2 = 2 damage");
        assert_eq!(
            runner.life(P0),
            23,
            "CR 616.1e + CR 120.1: P0 gains +1 (P1) + +2 (resumed P2) = +3 lifelink life from Hawk"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(
            hits,
            vec![(hawk, P1, 1, false), (hawk, P2, 2, false)],
            "resumed P2 damage must still attribute to Hawk, never Ingris"
        );
        assert!(hits.iter().all(|(src, _, _, _)| *src != ingris));
    }

    // --- Sub-case (b): departed attacker LKI across ReplacementChoice pause/resume ---
    {
        let mut scenario = GameScenario::new_n_player(3, 52);
        scenario.at_phase(Phase::PreCombatMain);

        let ingris = add_ingris(&mut scenario, P0);
        let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
        let _furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let _armor = scenario.add_real_card(P1, "Urza's Armor", Zone::Battlefield, db);
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        for _ in 0..3 {
            scenario.add_basic_land(P1, ManaColor::Black);
        }

        let mut runner = scenario.build();
        drive_to_declare_attackers(&mut runner);
        runner
            .declare_attackers(&[(hawk, AttackTarget::Player(P1))])
            .expect("declare Healer's Hawk");

        // P1 destroys Healer's Hawk with Murder before Ingris's trigger resolves.
        pass_priority_until(&mut runner, P1);
        runner.cast(murder).target_object(hawk).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&hawk].zone,
            Zone::Graveyard,
            "reach-guard: Healer's Hawk is in graveyard before trigger resolves"
        );

        // Advance until P1's ReplacementChoice prompt surfaces.
        let mut events = Vec::new();
        for _ in 0..32 {
            match runner.state().waiting_for {
                WaitingFor::ReplacementChoice { .. } => break,
                WaitingFor::Priority { .. } => {
                    let res = runner.act(GameAction::PassPriority).expect("pass priority");
                    events.extend(res.events);
                }
                ref other => panic!("expected Priority or ReplacementChoice, got {other:?}"),
            }
        }
        let armor_idx = match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                assert_eq!(*player, P1);
                candidates
                    .iter()
                    .position(|c| c.source_name == "Urza's Armor")
                    .expect("Urza's Armor candidate")
            }
            other => panic!("must pause on ReplacementChoice, got {other:?}"),
        };

        // P1 chooses Urza's Armor first (1 - 1 = 0 to P1); P2 resumes behind pause with departed Hawk LKI!
        let choice_res = runner
            .act(GameAction::ChooseReplacement { index: armor_idx })
            .expect("submit Armor-first replacement choice");
        events.extend(choice_res.events);
        events.extend(resolve_stack_collecting_events(&mut runner));
        assert_settled(&runner, "V7b pause/resume departed LKI");

        assert_eq!(runner.life(P1), 20, "P1: 1 - 1 = 0 damage");
        assert_eq!(runner.life(P2), 18, "P2: 1 * 2 = 2 damage");
        assert_eq!(
            runner.life(P0),
            22,
            "CR 616.1e + CR 608.2h + CR 702.15c: P2's resumed share reads departed Hawk's pinned LKI (+2 lifelink)"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(hawk, P2, 2, false)]);
        assert!(hits.iter().all(|(src, _, _, _)| *src != ingris));
    }
}

// ============================================================================
// V8 — Kediss, Emberclaw Familiar & Hawkeye's Bow
// ============================================================================

/// CR 120.1 + CR 608.2k + CR 903.3 (Kediss 2020-11-10 ruling):
/// (a) In a 3-player Commander game, Kalitas, Traitor of Ghet (3/4 lifelink
///     commander) dealing combat damage to P1 triggers Kediss, causing Kalitas
///     (NOT Kediss) to deal 3 noncombat damage to P2 ONLY (never P1, no
///     re-trigger), granting P0 +6 total lifelink life (+3 combat + +3 noncombat).
/// (b) Equipping Hawkeye's Bow onto Healer's Hawk and tapping it (attacking)
///     triggers Hawkeye's Bow to have Healer's Hawk deal 1 damage to each
///     opponent (`source_id == hawk`, +2 lifelink life for P0).
#[test]
fn v8_kediss_and_hawkeyes_bow_non_self_damage_source() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): Kediss, Emberclaw Familiar ---
    {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 53);
        scenario.at_phase(Phase::PreCombatMain);

        let kediss = scenario
            .add_creature(P0, "Kediss, Emberclaw Familiar", 1, 1)
            .as_legendary()
            .with_subtypes(vec!["Elemental", "Lizard"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text_with_keywords(&["Partner"], KEDISS_ORACLE)
            .id();
        let commander =
            scenario.add_real_card(P0, "Kalitas, Traitor of Ghet", Zone::Battlefield, db);

        let mut runner = scenario.build();
        // CR 903.3: designate Kalitas, Traitor of Ghet as P0's commander in place.
        runner
            .state_mut()
            .objects
            .get_mut(&commander)
            .expect("Kalitas, Traitor of Ghet exists")
            .is_commander = true;
        let p0_start = runner.life(P0);
        let p1_start = runner.life(P1);
        let p2_start = runner.life(P2);

        drive_to_declare_attackers(&mut runner);
        runner
            .declare_attackers(&[(commander, AttackTarget::Player(P1))])
            .expect("declare commander attacking P1");

        // Advance through unblocked combat damage and drain Kediss's triggered ability.
        let mut events = Vec::new();
        for _ in 0..64 {
            if matches!(
                runner.state().phase,
                Phase::EndCombat | Phase::PostCombatMain
            ) && runner.state().stack.is_empty()
                && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    let res = runner.act(GameAction::PassPriority).expect("pass priority");
                    events.extend(res.events);
                }
                WaitingFor::DeclareBlockers { .. } => {
                    let res = runner
                        .act(GameAction::DeclareBlockers {
                            assignments: vec![],
                        })
                        .expect("declare no blockers");
                    events.extend(res.events);
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let res = runner
                        .act(GameAction::OrderTriggers {
                            order: (0..triggers.len()).collect(),
                        })
                        .expect("order triggers");
                    events.extend(res.events);
                }
                other => panic!("unexpected prompt during Kediss combat: {other:?}"),
            }
        }
        assert_settled(&runner, "V8a Kediss combat + trigger");

        // Negative: P1 took ONLY the 3 combat damage (excluded by OpponentOtherThanTriggering).
        assert_eq!(
            runner.life(P1),
            p1_start - 3,
            "P1 must take only 3 combat damage, not Kediss's trigger"
        );
        // Positive reach-guard: P2 took 3 noncombat damage from the commander!
        assert_eq!(
            runner.life(P2),
            p2_start - 3,
            "P2 must take 3 noncombat damage from Kediss's trigger"
        );
        assert_eq!(
            runner.life(P0),
            p0_start + 6,
            "CR 120.1 + CR 702.15b: P0 gains +3 (combat to P1) + +3 (Kediss noncombat to P2)"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(
            hits,
            vec![(commander, P1, 3, true), (commander, P2, 3, false)],
            "2020-11-10 ruling: P2 damage is noncombat from commander (never Kediss) and does not re-trigger"
        );
        assert!(hits.iter().all(|(src, _, _, _)| *src != kediss));
    }

    // --- Sub-case (b): Hawkeye's Bow ---
    {
        let mut scenario = GameScenario::new_n_player(3, 54);
        scenario.at_phase(Phase::PreCombatMain);

        let bow = scenario
            .add_creature(P0, "Hawkeye's Bow", 0, 0)
            .as_artifact()
            .with_subtypes(vec!["Equipment"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .from_oracle_text_with_keywords(&["Equip"], HAWKEYES_BOW_ORACLE)
            .id();
        let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
        scenario.with_mana_pool(P0, mana_units(&[ManaType::Colorless]));

        let mut runner = scenario.build();
        let equip_idx = runner.state().objects[&bow]
            .abilities
            .iter()
            .position(|a| matches!(a.effect.as_ref(), Effect::Attach { .. }))
            .expect("Hawkeye's Bow must have Equip ability");
        runner
            .activate(bow, equip_idx)
            .target_object(hawk)
            .resolve();
        assert_settled(&runner, "V8b Equip Hawkeye's Bow");
        assert_eq!(
            runner.state().objects[&bow].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(hawk)),
            "reach-guard: Hawkeye's Bow is attached to Healer's Hawk"
        );

        // Declaring Healer's Hawk as attacker taps it, firing Hawkeye's Bow's tap trigger.
        drive_to_declare_attackers(&mut runner);
        let declare = runner
            .declare_attackers(&[(hawk, AttackTarget::Player(P1))])
            .expect("declare equipped Healer's Hawk");
        let mut events = declare.events;
        events.extend(resolve_stack_collecting_events(&mut runner));
        assert_settled(&runner, "V8b Hawkeye's Bow trigger");

        assert_eq!(runner.life(P1), 19);
        assert_eq!(runner.life(P2), 19);
        assert_eq!(
            runner.life(P0),
            22,
            "CR 120.1 + CR 702.15b: P0 gains +2 life from equipped Healer's Hawk's lifelink"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(hawk, P1, 1, false), (hawk, P2, 1, false)]);
        assert!(hits.iter().all(|(src, _, _, _)| *src != bow));
    }
}

// ============================================================================
// V9 — Origin of Thor Chapter III: DamageSource::Target + illegal-target fizzle
// ============================================================================

/// CR 120.1 + CR 601.2c + CR 608.2b:
/// (a) Advancing Origin of Thor to Chapter III prompts for EXACTLY 1 target
///     slot (Vampire Nighthawk, 2/3 lifelink) and deals 2 damage to each
///     opponent with `source_id == nighthawk`, granting P0 +4 lifelink life.
/// (b) If Murder destroys Vampire Nighthawk before Chapter III resolves, the
///     ability deals 0 damage and NEVER falls back to Origin of Thor.
#[test]
fn v9_origin_of_thor_chapter_iii_single_target_slot_and_illegal_target_fizzle() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): legal target Vampire Nighthawk ---
    {
        let mut scenario = GameScenario::new_n_player(3, 55);
        scenario.at_phase(Phase::Upkeep);

        let saga = scenario
            .add_creature(P0, "Origin of Thor", 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Saga"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .from_oracle_text_with_keywords(&[], ORIGIN_OF_THOR_ORACLE)
            .id();
        scenario.with_counter(saga, CounterType::Lore, 2);
        scenario.add_card_to_library_top(P0, "Mountain");
        let nighthawk = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
        let _bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);

        let mut runner = scenario.build();
        // CR 715.3c: entering PreCombatMain adds the 3rd lore counter and triggers Chapter III.
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(
            runner.state().objects[&saga]
                .counters(Reader::Outside)
                .get(&CounterType::Lore)
                .copied()
                .unwrap_or(0),
            3,
            "reach-guard: PreCombatMain turn-based action added the 3rd lore counter"
        );

        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(
                    target_slots.len(),
                    1,
                    "CR 601.2c: Origin of Thor Chapter III must ask for exactly 1 target slot, got {target_slots:?}"
                );
            }
            other => panic!(
                "expected TriggerTargetSelection for Origin of Thor Chapter III, got {other:?}"
            ),
        }

        let select_res = runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(nighthawk)],
            })
            .expect("select Vampire Nighthawk for Chapter III");
        let mut events = select_res.events;
        events.extend(resolve_stack_collecting_events(&mut runner));
        assert_settled(&runner, "V9a Origin of Thor Chapter III");

        assert_eq!(
            runner.life(P1),
            18,
            "Vampire Nighthawk (power 2) deals 2 to P1"
        );
        assert_eq!(
            runner.life(P2),
            18,
            "Vampire Nighthawk (power 2) deals 2 to P2"
        );
        assert_eq!(
            runner.life(P0),
            24,
            "CR 120.1 + CR 702.15b: P0 gains +4 life from Vampire Nighthawk's lifelink"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(
            hits,
            vec![(nighthawk, P1, 2, false), (nighthawk, P2, 2, false)]
        );
        assert!(hits.iter().all(|(src, _, _, _)| *src != saga));
    }

    // --- Sub-case (b): targeted Vampire Nighthawk destroyed in response (CR 608.2b) ---
    {
        let mut scenario = GameScenario::new_n_player(3, 56);
        scenario.at_phase(Phase::Upkeep);

        let saga = scenario
            .add_creature(P0, "Origin of Thor", 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Saga"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .from_oracle_text_with_keywords(&[], ORIGIN_OF_THOR_ORACLE)
            .id();
        scenario.with_counter(saga, CounterType::Lore, 2);
        scenario.add_card_to_library_top(P0, "Mountain");
        let nighthawk = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
        let _bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        for _ in 0..3 {
            scenario.add_basic_land(P1, ManaColor::Black);
        }

        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(
            runner.state().objects[&saga]
                .counters(Reader::Outside)
                .get(&CounterType::Lore)
                .copied()
                .unwrap_or(0),
            3,
            "reach-guard: PreCombatMain turn-based action added the 3rd lore counter"
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
            "reach-guard: Chapter III target prompt surfaced"
        );
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(nighthawk)],
            })
            .expect("select Vampire Nighthawk");
        assert_eq!(runner.state().stack.len(), 1);

        // P1 destroys Vampire Nighthawk with Murder before Chapter III resolves.
        pass_priority_until(&mut runner, P1);
        runner.cast(murder).target_object(nighthawk).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&nighthawk].zone,
            Zone::Graveyard,
            "reach-guard: targeted Nighthawk left the battlefield before Chapter III resolved"
        );

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "V9b illegal target fizzle");

        assert_eq!(
            runner.life(P1),
            20,
            "CR 608.2b: illegal target deals 0 damage"
        );
        assert_eq!(
            runner.life(P2),
            20,
            "CR 608.2b: illegal target deals 0 damage"
        );
        assert_eq!(runner.life(P0), 20, "no lifelink when 0 damage dealt");
        let hits = damage_events_to_players(&events);
        assert!(
            hits.is_empty(),
            "CR 608.2b: fizzled target-sourced DamageEachPlayer must emit zero DamageDealt events, got {hits:?}"
        );
    }
}

// ============================================================================
// Regression — Eshki, Temur's Roar: SpellCast P/T live on stack & countered LKI
// ============================================================================

/// CR 608.2h + CR 400.7: Eshki, Temur's Roar ("Whenever you cast a creature spell,
/// put a +1/+1 counter on Eshki. If that spell's power is 4 or greater, draw a
/// card. If that spell's power is 6 or greater, Eshki deals damage equal to
/// Eshki's power to each opponent.") reads the cast creature spell's power from
/// `Zone::Stack` while live and from stack exit LKI when countered:
/// (a) Casting Colossal Dreadmaw (6/6) live on the stack puts a +1/+1 counter on
///     Eshki (2/2 -> 3/3), draws 1 card, and deals 3 damage to each opponent.
/// (b) When Counterspell counters Colossal Dreadmaw before Eshki's trigger
///     resolves, stack LKI still sees power 6 (>= 4 and >= 6), so Eshki still
///     gets the +1/+1 counter, draws 1 card, and deals 3 damage to each opponent.
#[test]
fn eshki_temurs_roar_reads_cast_creature_spell_power_live_on_stack_and_countered_lki() {
    let db = shared_card_db().expect("integration card fixture must load");

    // --- Sub-case (a): live creature spell on the stack ---
    {
        let mut scenario = GameScenario::new_n_player(3, 57);
        scenario.at_phase(Phase::PreCombatMain);

        let eshki = scenario.add_real_card(P0, "Eshki, Temur's Roar", Zone::Battlefield, db);
        let dreadmaw = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Hand, db);
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Green,
                ManaType::Green,
            ]),
        );

        let mut runner = scenario.build();
        let outcome = runner.cast(dreadmaw).resolve();
        assert_settled(&runner, "Eshki live creature spell on stack");

        assert_eq!(
            runner.state().objects[&dreadmaw].zone,
            Zone::Battlefield,
            "reach-guard: Colossal Dreadmaw resolved onto the battlefield"
        );
        assert_eq!(
            runner.state().objects[&eshki]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Eshki received a +1/+1 counter"
        );
        assert_eq!(
            runner.state().objects[&eshki].power(Reader::Outside),
            Some(3),
            "Eshki is 3/3 after the +1/+1 counter"
        );
        assert_eq!(
            runner.state().players[P0.0 as usize].hand.len(),
            1,
            "CR 608.2h: live spell power 6 >= 4 caused P0 to draw 1 card"
        );
        assert_eq!(
            runner.life(P1),
            17,
            "CR 608.2h: live spell power 6 >= 6 caused Eshki to deal 3 damage to P1"
        );
        assert_eq!(
            runner.life(P2),
            17,
            "CR 608.2h: live spell power 6 >= 6 caused Eshki to deal 3 damage to P2"
        );
        let hits = damage_events_to_players(outcome.events());
        assert_eq!(hits, vec![(eshki, P1, 3, false), (eshki, P2, 3, false)]);
    }

    // --- Sub-case (b): Colossal Dreadmaw countered before Eshki's trigger resolves ---
    {
        let mut scenario = GameScenario::new_n_player(3, 58);
        scenario.at_phase(Phase::PreCombatMain);

        let eshki = scenario.add_real_card(P0, "Eshki, Temur's Roar", Zone::Battlefield, db);
        let dreadmaw = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Hand, db);
        let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Green,
                ManaType::Green,
            ]),
        );
        scenario.with_mana_pool(P1, mana_units(&[ManaType::Blue, ManaType::Blue]));

        let mut runner = scenario.build();
        runner.cast(dreadmaw).commit();
        assert_eq!(
            runner.state().stack.len(),
            2,
            "reach-guard: Colossal Dreadmaw + Eshki trigger are on the stack"
        );

        pass_priority_until(&mut runner, P1);
        runner.cast(counterspell).target_object(dreadmaw).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&dreadmaw].zone,
            Zone::Graveyard,
            "reach-guard: Colossal Dreadmaw was countered into the graveyard"
        );
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Eshki's trigger remains on the stack"
        );

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "Eshki countered creature spell LKI");

        assert_eq!(
            runner.state().objects[&eshki]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Eshki received a +1/+1 counter"
        );
        assert_eq!(
            runner.state().players[P0.0 as usize].hand.len(),
            1,
            "CR 400.7 + CR 608.2h: countered spell stack LKI power 6 >= 4 drew 1 card"
        );
        assert_eq!(
            runner.life(P1),
            17,
            "CR 400.7 + CR 608.2h: countered spell stack LKI power 6 >= 6 dealt 3 to P1"
        );
        assert_eq!(
            runner.life(P2),
            17,
            "CR 400.7 + CR 608.2h: countered spell stack LKI power 6 >= 6 dealt 3 to P2"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(eshki, P1, 3, false), (eshki, P2, 3, false)]);
    }
}

// ============================================================================
// Pyrotechnic Performer — TurnedFaceUp LKI (CR 400.7 + CR 608.2h + CR 702.15c)
// ============================================================================

/// CR 400.7 + CR 608.2h + CR 702.15c + CR 702.37e + CR 708.8 (Pyrotechnic
/// Performer 2024-02-02 ruling): turning a face-down Glacial Stalker (4/5,
/// enchanted with Lifelink) face up via `GameAction::TurnFaceUp` stamps the
/// permanent's battlefield incarnation on `GameEvent::TurnedFaceUp`.
/// (a) Destroyed by Murder before Pyrotechnic Performer's trigger resolves:
///     departed LKI supplies both its power (4, not Performer's 3) and lifelink
///     (+8 life to P0, `source_id == stalker`).
/// (b) Blinked by Cloudshift before Pyrotechnic Performer's trigger resolves:
///     the new incarnation on the battlefield has NO lifelink, yet the trigger
///     reads the old turned-up incarnation's exit LKI and still grants P0 +8 life.
#[test]
fn pyrotechnic_performer_turned_face_up_source_uses_departed_and_blinked_lki() {
    let db = shared_card_db().expect("integration card fixture must load");

    let add_performer = |scenario: &mut GameScenario| -> ObjectId {
        scenario
            .add_creature(P0, "Pyrotechnic Performer", 3, 2)
            .with_subtypes(vec!["Lizard", "Assassin"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text_with_keywords(&["Disguise"], PYROTECHNIC_PERFORMER_ORACLE)
            .id()
    };

    // --- Sub-case (a): turned-up Glacial Stalker pumped by Giant Growth (+3/+3 -> 7/8)
    // then destroyed by Murder before resolution (proving exit power 7, not turn-up power 4) ---
    {
        let mut scenario = GameScenario::new_n_player(3, 59);
        scenario.at_phase(Phase::PreCombatMain);

        let performer = add_performer(&mut scenario);
        let stalker = scenario.add_real_card(P0, "Glacial Stalker", Zone::Hand, db);
        let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
        let giant_growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        // {3} face-down cast + {W} Lifelink + {4}{U} Morph turn-face-up + {G} Giant Growth
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::White,
                ManaType::Green,
            ]),
        );
        for _ in 0..3 {
            scenario.add_basic_land(P1, ManaColor::Black);
        }

        let mut runner = scenario.build();
        runner
            .cast(stalker)
            .casting_variant(CastingVariant::FaceDown)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .resolve();
        assert!(
            runner.state().objects[&stalker].face_down,
            "reach-guard: Glacial Stalker entered face down as a 2/2"
        );
        runner.cast(lifelink_aura).target_object(stalker).resolve();
        assert!(
            runner.state().objects[&stalker]
                .keywords
                .contains(&Keyword::Lifelink),
            "reach-guard: face-down Glacial Stalker has lifelink from Aura"
        );

        let expected_incarnation = runner.state().objects[&stalker].incarnation;
        let flip_res = runner
            .act(GameAction::TurnFaceUp {
                object_id: stalker,
                x: Some(0),
            })
            .expect("turn Glacial Stalker face up via Morph");
        assert!(
            flip_res.events.iter().any(|e| matches!(
                e,
                GameEvent::TurnedFaceUp {
                    object_id,
                    incarnation,
                    zone: Some(Zone::Battlefield),
                } if *object_id == stalker && *incarnation == Some(expected_incarnation)
            )),
            "reach-guard: TurnedFaceUp must stamp battlefield zone and turned-up permanent's incarnation"
        );
        assert!(!runner.state().objects[&stalker].face_down);
        assert_eq!(
            runner.state().objects[&stalker].power(Reader::Outside),
            Some(4)
        );
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Pyrotechnic Performer trigger is on the stack"
        );

        // P0 pumps turned-up Glacial Stalker with Giant Growth (+3/+3 -> 7/8) BEFORE Murder!
        runner.cast(giant_growth).target_object(stalker).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&stalker].power(Reader::Outside),
            Some(7),
            "reach-guard: Giant Growth pumped Glacial Stalker to 7/8 before Murder"
        );
        assert_eq!(runner.state().stack.len(), 1);

        // P1 responds with Murder destroying 7/8 Glacial Stalker before Performer's trigger resolves.
        pass_priority_until(&mut runner, P1);
        runner.cast(murder).target_object(stalker).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(
            runner.state().objects[&stalker].zone,
            Zone::Graveyard,
            "reach-guard: Glacial Stalker died before Pyrotechnic Performer's trigger resolved"
        );
        assert_eq!(runner.state().stack.len(), 1);

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "Pyrotechnic Performer destroyed LKI");

        assert_eq!(
            runner.life(P1),
            13,
            "2024-02-02 ruling + CR 608.2h: departed Glacial Stalker exit LKI power (7, not turn-up 4) deals 7 to P1"
        );
        assert_eq!(runner.life(P2), 13);
        assert_eq!(
            runner.life(P0),
            34,
            "CR 702.15c: departed Glacial Stalker exit LKI lifelink grants +14 life (+7 per opponent)"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(stalker, P1, 7, false), (stalker, P2, 7, false)]);
        assert!(hits.iter().all(|(src, _, _, _)| *src != performer));
    }

    // --- Sub-case (b): turned-up Glacial Stalker blinked by Cloudshift (CR 400.7) ---
    {
        let mut scenario = GameScenario::new_n_player(3, 60);
        scenario.at_phase(Phase::PreCombatMain);

        let performer = add_performer(&mut scenario);
        let stalker = scenario.add_real_card(P0, "Glacial Stalker", Zone::Hand, db);
        let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
        // {3} face-down cast + {W} Lifelink + {4}{U} Morph + {W} Cloudshift
        scenario.with_mana_pool(
            P0,
            mana_units(&[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::White,
                ManaType::White,
            ]),
        );

        let mut runner = scenario.build();
        runner
            .cast(stalker)
            .casting_variant(CastingVariant::FaceDown)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .resolve();
        runner.cast(lifelink_aura).target_object(stalker).resolve();
        assert!(runner.state().objects[&stalker]
            .keywords
            .contains(&Keyword::Lifelink));

        let old_incarnation = runner.state().objects[&stalker].incarnation;
        runner
            .act(GameAction::TurnFaceUp {
                object_id: stalker,
                x: Some(0),
            })
            .expect("turn Glacial Stalker face up via Morph");
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Pyrotechnic Performer trigger is on the stack"
        );

        // P0 blinks Glacial Stalker with Cloudshift; Aura Lifelink falls off and incarnation changes.
        runner.cast(cloudshift).target_object(stalker).commit();
        resolve_top_entry_collecting_events(&mut runner);
        assert_eq!(runner.state().objects[&stalker].zone, Zone::Battlefield);
        assert_ne!(
            runner.state().objects[&stalker].incarnation,
            old_incarnation,
            "reach-guard: Cloudshift created a new incarnation of Glacial Stalker"
        );
        assert!(
            !runner.state().objects[&stalker]
                .keywords
                .contains(&Keyword::Lifelink),
            "reach-guard: new blinked incarnation has NO lifelink"
        );
        assert_eq!(
            runner.state().objects[&lifelink_aura].zone,
            Zone::Graveyard,
            "reach-guard: Aura Lifelink fell off into graveyard"
        );

        let events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "Pyrotechnic Performer blinked LKI");

        assert_eq!(runner.life(P1), 16);
        assert_eq!(runner.life(P2), 16);
        assert_eq!(
            runner.life(P0),
            28,
            "CR 400.7 + CR 608.2h + CR 702.15c: old turned-up incarnation's exit LKI had lifelink (+8 life), not the new blinked object"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(stalker, P1, 4, false), (stalker, P2, 4, false)]);
        assert!(hits.iter().all(|(src, _, _, _)| *src != performer));
    }
}

// ============================================================================
// A-F1 / B-F2 — Ingris Stingerquill: CR 603.3b controller trigger ordering
// ============================================================================

/// CR 603.3b + CR 704.5a + CR 702.15b: Attacking with both Healer's Hawk
/// (lifelink) and Grizzly Bears under Ingris Stingerquill when P1 is at 1 life
/// must surface `WaitingFor::OrderTriggers` for P0 because trigger order
/// materially changes P0's final life total:
/// - Hawk resolves first: Hawk hits P1 (eliminating P1 via CR 704.5a SBA) and
///   P2 -> P0 gains +2 life (life 22); Bears then hits only surviving P2.
/// - Bears resolves first: Bears hits P1 (eliminating P1 via CR 704.5a SBA)
///   and P2 -> Hawk then hits only surviving P2 -> P0 gains +1 life (life 21).
#[test]
fn ingris_simultaneous_attack_triggers_surface_controller_ordering_choice() {
    let db = shared_card_db().expect("integration card fixture must load");

    let run_with_order = |order: Vec<usize>| -> (ObjectId, i32, bool, i32, ObjectId, ObjectId) {
        let mut scenario = GameScenario::new_n_player(3, 63);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 1);

        let _ingris = add_ingris(&mut scenario, P0);
        let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);

        let mut runner = scenario.build();
        drive_to_declare_attackers(&mut runner);
        runner
            .declare_attackers(&[
                (hawk, AttackTarget::Player(P2)),
                (bears, AttackTarget::Player(P2)),
            ])
            .expect("declare Hawk and Bears attacking P2");

        // CR 603.3b: simultaneous Ingris triggers with distinct attackers must
        // surface WaitingFor::OrderTriggers rather than auto-ordering.
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { player, triggers } => {
                assert_eq!(*player, P0, "controller P0 orders simultaneous triggers");
                assert_eq!(
                    triggers.len(),
                    2,
                    "expected 2 simultaneous Ingris triggers, got {triggers:?}"
                );
            }
            other => panic!(
                "CR 603.3b: simultaneous Ingris triggers for Hawk + Bears must surface WaitingFor::OrderTriggers, got {other:?}"
            ),
        }

        runner
            .act(GameAction::OrderTriggers { order })
            .expect("submit controller trigger order");
        assert_eq!(runner.state().stack.len(), 2);

        // Resolve the top trigger first to observe which attacker resolved first.
        let first_events = resolve_top_entry_collecting_events(&mut runner);
        let first_hits = damage_events_to_players(&first_events);
        assert_eq!(
            first_hits.len(),
            2,
            "first-resolving trigger must hit both P1 and P2: {first_hits:?}"
        );
        let first_attacker = first_hits[0].0;
        assert!(
            runner.state().players[P1.0 as usize].is_eliminated,
            "CR 704.5a: P1 at 1 life must be eliminated after the first trigger resolves"
        );

        let second_events = resolve_stack_collecting_events(&mut runner);
        let second_hits = damage_events_to_players(&second_events);
        assert_eq!(
            second_hits.len(),
            1,
            "second-resolving trigger must hit only surviving P2: {second_hits:?}"
        );
        assert_eq!(second_hits[0].1, P2);
        assert_settled(&runner, "Ingris trigger-ordering choice");

        (
            first_attacker,
            runner.life(P0),
            runner.state().players[P1.0 as usize].is_eliminated,
            runner.life(P2),
            hawk,
            bears,
        )
    };

    let (first_a, p0_a, p1_elim_a, p2_a, hawk_a, bears_a) = run_with_order(vec![0, 1]);
    let (first_b, p0_b, p1_elim_b, p2_b, hawk_b, bears_b) = run_with_order(vec![1, 0]);

    assert!(p1_elim_a && p1_elim_b);
    assert_eq!(p2_a, 18);
    assert_eq!(p2_b, 18);
    assert_ne!(
        first_a, first_b,
        "reversing OrderTriggers permutation must reverse which attacker's trigger resolves first"
    );

    let (hawk_first_life, bears_first_life) = if first_a == hawk_a {
        assert_eq!(first_b, bears_b);
        (p0_a, p0_b)
    } else {
        assert_eq!(first_a, bears_a);
        assert_eq!(first_b, hawk_b);
        (p0_b, p0_a)
    };
    assert_eq!(
        hawk_first_life, 22,
        "Hawk resolving first hits both P1 and P2 -> P0 gains +2 lifelink life (22)"
    );
    assert_eq!(
        bears_first_life, 21,
        "Bears resolving first eliminates P1 -> Hawk hits only P2 -> P0 gains +1 lifelink life (21)"
    );
}

// ============================================================================
// A-F2 / B-F1 — Countered Stomp Adventure + Sorcerer Class + Chandra's Phoenix
// ============================================================================

/// CR 716.3 + CR 400.7 + CR 608.2h: Casting Bonecrusher Giant as its Adventure
/// face **Stomp** (red Instant) under Level 3 **Sorcerer Class**, then having P1
/// counter Stomp with **Counterspell**, moves the card to P0's graveyard with
/// its Creature face restored while capturing Stomp's red Instant stack LKI.
/// When Sorcerer Class's Level 3 trigger resolves, Stomp deals 1 red Instant
/// damage to P1, recording `CoreType::Instant` (NOT `CoreType::Creature`) and
/// `ManaColor::Red` on `DamageRecord` and triggering **Chandra's Phoenix** from
/// P0's graveyard back to P0's hand.
#[test]
fn sorcerer_class_countered_stomp_adventure_retains_red_instant_lki_for_chandras_phoenix() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let class = add_sorcerer_class(&mut scenario, P0);
    let phoenix = scenario.add_real_card(P0, "Chandra's Phoenix", Zone::Graveyard, db);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
    let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
    // Level 2 ({U}{R}) + Level 3 ({3}{U}{R}) + Stomp ({1}{R})
    scenario.with_mana_pool(
        P0,
        mana_units(&[
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Red,
        ]),
    );
    scenario.with_mana_pool(P1, mana_units(&[ManaType::Blue, ManaType::Blue]));

    let mut runner = scenario.build();
    let lvl2_idx = level_bar_index(&runner, class, 2);
    let lvl3_idx = level_bar_index(&runner, class, 3);
    runner.activate(class, lvl2_idx).resolve();
    runner.activate(class, lvl3_idx).resolve();
    assert_eq!(runner.state().objects[&class].class_level, Some(3));

    // P0 casts Bonecrusher Giant as Adventure spell Stomp targeting P1.
    runner
        .cast(giant)
        .adventure_face(false)
        .target_player(P1)
        .commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach-guard: Stomp + Sorcerer Class Level 3 trigger are on the stack"
    );

    // P1 responds with Counterspell targeting Stomp.
    pass_priority_until(&mut runner, P1);
    runner.cast(counterspell).target_object(giant).commit();
    resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Graveyard,
        "reach-guard: countered Stomp moved to P0's graveyard"
    );
    assert!(
        runner.state().objects[&giant]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach-guard: CR 716.4 restored Bonecrusher Giant's Creature face in the graveyard"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Sorcerer Class Level 3 trigger remains on the stack"
    );

    // Resolve Sorcerer Class Level 3 trigger + any resulting Chandra's Phoenix trigger.
    let events = resolve_stack_collecting_events(&mut runner);
    assert_settled(
        &runner,
        "Countered Stomp + Sorcerer Class + Chandra's Phoenix",
    );

    assert_eq!(
        runner.life(P1),
        19,
        "countered Stomp deals 1 red Instant damage to P1 via Sorcerer Class Level 3"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(hits, vec![(giant, P1, 1, false)]);

    // Verify DamageRecord snapshot captured Stomp's stack LKI (Red Instant, NOT Creature).
    let record = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .find(|r| r.source_id == giant && r.target == TargetRef::Player(P1))
        .expect("DamageRecord for countered Stomp must be recorded");
    assert!(
        record.source_core_types.contains(&CoreType::Instant),
        "CR 716.3 + CR 608.2h: DamageRecord must snapshot Stomp's stack CoreType::Instant, got {:?}",
        record.source_core_types
    );
    assert!(
        !record.source_core_types.contains(&CoreType::Creature),
        "CR 716.3: DamageRecord must NOT read Bonecrusher Giant's graveyard Creature face, got {:?}",
        record.source_core_types
    );
    assert!(
        record.source_colors.contains(&ManaColor::Red),
        "DamageRecord must snapshot Stomp's Red color, got {:?}",
        record.source_colors
    );

    // The count names Stomp, and has no picture: the zone change recorded the Giant's face.
    let departure = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .filter_map(|change| change.trigger_source_context.as_ref())
        .find(|context| {
            context.identity.reference.object_id == giant
                && Some(context.identity.reference.incarnation) == record.source_incarnation
        })
        .expect("Stomp's zone change is recorded");
    assert_eq!(departure.lki.name, "Bonecrusher Giant", "reach-guard");
    assert!(departure.printed_ref.is_some(), "reach-guard");
    let tally = runner.state().damage_tally.get().as_ref();
    let [row] = tally.expect("a hit was counted").cards.as_slice() else {
        panic!("one card dealt damage, got {tally:?}");
    };
    assert_eq!(
        (row.player, row.card.name.as_str(), row.damage),
        (P0, "Stomp", 1)
    );
    assert_eq!(row.card.printed_ref, None);

    // Chandra's Phoenix observed red Instant damage to an opponent and returned to P0's hand!
    assert_eq!(
        runner.state().objects[&phoenix].zone,
        Zone::Hand,
        "Chandra's Phoenix must trigger from Stomp's red Instant LKI damage and return to P0's hand"
    );
}

// ============================================================================
// A-F3 / B-F5 — Pain for All: DamageSource::EventTarget (damaged enchanted creature)
// ============================================================================

/// CR 120.1 + CR 608.2k + CR 702.15b: When **Vampire Nighthawk** (2/3 flying,
/// deathtouch, lifelink) enchanted by **Pain for All** is dealt 2 damage by an
/// opponent's **Shock**, Pain for All's `DamageReceived` trigger attributes the
/// outgoing 2 noncombat damage to each opponent to **Vampire Nighthawk**
/// (`DamageSource::EventTarget`) — NEVER to Shock and NEVER to Pain for All —
/// granting P0 +2 lifelink life per opponent (+4 total).
#[test]
fn pain_for_all_attributes_outgoing_damage_to_damaged_enchanted_creature() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 64);
    scenario.at_phase(Phase::PreCombatMain);

    let nighthawk = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let pain_for_all = scenario.add_real_card(P0, "Pain for All", Zone::Hand, db);
    // Neutral target for Pain for All's ETB trigger so P1/P2 life totals remain clean.
    let slug = scenario.add_real_card(P1, "Catacomb Slug", Zone::Battlefield, db);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        mana_units(&[ManaType::Colorless, ManaType::Colorless, ManaType::Red]),
    );
    scenario.with_mana_pool(P1, mana_units(&[ManaType::Red]));

    let mut runner = scenario.build();
    // Cast Pain for All targeting Vampire Nighthawk, then resolve its ETB trigger targeting Catacomb Slug.
    runner.cast(pain_for_all).target_object(nighthawk).commit();
    resolve_top_entry_collecting_events(&mut runner);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(slug)],
            })
            .expect("select Catacomb Slug for Pain for All ETB");
    }
    resolve_stack_collecting_events(&mut runner);
    assert_settled(&runner, "Pain for All attached to Vampire Nighthawk");
    assert_eq!(
        runner.state().objects[&pain_for_all].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(nighthawk))
    );

    let p0_before = runner.life(P0);
    let p1_before = runner.life(P1);
    let p2_before = runner.life(P2);

    // P1 casts Shock targeting Vampire Nighthawk (2/3 survives with 2 damage marked).
    pass_priority_until(&mut runner, P1);
    let shock_outcome = runner.cast(shock).target_object(nighthawk).resolve();
    assert_settled(&runner, "Shock + Pain for All DamageReceived trigger");

    assert_eq!(
        runner.state().objects[&nighthawk].zone,
        Zone::Battlefield,
        "reach-guard: 2/3 Vampire Nighthawk survived 2 damage from Shock"
    );
    assert_eq!(runner.life(P1), p1_before - 2, "P1 takes 2 from Nighthawk");
    assert_eq!(runner.life(P2), p2_before - 2, "P2 takes 2 from Nighthawk");
    assert_eq!(
        runner.life(P0),
        p0_before + 4,
        "CR 120.1 + CR 702.15b: P0 gains +4 lifelink life (+2 per opponent) from Vampire Nighthawk"
    );

    let hits = damage_events_to_players(shock_outcome.events());
    assert_eq!(
        hits,
        vec![(nighthawk, P1, 2, false), (nighthawk, P2, 2, false)],
        "CR 120.1: Pain for All must attribute outgoing damage to Vampire Nighthawk (never Shock and never Pain for All), got {hits:?}"
    );
    assert!(
        hits.iter()
            .all(|(src, _, _, _)| *src != shock && *src != pain_for_all),
        "neither Shock nor Pain for All may be attributed as the damage source"
    );
}

/// CR 400.7 + CR 608.2h + CR 702.15c (F1 regression):
/// P0 controls **Grizzly Bears** enchanted with both **Pain for All** and
/// **Lifelink**, plus **Pyrohemia**.
/// 1. Pyrohemia deals 1 damage to Bears (incarnation 1, with Lifelink), stacking
///    Pain for All's trigger.
/// 2. With Pain for All's trigger still on the stack, P0 casts **Cloudshift** on
///    Bears — Bears becomes incarnation 2 and both Auras fall off (no Lifelink).
/// 3. Still before Pain for All's trigger resolves, P0 activates the SAME
///    Pyrohemia again, dealing 1 noncombat damage to Bears (incarnation 2) — an
///    identical `(source_incarnation, target_id, amount=1, is_combat=false)`
///    entry in `damage_dealt_this_turn`.
/// 4. Resolving Pain for All's pending trigger MUST read `target_incarnation`
///    stamped directly on its firing `GameEvent::DamageDealt` (incarnation 1),
///    not reverse-scan `damage_dealt_this_turn` (which would pick incarnation 2),
///    and therefore grant P0 +1 lifelink life from incarnation 1's exit LKI.
#[test]
fn pain_for_all_preserves_first_damaged_incarnation_across_cloudshift_and_identical_repeat_hit() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let pyrohemia = scenario.add_real_card(P0, "Pyrohemia", Zone::Battlefield, db);
    let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
    let pain_for_all = scenario.add_real_card(P0, "Pain for All", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    // Neutral target for Pain for All's ETB trigger so P1 life stays clean.
    let slug = scenario.add_real_card(P1, "Catacomb Slug", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana_units(&[
            ManaType::White,     // Lifelink
            ManaType::Colorless, // Pain for All
            ManaType::Colorless,
            ManaType::Red,
            ManaType::Red,   // Pyrohemia #1
            ManaType::White, // Cloudshift
            ManaType::Red,   // Pyrohemia #2
        ]),
    );

    let mut runner = scenario.build();

    // Enchant Grizzly Bears with Pain for All, then Lifelink. The enters trigger's
    // damage to Catacomb Slug is dealt before Bears has lifelink, so it gains no life.
    runner.cast(pain_for_all).target_object(bears).commit();
    resolve_top_entry_collecting_events(&mut runner);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(slug)],
            })
            .expect("select Catacomb Slug for Pain for All ETB");
    }
    resolve_stack_collecting_events(&mut runner);
    runner.cast(lifelink_aura).target_object(bears).resolve();
    assert_settled(&runner, "Pain for All + Lifelink attached to Bears");

    let first_incarnation = runner.state().objects[&bears].incarnation;
    assert!(
        runner.state().objects[&bears]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: Grizzly Bears incarnation 1 must have Lifelink"
    );

    // 1. Activate Pyrohemia ({R}: 1 damage to each creature and each player)
    //    and resolve ONLY Pyrohemia's activation so Pain for All's trigger stays stacked.
    runner
        .act(GameAction::ActivateAbility {
            source_id: pyrohemia,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Pyrohemia #1");
    let pyro1_events = resolve_top_entry_collecting_events(&mut runner);
    assert!(
        pyro1_events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(t),
                amount: 1,
                is_combat: false,
                target_incarnation: Some(inc),
                ..
            } if *source_id == pyrohemia && *t == bears && *inc == first_incarnation
        )),
        "CR 400.7: first Pyrohemia hit must stamp target_incarnation == first_incarnation, got {pyro1_events:?}"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Pain for All's trigger is pending on the stack"
    );
    assert_eq!(runner.life(P0), 19);
    assert_eq!(runner.life(P1), 19);

    // 2. Cloudshift Grizzly Bears while Pain for All's trigger is still on the stack.
    runner.cast(cloudshift).target_object(bears).commit();
    resolve_top_entry_collecting_events(&mut runner);
    let second_incarnation = runner.state().objects[&bears].incarnation;
    assert_ne!(
        second_incarnation, first_incarnation,
        "CR 400.7: Cloudshift must advance Grizzly Bears to a new incarnation"
    );
    assert!(
        !runner.state().objects[&bears]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: blinked Grizzly Bears (incarnation 2) has NO Lifelink"
    );
    assert_eq!(runner.state().objects[&lifelink_aura].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&pain_for_all].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: original Pain for All trigger is still pending on the stack"
    );

    // 3. Activate the SAME Pyrohemia again for 1 damage to Bears (incarnation 2),
    //    producing an identical (source_incarnation, target_id, amount=1, is_combat=false)
    //    ledger entry that would shadow incarnation 1 under a reverse ledger scan.
    runner
        .act(GameAction::ActivateAbility {
            source_id: pyrohemia,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Pyrohemia #2");
    let pyro2_events = resolve_top_entry_collecting_events(&mut runner);
    assert!(
        pyro2_events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(t),
                amount: 1,
                is_combat: false,
                target_incarnation: Some(inc),
                ..
            } if *source_id == pyrohemia && *t == bears && *inc == second_incarnation
        )),
        "reach-guard: second Pyrohemia hit stamped target_incarnation == second_incarnation"
    );
    let bears_records: Vec<Option<u64>> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|r| {
            r.source_id == pyrohemia
                && r.target == TargetRef::Object(bears)
                && r.amount == 1
                && !r.is_combat
        })
        .map(|r| r.target_incarnation)
        .collect();
    assert_eq!(
        bears_records,
        vec![Some(first_incarnation), Some(second_incarnation)],
        "reach-guard: both incarnations share the exact same Pyrohemia damage key in damage_dealt_this_turn"
    );
    assert_eq!(runner.life(P0), 18);
    assert_eq!(runner.life(P1), 18);

    // 4. Resolve the pending Pain for All trigger: MUST attribute to first_incarnation
    //    (which had Lifelink!), dealing 1 to P1 (18 -> 17) and gaining P0 +1 life (18 -> 19).
    let trigger_events = resolve_stack_collecting_events(&mut runner);
    assert_settled(
        &runner,
        "Pain for All trigger after Cloudshift + repeat hit",
    );
    assert_eq!(runner.life(P1), 17, "P1 takes 1 damage from Bears");
    assert_eq!(
        runner.life(P0),
        19,
        "CR 400.7 + CR 608.2h + CR 702.15c: Pain for All must read first_incarnation's LKI (Lifelink -> +1 life), not incarnation 2"
    );
    assert!(
        trigger_events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt {
                source_id,
                source_incarnation: Some(src_inc),
                target: TargetRef::Player(P1),
                amount: 1,
                is_combat: false,
                ..
            } if *source_id == bears && *src_inc == first_incarnation
        )),
        "CR 400.7: outgoing Pain for All damage must carry first_incarnation, got {trigger_events:?}"
    );
}

// ============================================================================
// B-F6 — The Creation of Avacyn Ch II exile reveal vs Pyrotechnic Performer
// ============================================================================

/// CR 109.2: Turning an exiled card face up via **The Creation of
/// Avacyn** Chapter II emits `GameEvent::TurnedFaceUp { zone: Some(Zone::Exile), .. }`
/// and must NOT trigger **Pyrotechnic Performer** ("Whenever this creature or
/// another creature you control is turned face up"), while turning a face-down
/// creature on the battlefield face up STILL emits `zone: Some(Zone::Battlefield)`
/// and triggers Pyrotechnic Performer.
#[test]
fn pyrotechnic_performer_ignores_creation_of_avacyn_exile_reveal_but_fires_on_battlefield_flip() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _performer = scenario
        .add_creature(P0, "Pyrotechnic Performer", 3, 2)
        .with_subtypes(vec!["Lizard", "Assassin"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .from_oracle_text_with_keywords(&["Disguise"], PYROTECHNIC_PERFORMER_ORACLE)
        .id();
    let saga = scenario.add_real_card(P0, "The Creation of Avacyn", Zone::Hand, db);
    let stalker = scenario.add_real_card(P0, "Glacial Stalker", Zone::Hand, db);
    // Filler cards so neither player decks out across the turn cycle; Bears is the only creature in library.
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "Swamp");
        scenario.add_card_to_library_top(P1, "Swamp");
    }
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    // {1}{B}{B} for The Creation of Avacyn
    scenario.with_mana_pool(
        P0,
        mana_units(&[ManaType::Colorless, ManaType::Black, ManaType::Black]),
    );
    // Lands for next turn's {3} face-down cast + {4}{U} Morph flip.
    for _ in 0..8 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }

    let mut runner = scenario.build();

    // Cast The Creation of Avacyn -> Chapter I searches library and exiles Grizzly Bears face down.
    runner.cast(saga).commit();
    resolve_top_entry_collecting_events(&mut runner);
    // Drain until SearchChoice, then pick Grizzly Bears explicitly.
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::SearchChoice { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![bears] })
                    .expect("exile Grizzly Bears face down with Chapter I");
                break;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt waiting for Chapter I search: {other:?}"),
        }
    }
    resolve_stack_collecting_events(&mut runner);
    assert_settled(&runner, "Creation of Avacyn Chapter I");
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert!(
        runner.state().objects[&bears].face_down,
        "reach-guard: Grizzly Bears is exiled face down"
    );

    // Advance across P0's turn and P1's turn to P0's next PreCombatMain (Chapter II triggers!).
    let mut ch2_events = Vec::new();
    let start_turn = runner.state().turn_number;
    for _ in 0..256 {
        if runner.state().active_player == P0
            && runner.state().turn_number > start_turn
            && runner.state().phase == Phase::PreCombatMain
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let res = runner.act(GameAction::PassPriority).expect("pass priority");
                ch2_events.extend(res.events);
            }
            WaitingFor::DeclareAttackers { .. } => {
                let res = runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
                ch2_events.extend(res.events);
            }
            WaitingFor::DiscardToHandSize { cards, count, .. } => {
                let res = runner
                    .act(GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    })
                    .expect("discard to hand size");
                ch2_events.extend(res.events);
            }
            other => panic!("unexpected prompt advancing to Chapter II: {other:?}"),
        }
    }

    // Chapter II turned Grizzly Bears face up in Exile and cost P0 2 life (MV of Bears).
    assert!(
        ch2_events.iter().any(|e| matches!(
            e,
            GameEvent::TurnedFaceUp {
                object_id,
                zone: Some(Zone::Exile),
                ..
            } if *object_id == bears
        )),
        "reach-guard: Creation of Avacyn Chapter II must emit TurnedFaceUp with zone: Some(Zone::Exile)"
    );
    assert!(
        !runner.state().objects[&bears].face_down,
        "reach-guard: Grizzly Bears is now face up in Exile"
    );
    assert!(
        runner.life(P0) < 20,
        "reach-guard: Creation of Avacyn Chapter II resolved its creature life-loss follow-up (life={})",
        runner.life(P0)
    );
    assert_eq!(
        runner.life(P1),
        20,
        "CR 109.2: turning an exiled card face up must NOT trigger Pyrotechnic Performer"
    );
    assert!(
        damage_events_to_players(&ch2_events).is_empty(),
        "zero Pyrotechnic Performer damage may fire from exile reveal"
    );

    // Paired positive reach-guard: turning a face-down creature on the BATTLEFIELD face up
    // STILL triggers Pyrotechnic Performer.
    runner
        .cast(stalker)
        .casting_variant(CastingVariant::FaceDown)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    let flip_res = runner
        .act(GameAction::TurnFaceUp {
            object_id: stalker,
            x: Some(0),
        })
        .expect("turn Glacial Stalker face up on battlefield");
    assert!(
        flip_res.events.iter().any(|e| matches!(
            e,
            GameEvent::TurnedFaceUp {
                object_id,
                zone: Some(Zone::Battlefield),
                ..
            } if *object_id == stalker
        )),
        "battlefield flip must emit TurnedFaceUp with zone: Some(Zone::Battlefield)"
    );
    let flip_events = resolve_stack_collecting_events(&mut runner);
    assert_settled(
        &runner,
        "Pyrotechnic Performer battlefield flip reach-guard",
    );
    assert_eq!(
        runner.life(P1),
        16,
        "reach-guard: battlefield TurnFaceUp still triggers Pyrotechnic Performer for 4 damage"
    );
    assert_eq!(
        damage_events_to_players(&flip_events),
        vec![(stalker, P1, 4, false)]
    );
}

// ============================================================================
// A-F11 / B-F11 — Super State: OpponentOtherThanTriggering + enchanted creature source
// ============================================================================

/// CR 120.1 + CR 603.2c + CR 702.15b: Enchanting **Healer's Hawk** (lifelink)
/// with **Super State** (base P/T 9/9, flying, first strike, trample, haste)
/// and attacking P1 alongside unenchanted **Grizzly Bears** (2/2):
/// - Healer's Hawk's 9 combat damage to P1 triggers Super State, causing
///   **Healer's Hawk** (NOT Super State) to deal 9 noncombat damage to P2 ONLY,
///   granting P0 lifelink life from BOTH the 9 combat damage to P1 AND the 9
///   noncombat damage to P2 (+18 total -> P0 = 38).
/// - Unenchanted Grizzly Bears deals 2 combat damage to P1 with ZERO Super State
///   trigger and zero noncombat damage to P2.
#[test]
fn super_state_attributes_other_opponent_damage_to_enchanted_creature_not_aura() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 65);
    scenario.at_phase(Phase::PreCombatMain);

    let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let super_state = scenario.add_real_card(P0, "Super State", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_units(&[ManaType::Colorless; 7]));

    let mut runner = scenario.build();
    runner.cast(super_state).target_object(hawk).resolve();
    assert_settled(&runner, "cast Super State onto Healer's Hawk");
    assert_eq!(
        runner.state().objects[&super_state].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(hawk))
    );
    assert_eq!(
        runner.state().objects[&hawk].power(Reader::Outside),
        Some(9),
        "reach-guard: Super State sets enchanted Healer's Hawk to 9/9"
    );

    drive_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[
            (hawk, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ])
        .expect("declare enchanted Hawk and unenchanted Bears attacking P1");

    // Advance through unblocked first-strike + regular combat damage and drain Super State's trigger.
    let mut events = Vec::new();
    for _ in 0..64 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let res = runner.act(GameAction::PassPriority).expect("pass priority");
                events.extend(res.events);
            }
            WaitingFor::DeclareBlockers { .. } => {
                let res = runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers");
                events.extend(res.events);
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let res = runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
                events.extend(res.events);
            }
            other => panic!("unexpected prompt during Super State combat: {other:?}"),
        }
    }
    assert_settled(&runner, "Super State combat + trigger");

    assert_eq!(
        runner.life(P1),
        9,
        "P1 takes 9 combat from enchanted Hawk + 2 combat from Bears, 0 from Super State trigger"
    );
    assert_eq!(
        runner.life(P2),
        11,
        "P2 takes 9 noncombat from enchanted Hawk via Super State, 0 from unenchanted Bears"
    );
    assert_eq!(
        runner.life(P0),
        38,
        "CR 120.1 + CR 702.15b: P0 gains +9 (Hawk combat to P1) + +9 (Hawk noncombat to P2) = +18 lifelink life"
    );

    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits,
        vec![
            (hawk, P1, 9, true),
            (hawk, P2, 9, false),
            (bears, P1, 2, true),
        ],
        "expected Hawk combat->P1 (9), Hawk Super State noncombat->P2 (9), Bears combat->P1 (2), got {hits:?}"
    );
    assert!(
        hits.iter().all(|(src, _, _, _)| *src != super_state),
        "Super State Aura must never be attributed as the damage source"
    );
    assert!(
        !hits
            .iter()
            .any(|&(src, _, _, combat)| src == bears && !combat),
        "unenchanted Grizzly Bears must never fire Super State"
    );
}

// ============================================================================
// Arcbond — DamageAll with DamageSource::EventTarget excludes self (`Another`)
// and attributes damage to the damaged creature without re-triggering
// ============================================================================

/// CR 120.1 + CR 120.2b + CR 702.15b: Casting **Arcbond** targeting **Vampire
/// Nighthawk** (2/3 lifelink) and then casting **Shock** (2 damage) on Nighthawk:
/// - `DamageAll { target: Creature[Another], player_filter: All, damage_source: Some(EventTarget) }`
///   rebinds `FilterContext::source_id` to Nighthawk BEFORE enumerating `Another`,
///   so Nighthawk does NOT deal damage to itself (stays at 2 marked damage, never
///   dies to self-damage, and never re-triggers Arcbond).
/// - Nighthawk deals 2 noncombat damage to each OTHER creature (Grizzly Bears dies
///   from 2 damage) and to each player (P0 and P1), attributed to **Vampire Nighthawk**
///   (never Arcbond, never Shock), so Nighthawk's lifelink gains P0 life for every
///   recipient (2 to Bears + 2 to P0 + 2 to P1 = +6 life, net P0 life 20 - 2 + 6 = 24).
#[test]
fn arcbond_attributes_damage_to_damaged_creature_and_excludes_self_from_another() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nighthawk = s.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let arcbond = s.add_real_card(P0, "Arcbond", Zone::Hand, db);
    let shock = s.add_real_card(P0, "Shock", Zone::Hand, db);
    s.with_mana_pool(P0, mana_units(&[ManaType::Red; 4]));

    let mut runner = s.build();
    runner.cast(arcbond).target_object(nighthawk).resolve();
    assert_settled(&runner, "Arcbond resolution");

    let out = runner.cast(shock).target_object(nighthawk).resolve();
    assert_settled(&runner, "Shock + Arcbond delayed trigger");

    // Nighthawk took ONLY Shock's 2 damage (never self-damaged by Arcbond's `Another`).
    assert_eq!(
        runner.state().objects[&nighthawk].zone,
        Zone::Battlefield,
        "CR 120.1: Arcbond's FilterProp::Another must exclude Nighthawk so it does not deal 2 to itself and die"
    );
    assert_eq!(
        runner.state().objects[&nighthawk].damage_marked(Reader::Outside),
        2,
        "Nighthawk must have exactly Shock's 2 damage marked (zero self-damage, zero re-trigger)"
    );
    // Grizzly Bears took 2 noncombat damage from Nighthawk (deathtouch/lethal) and died.
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "Arcbond must deal 2 damage from Nighthawk to Grizzly Bears, destroying it"
    );
    // Both players took 2 damage from Nighthawk; Nighthawk has lifelink (2 to Bears + 2 to P0 + 2 to P1 = +6 life).
    assert_eq!(
        runner.life(P1),
        18,
        "P1 takes 2 damage from Nighthawk via Arcbond"
    );
    assert_eq!(
        runner.life(P0),
        24,
        "CR 120.1 + CR 702.15b: P0 takes 2 from Nighthawk and gains +6 lifelink (Bears + P0 + P1)"
    );

    let arcbond_hits: Vec<(ObjectId, TargetRef, u32)> = out
        .events()
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } if *source_id != shock => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        arcbond_hits.len(),
        3,
        "Arcbond must emit exactly 3 noncombat hits (Bears, P0, P1) with zero self-hit on Nighthawk, got {arcbond_hits:?}"
    );
    assert!(
        arcbond_hits
            .iter()
            .all(|(src, target, amt)| *src == nighthawk
                && *amt == 2
                && *target != TargetRef::Object(nighthawk)),
        "every Arcbond hit must attribute to Nighthawk, deal 2, and never hit Nighthawk itself: {arcbond_hits:?}"
    );
}

/// CR 400.7 + CR 608.2h + CR 120.1: If the Arcbonded creature (**Vampire Nighthawk**,
/// 2/3 deathtouch lifelink) is dealt 2 damage by **Shock** and then flickered with
/// **Cloudshift** BEFORE Arcbond's delayed trigger resolves, the returned Nighthawk
/// is a brand-new object (new incarnation, CR 400.7):
/// - `FilterProp::Another` ("each other creature") must NOT exclude the returned
///   new incarnation of Nighthawk.
/// - Departed Nighthawk's LKI deals 2 noncombat deathtouch+lifelink damage to
///   **Grizzly Bears**, the **returned Nighthawk**, **P0**, and **P1** (4 hits total,
///   +8 lifelink life -> P0 = 20 - 2 + 8 = 26; P1 = 18; both Bears and the returned
///   Nighthawk die to deathtouch damage).
#[test]
fn arcbond_flickered_creature_is_new_object_and_takes_damage_from_departed_incarnation() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nighthawk = s.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let arcbond = s.add_real_card(P0, "Arcbond", Zone::Hand, db);
    let shock = s.add_real_card(P0, "Shock", Zone::Hand, db);
    let cloudshift = s.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        mana_units(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::White,
        ]),
    );

    let mut runner = s.build();
    let old_incarnation = runner.state().objects[&nighthawk].incarnation;

    runner.cast(arcbond).target_object(nighthawk).resolve();
    assert_settled(&runner, "Arcbond resolution");

    // Cast Shock on Nighthawk; let ONLY Shock resolve so Arcbond's delayed trigger
    // sits on the stack while P0 holds priority.
    runner.cast(shock).target_object(nighthawk).commit();
    resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Arcbond's delayed trigger must be pending on the stack before Cloudshift"
    );

    // Respond with Cloudshift targeting Nighthawk; let Cloudshift resolve so
    // Nighthawk returns as a brand-new CR 400.7 incarnation BEFORE Arcbond resolves.
    runner.cast(cloudshift).target_object(nighthawk).commit();
    resolve_top_entry_collecting_events(&mut runner);
    let new_incarnation = runner.state().objects[&nighthawk].incarnation;
    assert_ne!(
        new_incarnation, old_incarnation,
        "CR 400.7: Cloudshift must create a new incarnation for Nighthawk"
    );
    assert_eq!(
        runner.state().objects[&nighthawk].zone,
        Zone::Battlefield,
        "returned Nighthawk is on the battlefield when Arcbond's trigger resolves"
    );

    // Now resolve ONLY the pending Arcbond delayed trigger from Shock.
    // (Using `resolve_top_entry_collecting_events` isolates `DamageAll`'s CR 400.7
    // `FilterProp::Another` exclusion from the pre-existing `CreateDelayedTrigger`
    // `SpecificObject` bare-ID matching when the returned creature takes damage.)
    let events = resolve_top_entry_collecting_events(&mut runner);

    let arcbond_hits: Vec<(ObjectId, TargetRef, u32)> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        arcbond_hits.len(),
        4,
        "CR 400.7: departed Nighthawk must hit Bears, the NEW returned Nighthawk, P0, and P1 (4 hits), got {arcbond_hits:?}"
    );
    assert!(
        arcbond_hits
            .iter()
            .any(|(src, target, amt)| *src == nighthawk
                && *target == TargetRef::Object(nighthawk)
                && *amt == 2),
        "CR 400.7: returned Nighthawk is a distinct 'other creature' and must be dealt 2 damage: {arcbond_hits:?}"
    );
    assert!(
        arcbond_hits
            .iter()
            .all(|(src, _, amt)| *src == nighthawk && *amt == 2),
        "every Arcbond hit must attribute to departed Nighthawk for 2 damage: {arcbond_hits:?}"
    );
    assert_eq!(
        runner.state().objects[&nighthawk].zone,
        Zone::Graveyard,
        "returned Nighthawk dies to 2 deathtouch damage from departed Nighthawk's LKI"
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "Grizzly Bears dies to 2 damage from departed Nighthawk's LKI"
    );
    assert_eq!(runner.life(P1), 18, "P1 takes 2 damage");
    assert_eq!(
        runner.life(P0),
        26,
        "CR 400.7 + CR 702.15c: P0 takes 2 and gains +8 lifelink from departed Nighthawk LKI (Bears + returned Nighthawk + P0 + P1)"
    );
}

/// CR 120.1 + CR 120.2b + CR 603.7b + CR 702.15b: Released v0.138.0 saves
/// exported with Arcbond's delayed trigger pending on the stack (and still
/// registered in `delayed_triggers` for the rest of the turn) omit
/// `damage_source` on `DamageAll` and `target_incarnation` on `DamageDealt`.
/// Restoring through `TrustedGameStateEnvelope` must recover
/// `DamageSource::EventTarget` on BOTH the stacked copy and the registered
/// delayed trigger so Vampire Nighthawk survives the first firing at 2 marked
/// damage while granting P0 +4 lifelink life, and a second firing later in the
/// same turn also attributes damage to Nighthawk.
#[test]
fn v0138_arcbond_trusted_save_restores_stacked_and_delayed_damage_source() {
    use engine::types::ability::DamageSource;
    use engine::types::game_state::{StackEntryKind, TrustedGameStateEnvelope};

    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nighthawk = s.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let arcbond = s.add_real_card(P0, "Arcbond", Zone::Hand, db);
    let shock_1 = s.add_real_card(P0, "Shock", Zone::Hand, db);
    let shock_2 = s.add_real_card(P0, "Shock", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        mana_units(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
        ]),
    );

    let mut runner = s.build();
    let nighthawk_inc = runner.state().objects[&nighthawk].incarnation;

    // 1. Resolve Arcbond targeting Vampire Nighthawk.
    runner.cast(arcbond).target_object(nighthawk).resolve();
    assert_settled(&runner, "Arcbond resolution");
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: Arcbond registered one non-one-shot delayed trigger"
    );

    // 2. Resolve Shock #1 targeting Nighthawk, stopping with Arcbond's delayed
    // trigger pending on the stack while P0 holds priority.
    runner.cast(shock_1).target_object(nighthawk).commit();
    resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach-guard: Arcbond's delayed trigger is pending on the stack"
    );
    assert_eq!(
        runner.state().objects[&nighthawk].damage_marked(Reader::Outside),
        2,
        "reach-guard: Shock marked 2 damage on Nighthawk"
    );

    // 3. Export through the released writer (`TrustedGameStateEnvelope`) and
    // strip the v0.139 fields (`damage_source` on stacked + delayed + card
    // definitions, and `target_incarnation` on `DamageDealt`) to reproduce the
    // exact v0.138.0 wire snapshot.
    let envelope = TrustedGameStateEnvelope::capture(runner.state().clone());
    let mut raw = serde_json::to_value(&envelope).expect("trusted envelope serializes");

    let stack_effect = raw["state"]["stack"][0]["kind"]["data"]["ability"]["effect"]
        .as_object_mut()
        .expect("stacked Arcbond ability effect must be a JSON object");
    assert!(
        stack_effect.remove("damage_source").is_some(),
        "reach-guard: live stacked Arcbond DamageAll carried damage_source before stripping"
    );

    let trigger_event_data = raw["state"]["stack"][0]["kind"]["data"]["trigger_event"]["data"]
        .as_object_mut()
        .expect("stacked Arcbond trigger_event must be a JSON object");
    assert!(
        trigger_event_data.remove("target_incarnation").is_some(),
        "reach-guard: live DamageDealt carried target_incarnation before stripping"
    );

    let delayed_effect = raw["state"]["delayed_triggers"][0]["ability"]["effect"]
        .as_object_mut()
        .expect("registered delayed trigger effect must be a JSON object");
    assert!(
        delayed_effect.remove("damage_source").is_some(),
        "reach-guard: live registered delayed Arcbond carried damage_source before stripping"
    );

    let arcbond_key = arcbond.0.to_string();
    let card_delayed_effect = raw["state"]["objects"][&arcbond_key]["abilities"][0]["sub_ability"]
        ["effect"]["effect"]["effect"]
        .as_object_mut()
        .expect("Arcbond card object ability definition must be a JSON object");
    assert!(
        card_delayed_effect.remove("damage_source").is_some(),
        "reach-guard: live Arcbond card definition carried damage_source before stripping"
    );

    // 4. Restore through the shared trusted-envelope path.
    let restored: TrustedGameStateEnvelope =
        serde_json::from_value(raw).expect("v0.138.0 Arcbond trusted save must restore cleanly");
    let restored_state = restored.into_game_state();

    match &restored_state.stack[0].kind {
        StackEntryKind::TriggeredAbility {
            ability,
            trigger_event:
                Some(GameEvent::DamageDealt {
                    target_incarnation, ..
                }),
            ..
        } => {
            assert!(
                matches!(
                    ability.effect,
                    engine::types::ability::Effect::DamageAll {
                        damage_source: Some(DamageSource::EventTarget),
                        ..
                    }
                ),
                "restored stacked Arcbond must recover DamageSource::EventTarget"
            );
            assert_eq!(
                *target_incarnation,
                Some(nighthawk_inc),
                "restored DamageDealt must stamp Nighthawk's exact incarnation"
            );
        }
        other => panic!("expected restored TriggeredAbility with DamageDealt, got {other:?}"),
    }
    assert!(
        matches!(
            restored_state.delayed_triggers[0].ability.effect,
            engine::types::ability::Effect::DamageAll {
                damage_source: Some(DamageSource::EventTarget),
                ..
            }
        ),
        "restored registered delayed Arcbond must also recover DamageSource::EventTarget"
    );

    // 5. Resolve the first firing from the restored state.
    let mut restored_runner = GameRunner::from_state(restored_state);
    let first_events = resolve_top_entry_collecting_events(&mut restored_runner);
    let first_hits: Vec<(ObjectId, TargetRef, u32)> = first_events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        first_hits.len(),
        2,
        "first Arcbond firing must hit only P0 and P1 (excluding Nighthawk itself): {first_hits:?}"
    );
    assert!(
        first_hits
            .iter()
            .all(|(src, _, amt)| *src == nighthawk && *amt == 2),
        "all first-firing hits must attribute to Nighthawk for 2 damage: {first_hits:?}"
    );
    assert_eq!(
        restored_runner.state().objects[&nighthawk].zone,
        Zone::Battlefield,
        "CR 120.2b: Nighthawk must survive on the battlefield after the first Arcbond firing"
    );
    assert_eq!(
        restored_runner.state().objects[&nighthawk].damage_marked(Reader::Outside),
        2,
        "Nighthawk must stay at 2 marked damage (must not damage itself)"
    );
    assert_eq!(
        restored_runner.life(P0),
        22,
        "CR 702.15b: P0 takes 2 and gains +4 lifelink from the two player hits"
    );
    assert_eq!(restored_runner.life(P1), 18, "P1 takes 2 damage");

    // 6. Cast Shock #2 targeting Nighthawk to exercise the restored registered
    // `delayed_triggers` payload firing a second time in the same turn.
    restored_runner
        .cast(shock_2)
        .target_object(nighthawk)
        .commit();
    resolve_top_entry_collecting_events(&mut restored_runner);
    assert_eq!(
        restored_runner.state().objects[&nighthawk].zone,
        Zone::Graveyard,
        "reach-guard: second Shock marks lethal 4 damage on 2/3 Nighthawk"
    );
    assert_eq!(
        restored_runner.state().stack.len(),
        1,
        "reach-guard: restored registered delayed trigger fired again for Shock #2"
    );
    let second_events = resolve_top_entry_collecting_events(&mut restored_runner);
    let second_hits: Vec<(ObjectId, TargetRef, u32)> = second_events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        second_hits.len(),
        2,
        "second Arcbond firing must hit P0 and P1: {second_hits:?}"
    );
    assert!(
        second_hits
            .iter()
            .all(|(src, _, amt)| *src == nighthawk && *amt == 2),
        "second firing from restored delayed trigger must attribute to Nighthawk LKI: {second_hits:?}"
    );
    assert_eq!(
        restored_runner.life(P0),
        24,
        "CR 702.15c: P0 takes 2 and gains +4 lifelink from departed Nighthawk LKI on second firing"
    );
    assert_eq!(restored_runner.life(P1), 16, "P1 takes 2 more damage");
}

/// CR 601.2c + CR 603.7b + CR 120.2b: Released v0.138.0 saves exported while
/// casting Arcbond at `WaitingFor::TargetSelection` carry the unrecovered
/// `CreateDelayedTrigger` payload inside `PendingCast::ability` (while the
/// stack entry still holds `ability: None`). Restoring through
/// both persisted forms must recover `DamageSource::EventTarget` inside
/// `PendingCast::ability` so completing the cast and hitting Vampire Nighthawk
/// with Shock leaves Nighthawk alive at 2 marked damage and grants P0 +6 life.
#[test]
fn v0138_arcbond_pending_cast_save_restores_delayed_damage_source() {
    use engine::types::actions::GameAction;
    use engine::types::game_state::{TrustedGameStateEnvelope, WaitingFor};

    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nighthawk = s.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    // Second legal creature target prevents single-target auto-selection so
    // `CastSpell` pauses at `WaitingFor::TargetSelection`.
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let arcbond = s.add_real_card(P0, "Arcbond", Zone::Hand, db);
    let shock = s.add_real_card(P0, "Shock", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        mana_units(&[ManaType::Red, ManaType::Red, ManaType::Red, ManaType::Red]),
    );

    let mut runner = s.build();
    let arcbond_card_id = runner.state().objects[&arcbond].card_id;

    // 1. Initiate casting Arcbond; pause at `WaitingFor::TargetSelection` where
    // `PendingCast` holds the `CreateDelayedTrigger` chain.
    runner
        .act(GameAction::CastSpell {
            object_id: arcbond,
            card_id: arcbond_card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("initiating Arcbond cast pauses for target selection");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach-guard: Arcbond cast must pause at WaitingFor::TargetSelection, got {:?}",
        runner.state().waiting_for
    );

    let envelope = TrustedGameStateEnvelope::capture(runner.state().clone());
    for save in [
        serde_json::to_value(runner.state()).unwrap(),
        serde_json::to_value(&envelope).unwrap(),
    ] {
        let restored = restore_legacy_arcbond_cast(save, arcbond);
        finish_restored_arcbond_cast(GameRunner::from_state(restored), nighthawk, bears, shock);
    }
}

fn restore_legacy_arcbond_cast(
    mut save: serde_json::Value,
    arcbond: ObjectId,
) -> engine::types::game_state::GameState {
    use engine::types::ability::DamageSource;
    use engine::types::game_state::{GameState, PersistedGameState, PersistedRestoreError};
    use engine::types::resolved_commands::{
        ResolvedRulesJournalError::{CommandOrdinalOverflow, SettlementNodeOrdinalOverflow},
        RESTORE_ORDINAL_RESERVE,
    };
    let bare = save.get("state").is_none();
    let at = |save: &serde_json::Value, allocator: &str, ordinal: u64| {
        let mut save = save.clone();
        let state = if bare { &mut save } else { &mut save["state"] };
        state["resolved_rules_journal"][allocator] = ordinal.into();
        save
    };
    let pristine = save.clone();
    let state = if bare { &mut save } else { &mut save["state"] };

    // Strip both sources to reproduce the v0.138.0 mid-cast save shape.
    let pending_delayed_effect = state["waiting_for"]["data"]["pending_cast"]["ability"]
        ["sub_ability"]["effect"]["effect"]["effect"]
        .as_object_mut()
        .expect("PendingCast Arcbond CreateDelayedTrigger inner DamageAll must be a JSON object");
    let source = pending_delayed_effect
        .remove("damage_source")
        .expect("live cast has a source");
    assert_eq!(
        source,
        serde_json::to_value(DamageSource::EventTarget).unwrap()
    );

    let arcbond_key = arcbond.0.to_string();
    let card_delayed_effect = state["objects"][&arcbond_key]["abilities"][0]["sub_ability"]
        ["effect"]["effect"]["effect"]
        .as_object_mut()
        .expect("Arcbond card object ability definition must be a JSON object");
    assert!(
        card_delayed_effect.remove("damage_source").is_some(),
        "reach-guard: live Arcbond card definition carried damage_source before stripping"
    );

    for (allocator, ordinal, error) in [
        ("next_command_ordinal", u64::MAX, CommandOrdinalOverflow),
        ("next_command_ordinal", u64::MAX - 1, CommandOrdinalOverflow),
        (
            "next_settlement_node_ordinal",
            u64::MAX,
            SettlementNodeOrdinalOverflow,
        ),
    ] {
        let expected = PersistedRestoreError::ExhaustedRulesJournal(error);
        let clean = at(&pristine, allocator, ordinal);
        let dirty = at(&save, allocator, ordinal);
        if bare {
            serde_json::from_value::<GameState>(clean.clone())
                .expect("unchanged transport decodes");
            let error = serde_json::from_value::<GameState>(dirty.clone()).unwrap_err();
            assert!(error.to_string().contains(&expected.to_string()), "{error}");
        }
        let decoded = serde_json::from_value::<PersistedGameState>(clean)
            .expect("the live source needs no repair");
        assert_eq!(decoded.into_game_state().err(), Some(expected.clone()));
        let error = serde_json::from_value::<PersistedGameState>(dirty).unwrap_err();
        assert!(error.to_string().contains(&expected.to_string()), "{error}");
    }

    let limit = u64::MAX - RESTORE_ORDINAL_RESERVE;
    let repaired =
        serde_json::from_value::<PersistedGameState>(at(&save, "next_command_ordinal", limit))
            .expect("the legacy repair is admitted");
    assert_eq!(
        repaired.into_game_state().err(),
        Some(PersistedRestoreError::ExhaustedRulesJournal(
            CommandOrdinalOverflow
        ))
    );
    let check_source = |state: &GameState| {
        let prompt = serde_json::to_value(&state.waiting_for).unwrap();
        assert_eq!(
            prompt["data"]["pending_cast"]["ability"]["sub_ability"]["effect"]["effect"]["effect"]
                ["damage_source"],
            source
        );
    };
    if bare {
        check_source(&serde_json::from_value::<GameState>(save.clone()).unwrap());
    }
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .unwrap()
        .into_game_state()
        .expect("v0.138.0 mid-cast Arcbond save restores");
    check_source(&restored);
    restored
}

fn finish_restored_arcbond_cast(
    mut restored_runner: GameRunner,
    nighthawk: ObjectId,
    bears: ObjectId,
    shock: ObjectId,
) {
    restored_runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(nighthawk)],
        })
        .expect("selecting Nighthawk for restored Arcbond cast");
    restored_runner.advance_until_stack_empty();
    assert_settled(&restored_runner, "restored Arcbond resolution");

    restored_runner
        .cast(shock)
        .target_object(nighthawk)
        .commit();
    resolve_top_entry_collecting_events(&mut restored_runner);
    assert_eq!(
        restored_runner.state().stack.len(),
        1,
        "reach-guard: Arcbond delayed trigger fired from restored PendingCast"
    );
    let events = resolve_top_entry_collecting_events(&mut restored_runner);
    let arcbond_hits: Vec<(ObjectId, TargetRef, u32)> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        arcbond_hits.len(),
        3,
        "restored mid-cast Arcbond must hit Bears, P0, and P1 (excluding Nighthawk): {arcbond_hits:?}"
    );
    assert!(
        arcbond_hits
            .iter()
            .all(|(src, _, amt)| *src == nighthawk && *amt == 2),
        "all hits must attribute to Nighthawk: {arcbond_hits:?}"
    );
    assert_eq!(
        restored_runner.state().objects[&nighthawk].zone,
        Zone::Battlefield,
        "Nighthawk must survive at 2 marked damage"
    );
    assert_eq!(
        restored_runner.state().objects[&nighthawk].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(
        restored_runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "Grizzly Bears dies to 2 damage from Nighthawk"
    );
    assert_eq!(
        restored_runner.life(P0),
        24,
        "P0 takes 2 and gains +6 lifelink from Nighthawk (Bears + P0 + P1)"
    );
    assert_eq!(restored_runner.life(P1), 18);
}
