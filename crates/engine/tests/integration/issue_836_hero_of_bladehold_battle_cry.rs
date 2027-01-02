//! Issue #836 — Hero of Bladehold: "tokens are spawned but battle cry is not
//! happening."
//!
//! Verbatim Oracle text (Scryfall, 2026-09-16):
//!
//! > Battle cry (Whenever this creature attacks, each other attacking creature
//! > gets +1/+0 until end of turn.)
//! > Whenever this creature attacks, create two 1/1 white Soldier creature
//! > tokens that are tapped and attacking.
//!
//! (The issue body quotes "battle cry" as *Battle Cry*, the 1994 instant —
//! "Untap all white creatures you control." — which is a different card. The
//! keyword is what Hero of Bladehold carries.)
//!
//! CR 702.91a: battle cry is "Whenever this creature attacks, each other
//! attacking creature gets +1/+0 until end of turn."
//! CR 508.1a + CR 508.1k: the active player chooses which creatures attack, and
//! each chosen creature still controlled by the active player becomes an
//! attacking creature — CR 508.1k points at CR 506.4 for how long it stays one.
//! CR 508.4: Hero's Soldier tokens are PUT onto the battlefield attacking, so
//! they are attacking creatures without ever having been declared as attackers
//! (the printed ruling: "although the tokens are attacking, they never were
//! declared as attacking creatures").
//!
//! There was no runtime coverage for battle cry anywhere in the engine, so a
//! registration or resolution regression would have been invisible. These tests
//! drive the real declare-attackers → trigger → resolution pipeline.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::issue_3883_kari_zev_ragavan::{choose_token_destination, offered_token_destination};
use super::rules::AttackTarget;
use super::support::shared_card_db;

/// Derived power of an object (counters and layers applied), read off live state.
fn power_of(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .power(Reader::Outside)
        .unwrap_or(0)
}

fn toughness_of(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .toughness(Reader::Outside)
        .unwrap_or(0)
}

/// Creatures P0 controls on the battlefield — used to count the created tokens.
fn p0_battlefield_creatures(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.controller == P0)
        .count()
}

/// CR 508.1k + CR 508.4 + CR 506.4: attacking membership is read off
/// `combat.attackers`, whose entries carry the attacker's `object_id` (see
/// `cr733_resolved_combat_membership`). Declared attackers join it at CR 508.1k;
/// creatures put onto the battlefield attacking join it at CR 508.4; CR 506.4
/// governs when a member is removed.
fn is_attacking(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .combat
        .as_ref()
        .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == id))
}

/// Reach-guard: Hero must carry the battle cry KEYWORD and both `Attacks`
/// triggers before any P/T assertion below means anything.
///
/// The committed export fixture supplies the keyword and token trigger; database
/// synthesis must install the battle-cry trigger without injected keyword hints.
fn assert_battle_cry_installed(runner: &GameRunner, hero: ObjectId) {
    let obj = &runner.state().objects[&hero];
    assert!(
        obj.keywords
            .iter()
            .any(|k| format!("{k:?}").contains("Battlecry")),
        "reach-guard: Hero must carry the battle cry keyword; got {:?}",
        obj.keywords
    );
    assert!(
        obj.trigger_definitions.len() >= 2,
        "reach-guard: Hero must carry both Attacks triggers (battle cry + tokens); got {}",
        obj.trigger_definitions.len()
    );
}

/// CR 702.91a + CR 508.1a: with Hero and a vanilla creature both declared as
/// attackers, battle cry gives the OTHER attacker +1/+0 — and gives nothing to
/// Hero itself (the ability says "each other attacking creature") nor to a
/// creature that stayed home.
#[test]
fn battle_cry_pumps_the_other_declared_attacker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let db = shared_card_db().expect("the curated fixture must contain Hero of Bladehold");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);
    let ally = scenario.add_creature(P0, "Vanilla Ally", 2, 2).id();
    let home = scenario.add_creature(P0, "Stayed Home", 2, 2).id();

    let mut runner = scenario.build();
    assert_battle_cry_installed(&runner, hero);
    let before = p0_battlefield_creatures(&runner);

    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (hero, AttackTarget::Player(P1)),
                (ally, AttackTarget::Player(P1)),
            ],
            bands: vec![],
        })
        .expect("declaring Hero and the ally as attackers must succeed");
    runner.advance_until_stack_empty();

    // Reach-guards: both creatures really are attacking, the one that stayed
    // home is not, and Hero's other trigger actually resolved (two tokens), so
    // a zero delta below cannot mean "no trigger ran at all".
    assert!(
        is_attacking(&runner, hero) && is_attacking(&runner, ally),
        "reach-guard: both declared creatures must be attacking (CR 506.4)"
    );
    assert!(
        !is_attacking(&runner, home),
        "reach-guard: the creature that stayed home must not be attacking"
    );
    assert_eq!(
        p0_battlefield_creatures(&runner),
        before + 2,
        "reach-guard: Hero's other attack trigger must have created two Soldier tokens"
    );

    // CR 702.91a: the other declared attacker gets +1/+0.
    assert_eq!(
        (power_of(&runner, ally), toughness_of(&runner, ally)),
        (3, 2),
        "battle cry must give the other attacking creature +1/+0"
    );
    // "each OTHER attacking creature" — never the source itself.
    assert_eq!(
        (power_of(&runner, hero), toughness_of(&runner, hero)),
        (3, 4),
        "battle cry must not pump its own source"
    );
    // A creature that never attacked is untouched.
    assert_eq!(
        (power_of(&runner, home), toughness_of(&runner, home)),
        (2, 2),
        "battle cry must not pump a creature that stayed home"
    );
}

/// The reporter's scenario, documented as rules-correct: Hero attacking with no
/// other DECLARED attacker still makes its tokens, and nothing gains power from
/// battle cry's own source. Per the printed ruling, "although the tokens are
/// attacking, they never were declared as attacking creatures" — whether they
/// are pumped depends on which of Hero's two triggers resolves first, so this
/// test deliberately asserts only what is order-independent.
#[test]
fn hero_attacking_alone_still_creates_its_tokens_and_never_pumps_itself() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let db = shared_card_db().expect("the curated fixture must contain Hero of Bladehold");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);

    let mut runner = scenario.build();
    assert_battle_cry_installed(&runner, hero);
    let before = p0_battlefield_creatures(&runner);

    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(hero, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring Hero as the lone attacker must succeed");
    runner.advance_until_stack_empty();

    assert!(
        is_attacking(&runner, hero),
        "reach-guard: Hero must be attacking (CR 506.4)"
    );
    assert_eq!(
        p0_battlefield_creatures(&runner),
        before + 2,
        "Hero's attack trigger creates two 1/1 Soldier tokens"
    );
    assert_eq!(
        (power_of(&runner, hero), toughness_of(&runner, hero)),
        (3, 4),
        "battle cry must not pump its own source, even attacking alone"
    );
}

/// Battle cry's description, used to tell Hero's two `Attacks` triggers apart in
/// the CR 603.3b ordering prompt (both share Hero as their source).
const BATTLE_CRY_TRIGGER_PREFIX: &str = "CR 702.91a: Battle cry";

/// Declare Hero + a vanilla ally as attackers and answer the CR 603.3b ordering
/// prompt so that `token_trigger_first` decides which of Hero's two triggers
/// resolves first. Returns the Soldier tokens Hero created.
///
/// CR 603.3b: the controller chooses the relative order of their triggers.
/// The engine accepts a bottom-first order: the last index goes on top
/// (CR 405.2), and the topmost object resolves first (CR 608.1).
fn declare_and_order(token_trigger_first: bool) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let db = shared_card_db().expect("the curated fixture must contain Hero of Bladehold");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);
    let ally = scenario.add_creature(P0, "Vanilla Ally", 2, 2).id();

    let mut runner = scenario.build();
    assert_battle_cry_installed(&runner, hero);
    let before: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.controller == P0)
        .map(|o| o.id)
        .collect();

    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (hero, AttackTarget::Player(P1)),
                (ally, AttackTarget::Player(P1)),
            ],
            bands: vec![],
        })
        .expect("declaring Hero and the ally as attackers must succeed");

    order_hero_triggers(&mut runner, token_trigger_first);
    runner.advance_until_stack_empty();

    let created: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.controller == P0 && !before.contains(&o.id))
        .map(|o| o.id)
        .collect();
    assert_eq!(
        created.len(),
        2,
        "reach-guard: Hero's other trigger must have created two Soldier tokens"
    );
    (runner, hero, ally, created)
}

fn order_hero_triggers(runner: &mut GameRunner, token_trigger_first: bool) {
    let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone() else {
        panic!(
            "reach-guard: Hero's two Attacks triggers must require CR 603.3b ordering; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "P0 controls both of Hero's attack triggers");
    assert_eq!(triggers.len(), 2, "exactly two attack triggers must fire");

    let battle_cry = triggers
        .iter()
        .position(|t| t.description.starts_with(BATTLE_CRY_TRIGGER_PREFIX))
        .expect("reach-guard: the ordering prompt must identify the battle cry trigger");
    let tokens = 1 - battle_cry;

    // Last index = top of stack = resolves first.
    let order = if token_trigger_first {
        vec![battle_cry, tokens]
    } else {
        vec![tokens, battle_cry]
    };
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("submitting a trigger order must succeed");
}

#[test]
fn soldiers_choose_separate_destinations_and_complete_entry_with_counters_and_triggers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Renata, Called to the Hunt", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Soul Warden", Zone::Battlefield, db);
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.advance_to_combat();
    let player = AttackTarget::Player(P1);
    let walker = AttackTarget::Planeswalker(liliana);
    runner
        .declare_attackers(&[(hero, player)])
        .expect("declare Hero");
    order_hero_triggers(&mut runner, true);
    runner.advance_until_stack_empty();

    let first = choose_token_destination(&mut runner, player, &[player, walker]);
    assert_eq!(
        runner.state().objects[&first].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );
    let second = choose_token_destination(&mut runner, walker, &[player, walker]);
    assert_ne!(first, second);
    assert_eq!(
        runner.state().objects[&second].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );

    let mut gains = Vec::new();
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected waiting state after Soldier entry: {other:?}"),
        };
        let result = runner.act(action).expect("resolve remaining triggers");
        gains.extend(result.events.into_iter().filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id: P0,
                amount,
                ..
            } if amount > 0 => Some(amount),
            _ => None,
        }));
    }
    assert_eq!(gains, [1, 1], "Soul Warden must gain life once per Soldier");
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.life(P0),
        life_before + 2,
        "Soul Warden gains one life for each Soldier"
    );
    let combat = runner.state().combat.as_ref().expect("combat is active");
    assert_eq!(combat.attackers.len(), 3, "Hero and two Soldiers attack");
    for (id, target) in [(first, player), (second, walker)] {
        let attacks: Vec<_> = combat
            .attackers
            .iter()
            .filter(|attack| attack.object_id == id)
            .collect();
        assert_eq!(attacks.len(), 1);
        assert_eq!(attacks[0].attack_target, target);
        let soldier = &runner.state().objects[&id];
        assert!(soldier.is_token && soldier.tapped);
        assert_eq!(soldier.name, "Soldier Token");
        assert_eq!(soldier.zone, Zone::Battlefield);
        assert_eq!(
            (
                soldier.power(Reader::Outside),
                soldier.toughness(Reader::Outside)
            ),
            (Some(3), Some(2)),
            "Renata adds a counter to the 1/1 and battle cry gives it +1/+0"
        );
    }
}

#[test]
fn bess_triggers_once_for_soldiers_choosing_separate_destinations() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);
    let bess = scenario.add_real_card(P0, "Bess, Soul Nourisher", Zone::Battlefield, db);
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);

    let mut runner = scenario.build();
    runner.advance_to_combat();
    let player = AttackTarget::Player(P1);
    let walker = AttackTarget::Planeswalker(liliana);
    runner
        .declare_attackers(&[(hero, player)])
        .expect("declare Hero");
    order_hero_triggers(&mut runner, false);
    runner.advance_until_stack_empty();

    let first = choose_token_destination(&mut runner, player, &[player, walker]);
    let second = choose_token_destination(&mut runner, walker, &[player, walker]);
    assert_ne!(first, second);
    let combat = runner.state().combat.as_ref().expect("combat is active");
    for (id, target) in [(first, player), (second, walker)] {
        assert!(combat
            .attackers
            .iter()
            .any(|attack| { attack.object_id == id && attack.attack_target == target }));
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    let bess_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == bess)
        .count();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 603.2c: both Soldiers satisfy the same "one or more" occurrence.
    assert_eq!(
        runner.state().objects[&bess].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );
    assert_eq!(bess_triggers, 1);
}

#[test]
fn bess_triggers_once_when_a_defender_concedes_between_soldier_choices() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let hero = scenario.add_real_card(P0, "Hero of Bladehold", Zone::Battlefield, db);
    let bess = scenario.add_real_card(P0, "Bess, Soul Nourisher", Zone::Battlefield, db);
    let p2 = PlayerId(2);
    let defender = AttackTarget::Player(P1);
    let options = [defender, AttackTarget::Player(p2)];

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(hero, defender), (bess, defender)])
        .expect("declare Hero and Bess attacking P1");
    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!("expected Hero and Bess's attack triggers to be ordered");
    };
    assert_eq!(*player, P0);
    assert_eq!(triggers.len(), 3);
    let mut order: Vec<_> = (0..triggers.len()).collect();
    order.sort_by_key(|&index| {
        let trigger = &triggers[index];
        trigger.source_id != hero || trigger.description.starts_with(BATTLE_CRY_TRIGGER_PREFIX)
    });
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("order the Soldier trigger to resolve last");
    runner.advance_until_stack_empty();

    let first = choose_token_destination(&mut runner, defender, &options);
    let second = offered_token_destination(&runner, &options);
    assert_ne!(first, second);
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes during the second Soldier's destination choice");

    let combat = runner.state().combat.as_ref().expect("combat is active");
    for id in [first, second] {
        assert!(combat
            .attackers
            .iter()
            .any(|attack| attack.object_id == id && attack.attack_target == defender));
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert!(runner
            .state()
            .zone_changes_this_turn
            .iter()
            .any(|record| record.object_id == id && record.to_zone == Zone::Battlefield));
    }

    // A public pass also exercises the post-action scan after the concession.
    runner
        .act(GameAction::PassPriority)
        .expect("pass after concession");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 603.2c: Bess observes both Soldiers in a single occurrence.
    assert_eq!(
        runner.state().objects[&bess].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );
}

/// CR 508.4 + CR 702.91a + the printed ruling: when the token trigger resolves
/// FIRST, the Soldiers are already attacking creatures when battle cry resolves,
/// so each gets +1/+0 — a 1/1 token becomes 2/1.
#[test]
fn tokens_created_before_battle_cry_resolves_are_pumped() {
    let (runner, hero, ally, tokens) = declare_and_order(true);

    for token in &tokens {
        assert!(
            is_attacking(&runner, *token),
            "CR 508.4: a token put onto the battlefield attacking is an attacking creature"
        );
        assert_eq!(
            (
                runner.state().objects[token].power(Reader::Outside),
                runner.state().objects[token].toughness(Reader::Outside)
            ),
            (Some(2), Some(1)),
            "battle cry resolving after the tokens exist must pump each to 2/1"
        );
    }
    assert_eq!(
        runner.state().objects[&ally].power(Reader::Outside),
        Some(3),
        "the declared co-attacker is pumped in either order"
    );
    assert_eq!(
        runner.state().objects[&hero].power(Reader::Outside),
        Some(3),
        "battle cry never pumps its own source"
    );
}

/// The other permutation: battle cry resolves FIRST, before the tokens exist.
/// Nothing pumps them, so they stay 1/1 — the rules-correct branch the reporter
/// most likely saw.
#[test]
fn tokens_created_after_battle_cry_resolves_are_not_pumped() {
    let (runner, hero, ally, tokens) = declare_and_order(false);

    for token in &tokens {
        assert!(
            is_attacking(&runner, *token),
            "CR 508.4: the tokens are attacking even though battle cry missed them"
        );
        assert_eq!(
            (
                runner.state().objects[token].power(Reader::Outside),
                runner.state().objects[token].toughness(Reader::Outside)
            ),
            (Some(1), Some(1)),
            "battle cry resolving before the tokens exist must leave them 1/1"
        );
    }
    assert_eq!(
        runner.state().objects[&ally].power(Reader::Outside),
        Some(3),
        "the declared co-attacker is pumped in either order"
    );
    assert_eq!(
        runner.state().objects[&hero].power(Reader::Outside),
        Some(3),
        "battle cry never pumps its own source"
    );
}
