//! CR 704.3 + CR 603.3b: a block declaration the engine submits for a player
//! settles before anyone receives priority. State-based actions and waiting
//! triggered abilities are dealt with, and the active player receives priority
//! (CR 117.3a + CR 509.2). A player leaving (CR 800.4a) is what leaves work owed
//! at an empty declaration.
//!
//! Oracle text of Dour Port-Mage, Glorious Anthem, Zulaport Cutthroat, Extractor
//! Demon, Frenzy Sliver, Archangel of Tithes, Giant Spider, Blood Pet, Blood Artist, Propaganda,
//! Loyal Sentry, Theoretical Duplication, Banisher Priest, Castle, Elvish Visionary, Glory-Bound Initiate, Coalition Skyknight, Guardian of the Gateless and Goblin
//! Heelcutter verified against
//! `data/mtgjson/AtomicCards.json`.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, ExileLink, ExileLinkKind, FirstPass, StackEntryKind, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const DOUR_PORT_MAGE: &str = "Whenever one or more other creatures you control leave the battlefield without dying, draw a card.\n{1}{U}, {T}: Return another target creature you control to its owner's hand.";
const EXTRACTOR_DEMON: &str = "Flying\nWhenever another creature leaves the battlefield, you may have target player mill two cards.\nUnearth {2}{B}";
const FRENZY_SLIVER: &str = "All Sliver creatures have frenzy 1. (Whenever a Sliver attacks and isn't blocked, it gets +1/+0 until end of turn.)";
const ARCHANGEL_OF_TITHES: &str = "Flying\nAs long as this creature is untapped, creatures can't attack you or planeswalkers you control unless their controller pays {1} for each of those creatures.\nAs long as this creature is attacking, creatures can't block unless their controller pays {1} for each of those creatures.";

/// Dour Port-Mage watches its controller's creatures leave. It is tapped by
/// the caller, so it is never itself a blocker or an attacker.
fn add_port_mage(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Dour Port-Mage", 1, 3, DOUR_PORT_MAGE)
        .id()
}

fn add_extractor_demon(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Extractor Demon", 5, 5, EXTRACTOR_DEMON)
        .id()
}

/// Frenzy Sliver grants itself frenzy 1 (CR 702.68a), so attacking unblocked
/// makes the empty block declaration put a trigger on the stack.
fn add_frenzy_sliver(scenario: &mut GameScenario) -> ObjectId {
    let mut sliver = scenario.add_creature_from_oracle(P0, "Frenzy Sliver", 1, 1, FRENZY_SLIVER);
    sliver.with_subtypes(vec!["Sliver"]);
    sliver.id()
}

fn add_guardian(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(
            controller,
            "Guardian of the Gateless",
            3,
            3,
            GUARDIAN_OF_THE_GATELESS,
        )
        .id()
}

fn tap(runner: &mut GameRunner, object: ObjectId) {
    runner.state_mut().objects.get_mut(&object).unwrap().tapped = true;
}

fn pass_until(runner: &mut GameRunner, reached: fn(&WaitingFor) -> bool) {
    for _ in 0..32 {
        if reached(&runner.state().waiting_for) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority advances the turn");
    }
    panic!("never reached the declaration");
}

fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, PlayerId)]) {
    pass_until(runner, |wait| {
        matches!(wait, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attacks
                .iter()
                .map(|&(attacker, player)| (attacker, AttackTarget::Player(player)))
                .collect(),
            bands: vec![],
        })
        .expect("the attack is declared");
    pass_until(runner, |wait| {
        matches!(wait, WaitingFor::DeclareBlockers { .. })
    });
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::Concede { player_id: player })
        .expect("the player concedes");
}

fn choose_player_target(runner: &mut GameRunner, player: PlayerId) {
    choose_player_target_as(runner, P1, player);
}

fn choose_player_target_as(runner: &mut GameRunner, chooser: PlayerId, player: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == chooser
        ),
        "expected {chooser:?}'s trigger target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("the trigger's controller chooses the target");
}

/// The sources of the triggered abilities on the stack, bottom first.
fn trigger_sources(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .map(|entry| entry.source_id)
        .collect()
}

/// `source`'s trigger is on top of the stack, exactly once.
fn assert_trigger_on_stack(runner: &GameRunner, source: ObjectId) {
    let sources = trigger_sources(runner);
    assert!(
        sources.last() == Some(&source) && sources.iter().filter(|&&s| s == source).count() == 1,
        "expected one trigger of {source:?} on top: waiting for {:?}, stack {:?}",
        runner.state().waiting_for,
        runner.state().stack
    );
}

fn assert_active_player_priority(runner: &GameRunner) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn second_defenders_empty_block_places_the_departure_trigger_first() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P1);
    scenario.add_creature(P3, "Blocker", 1, 1).controlled_by(P1);
    let at_p1 = scenario.add_vanilla(P0, 1, 1);
    let at_p2 = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap(&mut runner, mage);
    attack(&mut runner, &[(at_p1, P1), (at_p2, P2)]);

    concede(&mut runner, P3);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, mage);
}

#[test]
fn losing_the_last_attacker_and_blocker_places_the_departure_trigger_first() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P1);
    scenario.add_creature(P2, "Blocker", 1, 1).controlled_by(P1);
    let attacker = scenario
        .add_creature(P2, "Attacker", 1, 1)
        .controlled_by(P0)
        .id();
    let mut runner = scenario.build();
    tap(&mut runner, mage);
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, mage);
}

#[test]
fn departure_during_a_block_tax_places_the_departure_trigger_first() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P1);
    let spider = scenario
        .add_creature(P2, "Giant Spider", 2, 4)
        .from_oracle_text_with_keywords(
            &["Reach"],
            "Reach (This creature can block creatures with flying.)",
        )
        .controlled_by(P1)
        .id();
    let archangel = scenario
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let mut runner = scenario.build();
    tap(&mut runner, mage);
    attack(&mut runner, &[(archangel, P1)]);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(spider, archangel)],
        })
        .expect("the block is offered with its tax");
    let tax_prompt = |wait: &WaitingFor| matches!(wait, WaitingFor::CombatTaxPayment { .. });
    assert!(tax_prompt(&runner.state().waiting_for));

    concede(&mut runner, P2);
    assert!(tax_prompt(&runner.state().waiting_for));
    runner
        .act(GameAction::PayCombatTax { accept: false })
        .expect("the tax is declined");

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, mage);
}

#[test]
fn departed_defenders_successor_places_the_departure_trigger_first() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P2);
    scenario.add_creature(P1, "Own Blocker", 1, 1);
    scenario
        .add_creature(P1, "Lent Blocker", 1, 1)
        .controlled_by(P2);
    let at_p1 = scenario.add_vanilla(P0, 1, 1);
    let at_p2 = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap(&mut runner, mage);
    attack(&mut runner, &[(at_p1, P1), (at_p2, P2)]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));

    concede(&mut runner, P1);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, mage);
}

#[test]
fn creature_left_with_lethal_damage_dies_before_priority() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P2, "Glorious Anthem", "Creatures you control get +1/+1.")
        .controlled_by(P1);
    let damaged = scenario
        .add_creature(P1, "Damaged Blocker", 1, 1)
        .with_damage_marked(1)
        .id();
    scenario.add_creature(P2, "Blocker", 1, 1).controlled_by(P1);
    let cutthroat = scenario
        .add_creature_from_oracle(
            P1,
            "Zulaport Cutthroat",
            1,
            1,
            "Whenever this creature or another creature you control dies, each opponent loses 1 life and you gain 1 life.",
        )
        .id();
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap(&mut runner, damaged);
    tap(&mut runner, cutthroat);
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);

    assert_active_player_priority(&runner);
    assert_eq!(runner.state().objects[&damaged].zone, Zone::Graveyard);
    assert_trigger_on_stack(&runner, cutthroat);
}

#[test]
fn targeted_departure_trigger_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    scenario.add_creature(P2, "Blocker", 1, 1).controlled_by(P1);
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, demon);
}

/// The empty declaration fires frenzy, and placing that trigger drains the
/// departure's trigger at once, so the declaration itself opens P1's prompt.
#[test]
fn target_prompt_opened_by_the_declaration_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    scenario.add_creature(P2, "Blocker", 1, 1).controlled_by(P1);
    let sliver = add_frenzy_sliver(&mut scenario);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    attack(&mut runner, &[(sliver, P1)]);

    concede(&mut runner, P2);
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_eq!(trigger_sources(&runner), vec![sliver, demon]);
}

#[test]
fn ordering_prompt_opened_by_the_declaration_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    let mage = add_port_mage(&mut scenario, P1);
    scenario.add_creature(P2, "Blocker", 1, 1).controlled_by(P1);
    let sliver = add_frenzy_sliver(&mut scenario);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    tap(&mut runner, mage);
    attack(&mut runner, &[(sliver, P1)]);

    concede(&mut runner, P2);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OrderTriggers { player: P1, .. }
        ),
        "expected P1 to order two triggers, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P1 orders the two triggers");
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    let sources = trigger_sources(&runner);
    assert_eq!(sources.len(), 3, "stack {:?}", runner.state().stack);
    assert_eq!(sources[0], sliver);
    assert!(sources.contains(&demon) && sources.contains(&mage));
}

#[test]
fn pass_turn_on_an_emptied_attack_places_the_departure_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P0);
    scenario
        .add_creature(P2, "Lent Attacker", 1, 1)
        .controlled_by(P0);
    let mut runner = scenario.build();
    tap(&mut runner, mage);
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::DeclareAttackers { .. })
    });

    concede(&mut runner, P2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    runner
        .act(GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::Unconditional,
            },
        })
        .expect("P0 passes the turn");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_trigger_on_stack(&runner, mage);
}

const GLORY_BOUND_INITIATE: &str = "You may exert this creature as it attacks. When you do, it gets +1/+3 and gains lifelink until end of turn.";
const COALITION_SKYKNIGHT: &str = "Flying\nEnlist (As this creature attacks, you may tap a nonattacking creature you control without summoning sickness. When you do, add its power to this creature's until end of turn.)";
const BLOOD_PET: &str = "Sacrifice this creature: Add {B}.";
const BLOOD_ARTIST: &str = "Whenever this creature or another creature dies, target player loses 1 life and you gain 1 life.";
const PROPAGANDA: &str = "Creatures can't attack you unless their controller pays {2} for each creature they control that's attacking you.";

/// CR 509.2 + CR 509.2a + CR 117.5: a player's own block declaration puts the
/// waiting departure trigger on the stack, and the active player has priority.
#[test]
fn chosen_block_after_a_departure_leaves_priority_with_the_active_player() {
    for players in [3, 4] {
        for declined in [false, true] {
            let mut scenario = GameScenario::new_n_player(players, 42);
            scenario.at_phase(Phase::PreCombatMain);
            let demon = add_extractor_demon(&mut scenario, P1);
            let blocker = scenario.add_vanilla(P1, 2, 2);
            scenario.add_vanilla(P2, 1, 1);
            let attacker = scenario.add_vanilla(P0, 1, 1);
            let mut runner = scenario.build();
            tap(&mut runner, demon);
            attack(&mut runner, &[(attacker, P1)]);

            concede(&mut runner, P2);
            let assignments = if declined {
                vec![]
            } else {
                vec![(blocker, attacker)]
            };
            runner
                .act(GameAction::DeclareBlockers { assignments })
                .expect("P1 declares");
            choose_player_target(&mut runner, P0);

            assert_active_player_priority(&runner);
            assert_trigger_on_stack(&runner, demon);
        }
    }
}

/// CR 509.1f + CR 509.2a: paying a block tax is part of the declaration, so a
/// trigger from the payment is placed before the active player gets priority.
#[test]
fn block_tax_sacrifice_trigger_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    let blocker = scenario.add_vanilla(P1, 2, 2);
    let pet = scenario
        .add_creature_from_oracle(P1, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let archangel = scenario
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bear = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    attack(&mut runner, &[(archangel, P1), (bear, P1)]);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, bear)],
        })
        .expect("the block is offered with its tax");
    runner
        .act(GameAction::PayCombatTax { accept: true })
        .expect("Blood Pet pays");
    assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, demon);
}

/// CR 508.1j + CR 508.2 + CR 603.3b: the same for an attack declaration. The
/// demon and the artist are distinguishable, so both Pets' triggers must be
/// ordered in one batch before the active player gets priority.
#[test]
fn attack_tax_sacrifice_trigger_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    let artist = scenario
        .add_creature_from_oracle(P1, "Blood Artist", 0, 1, BLOOD_ARTIST)
        .id();
    scenario.add_enchantment_from_oracle(P1, "Propaganda", PROPAGANDA);
    for _ in 0..2 {
        scenario.add_creature_from_oracle(P0, "Blood Pet", 1, 1, BLOOD_PET);
    }
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(attacker, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("the attack is offered with its tax");
    runner
        .act(GameAction::PayCombatTax { accept: true })
        .expect("the Blood Pets pay");
    let waiting = runner.state().waiting_for.clone();
    let (player, triggers) = match waiting {
        WaitingFor::OrderTriggers { player, triggers } => (player, triggers),
        other => panic!("expected P1 to order the batch, got {other:?}"),
    };
    assert_eq!(player, P1, "P1 controls the demon and the artist");
    assert_eq!(
        triggers.len(),
        4,
        "both Pets' departure triggers are one ordering batch: {triggers:?}"
    );
    assert_eq!(
        triggers.iter().filter(|t| t.source_id == demon).count(),
        2,
        "both Extractor Demon triggers are in the batch: {triggers:?}"
    );
    assert_eq!(
        triggers.iter().filter(|t| t.source_id == artist).count(),
        2,
        "both Blood Artist triggers are in the batch: {triggers:?}"
    );
    runner
        .act(GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        })
        .expect("P1 orders the batch");
    loop {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            choose_player_target(&mut runner, P0);
        } else if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
            panic!("triggers were split into more than one batch");
        } else {
            break;
        }
    }

    assert_active_player_priority(&runner);
    let mut sources = trigger_sources(&runner);
    sources.sort();
    let mut expected = vec![demon, demon, artist, artist];
    expected.sort();
    assert_eq!(sources, expected);
}

/// CR 704.3 + CR 509.2: a creature that state-based actions find dead once the
/// chosen block is made triggers the same way.
#[test]
fn death_after_a_chosen_block_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P2, "Glorious Anthem", "Creatures you control get +1/+1.")
        .controlled_by(P1);
    let damaged = scenario
        .add_creature(P1, "Damaged Blocker", 1, 1)
        .with_damage_marked(1)
        .id();
    let blocker = scenario.add_vanilla(P1, 2, 2);
    let demon = add_extractor_demon(&mut scenario, P1);
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap(&mut runner, damaged);
    tap(&mut runner, demon);
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, attacker)],
        })
        .expect("P1 declares");
    assert_eq!(runner.state().objects[&damaged].zone, Zone::Graveyard);
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, demon);
}

/// CR 509.1c: nobody has to pay the tax, so declining it returns to a declaration.
/// P1 then makes it by hand, and it settles the same way.
#[test]
fn block_chosen_after_a_declined_tax_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P1);
    let blocker = scenario.add_vanilla(P1, 2, 2);
    scenario.add_vanilla(P1, 2, 2);
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_vanilla(P2, 1, 1);
    let archangel = scenario
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bear = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    attack(&mut runner, &[(archangel, P1), (bear, P1)]);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, bear)],
        })
        .expect("the block is offered with its tax");
    concede(&mut runner, P2);
    runner
        .act(GameAction::PayCombatTax { accept: false })
        .expect("the tax is declined");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![],
        })
        .expect("P1 declares no block");
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, demon);
}

/// CR 508.1g + CR 508.2: an attack declaration finished by its last optional cost,
/// exert (CR 701.43d) or enlist (CR 702.154a), settles the same way.
#[test]
fn attack_finished_by_an_optional_cost_leaves_priority_with_the_active_player() {
    for (name, power, toughness, text, decline) in [
        (
            "Glory-Bound Initiate",
            3,
            1,
            GLORY_BOUND_INITIATE,
            GameAction::ChooseExert { exert: false },
        ),
        (
            "Coalition Skyknight",
            2,
            2,
            COALITION_SKYKNIGHT,
            GameAction::ChooseEnlist { target: None },
        ),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let demon = add_extractor_demon(&mut scenario, P1);
        scenario.add_vanilla(P2, 1, 1);
        let attacker = scenario
            .add_creature_from_oracle(P0, name, power, toughness, text)
            .id();
        scenario.add_vanilla(P0, 1, 1);
        let mut runner = scenario.build();
        pass_until(&mut runner, |wait| {
            matches!(wait, WaitingFor::DeclareAttackers { .. })
        });
        concede(&mut runner, P2);
        runner
            .act(GameAction::DeclareAttackers {
                attacks: vec![(attacker, AttackTarget::Player(P1))],
                bands: vec![],
            })
            .expect("the attack is declared");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ExertChoice { .. } | WaitingFor::EnlistChoice { .. }
            ),
            "{name}: expected its optional cost, got {:?}",
            runner.state().waiting_for
        );
        runner.act(decline).expect("P0 declines the cost");
        choose_player_target(&mut runner, P0);

        assert_active_player_priority(&runner);
        assert_trigger_on_stack(&runner, demon);
    }
}

/// CR 805.10d + CR 509.1f: in Two-Headed Giant a payment stays provisional until
/// the whole team has declared. Its trigger is placed then, and priority goes to
/// the active team, whether P3 has a block to choose or the engine submits it.
#[test]
fn shared_team_block_tax_trigger_leaves_priority_with_the_active_team() {
    for teammate_chooses in [false, true] {
        shared_team_block_tax(teammate_chooses);
    }
}

fn shared_team_block_tax(teammate_chooses: bool) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = add_extractor_demon(&mut scenario, P2);
    let first = scenario.add_vanilla(P2, 2, 2);
    let second = scenario.add_vanilla(P3, 2, 2);
    let pet = scenario
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let archangel = scenario
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bear = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    tap(&mut runner, demon);
    if !teammate_chooses {
        tap(&mut runner, second);
    }
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![
                            (archangel, AttackTarget::Player(P2)),
                            (bear, AttackTarget::Player(P2)),
                        ],
                        bands: vec![],
                    })
                    .expect("the attack is declared");
            }
            _ => {
                runner.pass_holding_team().expect("the holder passes");
            }
        }
    }
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(first, bear)],
        })
        .expect("the block is offered with its tax");
    runner
        .act(GameAction::PayCombatTax { accept: true })
        .expect("Blood Pet pays");
    if teammate_chooses {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P3, .. }
        ));
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![],
            })
            .expect("P3 declares no block");
    }
    assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);
    choose_player_target_as(&mut runner, P2, P0);

    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, demon);
}

const GOBLIN_HEELCUTTER: &str = "Whenever this creature attacks, target creature can't block this turn.\nDash {2}{R} (You may cast this spell for its dash cost. If you do, it gains haste, and it's returned from the battlefield to its owner's hand at the beginning of the next end step.)";
const GUARDIAN_OF_THE_GATELESS: &str = "Flying\nThis creature can block any number of creatures.\nWhenever this creature blocks, it gets +1/+1 until end of turn for each creature it's blocking.";
const BANISHER_PRIEST: &str = "When this creature enters, exile target creature an opponent controls until this creature leaves the battlefield.";
const ELVISH_VISIONARY: &str = "When this creature enters, draw a card.";
const THEORETICAL_DUPLICATION: &str = "Whenever a nontoken creature an opponent controls enters this turn, create a token that's a copy of that creature.";
const LOYAL_SENTRY: &str =
    "When this creature blocks a creature, destroy that creature and this creature.";
const ZULAPORT_CUTTHROAT: &str = "Whenever this creature or another creature you control dies, each opponent loses 1 life and you gain 1 life.";

/// CR 603.3b + CR 509.2a: the departure's trigger and the block's own trigger
/// wait for the same priority, so they go on the stack together, the active
/// player's first. Departure observer for P0, "whenever this creature blocks" for
/// P1.
#[test]
fn departure_and_block_triggers_are_one_batch_in_turn_order() {
    for players in [3, 4] {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let mage = add_port_mage(&mut scenario, P0);
        scenario.add_creature(P2, "Lent", 1, 1).controlled_by(P0);
        let guardian = add_guardian(&mut scenario, P1);
        let attacker = scenario.add_vanilla(P0, 1, 1);
        let mut runner = scenario.build();
        attack(&mut runner, &[(attacker, P1)]);

        concede(&mut runner, P2);
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![(guardian, attacker)],
            })
            .expect("P1 declares");

        assert_active_player_priority(&runner);
        assert_eq!(trigger_sources(&runner), vec![mage, guardian]);
    }
}

/// CR 603.3b: one player's departure trigger and block trigger are one batch that
/// player orders.
#[test]
fn departure_and_block_triggers_of_one_player_are_ordered_together() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mage = add_port_mage(&mut scenario, P1);
    scenario.add_creature(P2, "Lent", 1, 1).controlled_by(P1);
    let guardian = add_guardian(&mut scenario, P1);
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(guardian, attacker)],
        })
        .expect("P1 declares");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OrderTriggers { player: P1, .. }
        ),
        "expected P1 to order two triggers, got {:?}; stack {:?}",
        runner.state().waiting_for,
        trigger_sources(&runner)
    );
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P1 orders the two triggers");
    assert_active_player_priority(&runner);
    let sources = trigger_sources(&runner);
    assert!(sources.len() == 2 && sources.contains(&mage) && sources.contains(&guardian));
}

/// CR 117.5 + CR 704.3: state-based actions come before any waiting trigger is
/// put on the stack, so a creature that dies to them as the block is made
/// triggers in the same batch, under P1's block trigger.
#[test]
fn death_at_the_declaration_joins_the_batch_in_turn_order() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P2, "Glorious Anthem", "Creatures you control get +1/+1.")
        .controlled_by(P0);
    let damaged = scenario
        .add_creature(P0, "Damaged Creature", 1, 1)
        .with_damage_marked(1)
        .id();
    let cutthroat = scenario
        .add_creature_from_oracle(P0, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
        .id();
    let guardian = add_guardian(&mut scenario, P1);
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, P1)]);

    concede(&mut runner, P2);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(guardian, attacker)],
        })
        .expect("P1 declares");

    assert_eq!(runner.state().objects[&damaged].zone, Zone::Graveyard);
    assert_active_player_priority(&runner);
    assert_eq!(trigger_sources(&runner), vec![cutthroat, guardian]);
}

/// CR 509.1f + CR 509.2a: what triggers while the block's cost is paid is ordered
/// with the block's own triggers. In Two-Headed Giant (CR 805.10d) the payment is
/// provisional until the whole team has declared, and both wait for that.
#[test]
fn block_cost_and_block_triggers_are_ordered_together() {
    for (format, players, defender) in [
        (FormatConfig::standard(), 2, P1),
        (FormatConfig::two_headed_giant(), 4, P2),
    ] {
        let mut scenario = GameScenario::new_with_format(format, players, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let cutthroat = scenario
            .add_creature_from_oracle(defender, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
            .id();
        let pet = scenario
            .add_creature_from_oracle(defender, "Blood Pet", 1, 1, BLOOD_PET)
            .id();
        let guardian = add_guardian(&mut scenario, defender);
        let archangel = scenario
            .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
            .id();
        let mut runner = scenario.build();
        for _ in 0..32 {
            match runner.state().waiting_for {
                WaitingFor::DeclareBlockers { .. } => break,
                WaitingFor::DeclareAttackers { .. } => {
                    runner
                        .act(GameAction::DeclareAttackers {
                            attacks: vec![(archangel, AttackTarget::Player(defender))],
                            bands: vec![],
                        })
                        .expect("the attack is declared");
                }
                _ => {
                    runner.pass_holding_team().expect("the holder passes");
                }
            }
        }
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![(guardian, archangel)],
            })
            .expect("the block is offered with its tax");
        runner
            .act(GameAction::PayCombatTax { accept: true })
            .expect("Blood Pet pays");

        assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OrderTriggers { player, .. } if player == defender
            ),
            "{players} players: expected {defender:?} to order two triggers, got {:?}; stack {:?}",
            runner.state().waiting_for,
            trigger_sources(&runner)
        );
        runner
            .act(GameAction::OrderTriggers { order: vec![0, 1] })
            .expect("the defender orders exactly two triggers");
        let sources = trigger_sources(&runner);
        assert!(sources.len() == 2 && sources.contains(&cutthroat) && sources.contains(&guardian));
    }
}

/// CR 509.2a + CR 805.10d + CR 603.2c: one defender's blocks trigger once each,
/// when the whole team has declared, although a teammate chooses after the first
/// defender has paid.
#[test]
fn paid_team_blocks_trigger_once_after_the_teammate_declares() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let guardian = add_guardian(&mut scenario, P2);
    let sentry = scenario
        .add_creature_from_oracle(P2, "Loyal Sentry", 1, 1, LOYAL_SENTRY)
        .id();
    scenario.add_basic_land(P2, ManaColor::White);
    scenario.add_basic_land(P2, ManaColor::White);
    scenario.add_vanilla(P3, 2, 2);
    let archangel = scenario
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bear = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: [archangel, bear]
                            .map(|attacker| (attacker, AttackTarget::Player(P2)))
                            .to_vec(),
                        bands: vec![],
                    })
                    .expect("the attack is declared");
            }
            _ => {
                runner.pass_holding_team().expect("the holder passes");
            }
        }
    }
    for action in [
        GameAction::DeclareBlockers {
            assignments: vec![(guardian, archangel), (sentry, bear)],
        },
        GameAction::PayCombatTax { accept: true },
    ] {
        runner.act(action).expect("P2 blocks and pays");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P3, .. }
    ));
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![],
        })
        .expect("P3 declares no block");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OrderTriggers { player: P2, .. }
        ),
        "expected P2 to order two triggers, got {:?}; stack {:?}",
        runner.state().waiting_for,
        trigger_sources(&runner)
    );
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P2 orders exactly two triggers");
    let sources = trigger_sources(&runner);
    assert!(sources.len() == 2 && sources.contains(&guardian) && sources.contains(&sentry));
    assert_active_player_priority(&runner);
}

/// CR 508.2b + CR 704.3 + CR 117.3a: a creature that dies to state-based actions as
/// the attack is made triggers in the attack's batch, so when the attack's own
/// trigger and that one both need targets, the active player still has priority
/// afterwards.
#[test]
fn death_behind_the_attacks_own_target_prompt_leaves_priority_with_the_active_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P2, "Glorious Anthem", "Creatures you control get +1/+1.")
        .controlled_by(P1);
    let damaged = scenario
        .add_creature(P1, "Damaged Creature", 1, 1)
        .with_damage_marked(1)
        .id();
    let demon = add_extractor_demon(&mut scenario, P1);
    let heelcutter = scenario
        .add_creature_from_oracle(P0, "Goblin Heelcutter", 3, 2, GOBLIN_HEELCUTTER)
        .id();
    let mut runner = scenario.build();
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::DeclareAttackers { .. })
    });
    concede(&mut runner, P2);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(heelcutter, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("the attack is declared");
    assert_eq!(runner.state().objects[&damaged].zone, Zone::Graveyard);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "expected Heelcutter's target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(demon)),
        })
        .expect("P0 targets Extractor Demon");
    choose_player_target(&mut runner, P0);

    assert_active_player_priority(&runner);
    assert_eq!(trigger_sources(&runner), vec![heelcutter, demon]);
}

/// P0's Banisher Priest with `damage` marked, holding P1's Elvish Visionary in exile.
/// The link is set up directly; the Priest's own ability isn't under test.
fn add_priest_holding_visionary(scenario: &mut GameScenario, damage: u32) -> (ObjectId, ObjectId) {
    let priest = scenario
        .add_creature_from_oracle(P0, "Banisher Priest", 2, 2, BANISHER_PRIEST)
        .with_damage_marked(damage)
        .id();
    let visionary = scenario
        .add_creature_to_exile(P1, "Elvish Visionary", 1, 1)
        .from_oracle_text(ELVISH_VISIONARY)
        .id();
    (priest, visionary)
}

fn link_exile(runner: &mut GameRunner, priest: ObjectId, visionary: ObjectId) {
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: visionary,
        source_id: priest,
        kind: ExileLinkKind::UntilSourceLeaves {
            return_zone: Zone::Battlefield,
        },
        supplier: None,
    });
}

/// CR 610.3 + CR 508.2b: Castle stops helping Banisher Priest as it attacks, so it dies
/// before the attack's triggers are placed. The card it held returns at once, although
/// Goblin Heelcutter's target is still to be chosen, and its enters trigger joins the
/// batch.
#[test]
fn exiled_card_returns_before_the_attacks_target_prompt() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Castle", "Untapped creatures you control get +0/+2.");
    let (priest, visionary) = add_priest_holding_visionary(&mut scenario, 2);
    let heelcutter = scenario
        .add_creature_from_oracle(P0, "Goblin Heelcutter", 3, 2, GOBLIN_HEELCUTTER)
        .id();
    let mut runner = scenario.build();
    link_exile(&mut runner, priest, visionary);
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::DeclareAttackers { .. })
    });
    assert_eq!(runner.state().objects[&priest].zone, Zone::Battlefield);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: [priest, heelcutter]
                .map(|attacker| (attacker, AttackTarget::Player(P1)))
                .to_vec(),
            bands: vec![],
        })
        .expect("the attack is declared");

    assert_eq!(runner.state().objects[&priest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&visionary].zone, Zone::Battlefield);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(visionary)),
        })
        .expect("P0 targets the returned creature");
    assert_active_player_priority(&runner);
    assert_eq!(trigger_sources(&runner), vec![heelcutter, visionary]);
}

/// CR 610.3 + CR 800.4a + CR 509.2a: the last player to declare blockers leaves instead,
/// which finishes the declaration and removes what kept Banisher Priest alive.
#[test]
fn exiled_card_returns_when_the_last_defender_leaves() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P2, "Glorious Anthem", "Creatures you control get +1/+1.")
        .controlled_by(P0);
    let (priest, visionary) = add_priest_holding_visionary(&mut scenario, 2);
    scenario.add_vanilla(P1, 2, 2);
    scenario.add_vanilla(P2, 2, 2);
    let attackers = [P1, P2].map(|defender| (scenario.add_vanilla(P0, 1, 1), defender));
    let mut runner = scenario.build();
    link_exile(&mut runner, priest, visionary);
    attack(&mut runner, &attackers);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![],
        })
        .expect("P1 declares no block");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P2, .. }
    ));
    concede(&mut runner, P2);

    assert_eq!(runner.state().objects[&priest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&visionary].zone, Zone::Battlefield);
    assert_active_player_priority(&runner);
    assert_trigger_on_stack(&runner, visionary);
}

/// CR 610.3 + CR 510.3a: the same holds when Banisher Priest dies to combat damage and
/// its death opens a target prompt.
#[test]
fn exiled_card_returns_before_the_damage_steps_target_prompt() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let (priest, visionary) = add_priest_holding_visionary(&mut scenario, 0);
    let demon = add_extractor_demon(&mut scenario, P0);
    let blocker = scenario.add_vanilla(P1, 2, 5);
    let mut runner = scenario.build();
    link_exile(&mut runner, priest, visionary);
    attack(&mut runner, &[(priest, P1)]);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, priest)],
        })
        .expect("P1 blocks");
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::TriggerTargetSelection { .. })
    });

    assert_eq!(runner.state().objects[&priest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&visionary].zone, Zone::Battlefield);
    choose_player_target_as(&mut runner, P0, P1);
    assert_active_player_priority(&runner);
    assert_eq!(trigger_sources(&runner), vec![demon, visionary]);
}

/// CR 610.3 + CR 603.3b: the card a dying Banisher Priest returns enters under its
/// owner's control, and that player orders its enters trigger in the same batch as
/// the damage step's other trigger they control. Before the fix the returned trigger
/// stayed in the deferred queue, so Demon's target prompt opened without it.
#[test]
fn returned_cards_enters_trigger_is_ordered_with_the_damage_steps_triggers() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let (priest, visionary) = add_priest_holding_visionary(&mut scenario, 0);
    let demon = add_extractor_demon(&mut scenario, P1);
    let blocker = scenario.add_vanilla(P1, 2, 5);
    let mut runner = scenario.build();
    link_exile(&mut runner, priest, visionary);
    attack(&mut runner, &[(priest, P1)]);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, priest)],
        })
        .expect("P1 blocks");
    pass_until(&mut runner, |wait| {
        matches!(wait, WaitingFor::OrderTriggers { .. })
    });

    assert_eq!(runner.state().objects[&priest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&visionary].zone, Zone::Battlefield);
    let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone() else {
        panic!(
            "expected P1's ordering prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert_eq!(triggers.len(), 2, "{triggers:?}");
    assert!(triggers
        .iter()
        .any(|trigger| trigger.source_id == visionary));
    assert!(triggers.iter().any(|trigger| trigger.source_id == demon));
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P1 orders the two triggers");
    choose_player_target(&mut runner, P0);
    assert_active_player_priority(&runner);
    let sources = trigger_sources(&runner);
    assert!(
        sources.len() == 2 && sources.contains(&visionary) && sources.contains(&demon),
        "expected both triggers on the stack, got {sources:?}"
    );
}

/// CR 603.7 + CR 610.3: a delayed trigger made earlier in the turn sees the exiled card
/// return, once, whether Banisher Priest dies as it attacks or to combat damage.
#[test]
fn delayed_trigger_sees_the_exiled_card_return_once() {
    for dies_attacking in [true, false] {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let duplication = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Theoretical Duplication",
                true,
                THEORETICAL_DUPLICATION,
            )
            .id();
        if dies_attacking {
            scenario.add_enchantment_from_oracle(
                P0,
                "Castle",
                "Untapped creatures you control get +0/+2.",
            );
        }
        let damage = if dies_attacking { 2 } else { 0 };
        let (priest, visionary) = add_priest_holding_visionary(&mut scenario, damage);
        let blocker = scenario.add_vanilla(P1, 2, 5);
        let mut runner = scenario.build();
        link_exile(&mut runner, priest, visionary);
        runner.cast(duplication).resolve();
        pass_until(&mut runner, |wait| {
            matches!(wait, WaitingFor::DeclareAttackers { .. })
        });
        runner
            .act(GameAction::DeclareAttackers {
                attacks: vec![(priest, AttackTarget::Player(P1))],
                bands: vec![],
            })
            .expect("the attack is declared");
        if !dies_attacking {
            pass_until(&mut runner, |wait| {
                matches!(wait, WaitingFor::DeclareBlockers { .. })
            });
            runner
                .act(GameAction::DeclareBlockers {
                    assignments: vec![(blocker, priest)],
                })
                .expect("P1 blocks");
            for _ in 0..2 {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the players pass to combat damage");
            }
        }

        assert_eq!(runner.state().objects[&priest].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&visionary].zone, Zone::Battlefield);
        assert_active_player_priority(&runner);
        assert_eq!(trigger_sources(&runner), vec![duplication, visionary]);
    }
}
