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
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::{AlternativeCastDecision, GameAction};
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
    assert!(
        hits.iter()
            .all(|(src, _, _, _)| *src == elf && *src != ingris),
        "DamageDealt must name Glistener Elf, not Ingris: {hits:?}"
    );
}

/// CR 702.16e + CR 120.7: P1 casts Seht's Tiger choosing Red (which prevents
/// damage from black/red Ingris Stingerquill). P0 activates Ingris's `{4}`
/// ability to create a colorless Cadet token and attacks with both Cadet and
/// red Raging Goblin: colorless Cadet's triggered damage lands (1 life loss),
/// while red Raging Goblin's triggered damage IS prevented by protection from red.
#[test]
fn v2b_ingris_protection_from_red_allows_colorless_cadet_and_prevents_red_goblin() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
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

    // P0 passes priority so P1 flashes in Seht's Tiger choosing Red.
    pass_priority_until(&mut runner, P1);
    runner.cast(seht).choose_option("Red").resolve();
    assert_settled(&runner, "Seht's Tiger protection from red");

    // Attack with both colorless Cadet and red Raging Goblin.
    drive_to_declare_attackers(&mut runner);
    let declare = runner
        .declare_attackers(&[
            (cadet, AttackTarget::Player(P1)),
            (goblin, AttackTarget::Player(P1)),
        ])
        .expect("declare Cadet and Raging Goblin");
    let mut events = declare.events;
    events.extend(resolve_stack_collecting_events(&mut runner));
    assert_settled(&runner, "V2b protection triggers");

    // Positive: colorless Cadet's triggered damage is NOT prevented by protection from red.
    assert_eq!(
        runner.life(P1),
        19,
        "CR 702.16e: colorless Cadet deals 1 damage through protection from red, while red Raging Goblin is prevented"
    );
    let hits = damage_events_to_players(&events);
    assert_eq!(
        hits,
        vec![(cadet, P1, 1, false)],
        "only colorless Cadet deals damage; red Raging Goblin is prevented and Ingris is never blamed"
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
        assert!(
            hits.iter()
                .all(|(src, _, _, _)| *src == shock2 && *src != class),
            "every damage event must attribute to Shock2, never Sorcerer Class: {hits:?}"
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

    // --- Sub-case (c): Protection from red — mono-blue Opt lands, red Shock prevented ---
    {
        let mut scenario = GameScenario::new();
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

        // P1 flashes in Seht's Tiger choosing Red (blocks {U}{R} Sorcerer Class itself!).
        pass_priority_until(&mut runner, P1);
        runner.cast(seht).choose_option("Red").resolve();
        assert_settled(&runner, "V6c Seht's Tiger");

        // P0 casts mono-blue Opt -> Level 3 damage attributed to Opt (blue) lands!
        runner.cast(opt).commit();
        let opt_events = resolve_stack_collecting_events(&mut runner);
        assert_settled(&runner, "V6c Opt");
        assert_eq!(
            runner.life(P1),
            19,
            "CR 702.16e: mono-blue Opt's Level 3 damage is NOT prevented by protection from red"
        );
        let opt_hits = damage_events_to_players(&opt_events);
        assert_eq!(opt_hits, vec![(opt, P1, 1, false)]);

        // P0 casts red Shock (targeting P0 since P1 has protection from red) ->
        // Level 3 damage attributed to red Shock IS prevented by P1's protection from red!
        let shock_outcome = runner.cast(shock).target_player(P0).resolve();
        assert_settled(&runner, "V6c red Shock prevented");
        assert_eq!(
            runner.life(P1),
            19,
            "CR 702.16e: red Shock's Level 3 damage IS prevented by protection from red"
        );
        let shock_p1_hits: Vec<_> = damage_events_to_players(shock_outcome.events())
            .into_iter()
            .filter(|(_, pid, _, _)| *pid == P1)
            .collect();
        assert!(
            shock_p1_hits.is_empty(),
            "P1 must receive zero DamageDealt from red Shock: {shock_p1_hits:?}"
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
        // CR 714.3c: entering PreCombatMain adds the 3rd lore counter and triggers Chapter III.
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(
            runner.state().objects[&saga]
                .counters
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
                .counters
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
                .counters
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Eshki received a +1/+1 counter"
        );
        assert_eq!(
            runner.state().objects[&eshki].power,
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
                .counters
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

    // --- Sub-case (a): turned-up Glacial Stalker destroyed by Murder before resolution ---
    {
        let mut scenario = GameScenario::new_n_player(3, 59);
        scenario.at_phase(Phase::PreCombatMain);

        let performer = add_performer(&mut scenario);
        let stalker = scenario.add_real_card(P0, "Glacial Stalker", Zone::Hand, db);
        let lifelink_aura = scenario.add_real_card(P0, "Lifelink", Zone::Hand, db);
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        // {3} face-down cast + {W} Lifelink + {4}{U} Morph turn-face-up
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
                x: 0,
            })
            .expect("turn Glacial Stalker face up via Morph");
        assert!(
            flip_res.events.iter().any(|e| matches!(
                e,
                GameEvent::TurnedFaceUp {
                    object_id,
                    incarnation,
                } if *object_id == stalker && *incarnation == Some(expected_incarnation)
            )),
            "reach-guard: TurnedFaceUp must stamp the turned-up permanent's incarnation"
        );
        assert!(!runner.state().objects[&stalker].face_down);
        assert_eq!(runner.state().objects[&stalker].power, Some(4));
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach-guard: Pyrotechnic Performer trigger is on the stack"
        );

        // P1 responds with Murder destroying Glacial Stalker before Performer's trigger resolves.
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
            16,
            "2024-02-02 ruling: departed Glacial Stalker LKI power (4) deals 4 to P1"
        );
        assert_eq!(runner.life(P2), 16);
        assert_eq!(
            runner.life(P0),
            28,
            "CR 702.15c: departed Glacial Stalker LKI lifelink grants +8 life (+4 per opponent)"
        );
        let hits = damage_events_to_players(&events);
        assert_eq!(hits, vec![(stalker, P1, 4, false), (stalker, P2, 4, false)]);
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
                x: 0,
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
