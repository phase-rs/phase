use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ChosenAttribute;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

const DRAGON_ORACLE: &str = "Flying\nWhenever a Dragon you control is dealt damage, it deals that much damage to any target that isn't a Dragon.";
const RAPTORS_ORACLE: &str = "Trample\nWhenever a Dinosaur you control is dealt damage, it deals that much damage to any target that isn't a Dinosaur.";

fn setup(spell: &str) -> (GameScenario, ObjectId) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let spell = scenario.add_real_card(P1, spell, Zone::Hand, db);
    (scenario, spell)
}

fn red_dragon(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Wrathful Red Dragon", 5, 5, DRAGON_ORACLE)
        .with_subtypes(vec!["Dragon"])
        .with_color(vec![ManaColor::Red])
        .id()
}

fn whelp(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_real_card(
        P0,
        "Dragon Whelp",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    )
}

fn lifelink(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    scenario.add_real_card(P0, "Lifelink", Zone::Hand, shared_card_db().unwrap())
}

fn enchant(runner: &mut GameRunner, aura: ObjectId, creature: ObjectId) {
    runner.cast(aura).target_object(creature).commit();
    resolve_top(runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(creature))
    );
}

fn resolve_top(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top = runner
        .state()
        .stack
        .last()
        .expect("expected a stack entry")
        .id;
    let mut events = Vec::new();
    for _ in 0..2 {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(runner.state().stack.iter().all(|entry| entry.id != top));
    events
}

fn damage_into_prompt(runner: &mut GameRunner, spell: ObjectId, recipient: ObjectId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority to opponent");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(spell).target_object(recipient).commit();
    resolve_top(runner);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(!legal_targets(runner).is_empty());
}

fn legal_targets(runner: &GameRunner) -> &[TargetRef] {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Wrathful target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    &target_slots[0].legal_targets
}

fn choose(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .expect("select target");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn damage_events(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32, bool)> {
    events
        .iter()
        .filter_map(|event| {
            let GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } = event
            else {
                return None;
            };
            Some((*source_id, target.clone(), *amount, *is_combat))
        })
        .collect()
}

/// CR 115.4 and CR 205.3: The exclusion applies within the damage target domain.
#[test]
fn dragon_prompt_offers_only_players_and_eligible_permanents() {
    let (mut scenario, shock) = setup("Shock");
    let db = shared_card_db().unwrap();
    let host = red_dragon(&mut scenario);
    let recipient = whelp(&mut scenario);
    let opposing_dragon = scenario
        .add_creature_from_oracle(P1, "Other Dragon", 3, 3, "")
        .with_subtypes(vec!["Dragon"])
        .id();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Planeswalker", "Jace", 3, "")
        .id();
    let battle = scenario.add_real_card(P1, "Invasion of Gobakhan", Zone::Battlefield, db);
    let land = scenario.add_land(P1, "Noncreature Land").id();
    // CR 310.4b + CR 310.12a: Seed the already-entered Siege after fixture setup
    // abandons its as-enters protector choice.
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    let siege = runner.state_mut().objects.get_mut(&battle).unwrap();
    siege.chosen_attributes.push(ChosenAttribute::Player(P0));
    siege
        .counters_mut(Reader::Outside)
        .insert(CounterType::Defense, 3);

    damage_into_prompt(&mut runner, shock, recipient);
    assert_eq!(
        runner.state().objects[&recipient].damage_marked(Reader::Outside),
        2
    );
    let offered = legal_targets(&runner);
    for target in [
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Object(bears),
        TargetRef::Object(walker),
        TargetRef::Object(battle),
    ] {
        assert!(
            offered.contains(&target),
            "missing {target:?} in {offered:?}"
        );
    }
    for id in [host, recipient, opposing_dragon, land] {
        assert!(
            !offered.contains(&TargetRef::Object(id)),
            "ineligible target {id:?} offered"
        );
    }
}

fn check_dragon_damage_source(spell: &str, expected_zone: Zone, amount: u32) {
    let (mut scenario, spell) = setup(spell);
    red_dragon(&mut scenario);
    let recipient = whelp(&mut scenario);
    let aura = lifelink(&mut scenario);
    let mut runner = scenario.build();
    enchant(&mut runner, aura, recipient);

    let your_life = runner.life(P0);
    let opposing_life = runner.life(P1);
    damage_into_prompt(&mut runner, spell, recipient);
    assert_eq!(runner.state().objects[&recipient].zone, expected_zone);
    choose(&mut runner, TargetRef::Player(P1));
    let events = resolve_top(&mut runner);

    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.life(P0), your_life + amount as i32);
    assert_eq!(runner.life(P1), opposing_life - amount as i32);
    assert_eq!(
        damage_events(&events),
        [(recipient, TargetRef::Player(P1), amount, false)]
    );
}

/// CR 608.2k and CR 702.15b: The damaged Dragon deals the damage with lifelink.
#[test]
fn surviving_dragon_deals_damage_with_lifelink() {
    check_dragon_damage_source("Shock", Zone::Battlefield, 2);
}

/// CR 608.2h and CR 702.15c: The departed Dragon's lifelink uses last known information.
#[test]
fn lethally_damaged_dragon_deals_damage_with_last_known_lifelink() {
    check_dragon_damage_source("Lightning Bolt", Zone::Graveyard, 3);
}

fn check_subtype_recheck(give_dragon_type: bool) {
    let (mut scenario, shock) = setup("Shock");
    let db = shared_card_db().unwrap();
    red_dragon(&mut scenario);
    let recipient = whelp(&mut scenario);
    let aura = lifelink(&mut scenario);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Bear", "Dragon", "Shapeshifter"]
        .map(str::to_owned)
        .to_vec();
    enchant(&mut runner, aura, recipient);

    let before = runner.life(P0);
    damage_into_prompt(&mut runner, shock, recipient);
    assert!(legal_targets(&runner).contains(&TargetRef::Object(bears)));
    choose(&mut runner, TargetRef::Object(bears));
    assert_eq!(runner.state().stack.len(), 1);

    if give_dragon_type {
        let ability_index = runner.state().objects[&amoeboid]
            .abilities
            .iter()
            .position(|ability| {
                ability
                    .description
                    .as_deref()
                    .is_some_and(|text| text.contains("gains all creature types"))
            })
            .expect("Amoeboid Changeling's type-granting ability");
        runner
            .act(GameAction::ActivateAbility {
                source_id: amoeboid,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Amoeboid Changeling");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        choose(&mut runner, TargetRef::Object(bears));
        assert_eq!(runner.state().stack.len(), 2);
        resolve_top(&mut runner);
        assert_eq!(runner.state().stack.len(), 1);
    }

    assert_eq!(
        runner.state().objects[&bears]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Dragon"),
        give_dragon_type
    );
    let events = damage_events(&resolve_top(&mut runner));
    assert!(runner.state().stack.is_empty());
    if give_dragon_type {
        assert!(
            events.is_empty(),
            "illegal target received damage: {events:?}"
        );
        assert_eq!(
            runner.state().objects[&bears].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(runner.life(P0), before);
    } else {
        assert_eq!(events, [(recipient, TargetRef::Object(bears), 2, false)]);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
        assert_eq!(runner.life(P0), before + 2);
    }
}

/// CR 608.2b: A creature that gains Dragon after target selection is illegal on resolution.
#[test]
fn dragon_subtype_is_rechecked_on_resolution() {
    check_subtype_recheck(true);
}

#[test]
fn dragon_trigger_resolves_when_target_stays_non_dragon() {
    check_subtype_recheck(false);
}

/// CR 702.16b: Targeting uses the red host's color even when a green Dragon will deal the damage.
#[test]
fn protection_checks_the_trigger_host() {
    let (mut scenario, shock) = setup("Shock");
    let db = shared_card_db().unwrap();
    let host = red_dragon(&mut scenario);
    let recipient = scenario
        .add_creature_from_oracle(P0, "Green Dragon", 2, 2, "")
        .with_subtypes(vec!["Dragon"])
        .with_color(vec![ManaColor::Green])
        .id();
    let knight = scenario.add_real_card(P1, "Silver Knight", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&host].color, [ManaColor::Red]);
    assert_eq!(runner.state().objects[&recipient].color, [ManaColor::Green]);

    damage_into_prompt(&mut runner, shock, recipient);
    let offered = legal_targets(&runner);
    assert!(offered.contains(&TargetRef::Object(bears)));
    assert!(!offered.contains(&TargetRef::Object(knight)));
}

#[test]
fn raptors_exclude_dinosaurs_and_can_damage_a_player() {
    let (mut scenario, shock) = setup("Shock");
    let host = scenario
        .add_creature_from_oracle(P0, "Wrathful Raptors", 5, 5, RAPTORS_ORACLE)
        .with_subtypes(vec!["Dinosaur"])
        .id();
    let recipient = scenario
        .add_creature_from_oracle(P0, "Other Dinosaur", 3, 3, "")
        .with_subtypes(vec!["Dinosaur"])
        .id();
    let opponent_dinosaur = scenario
        .add_creature_from_oracle(P1, "Opposing Dinosaur", 3, 3, "")
        .with_subtypes(vec!["Dinosaur"])
        .id();
    let mut runner = scenario.build();

    let before = runner.life(P1);
    damage_into_prompt(&mut runner, shock, recipient);
    let offered = legal_targets(&runner);
    assert!(offered.contains(&TargetRef::Player(P1)));
    for id in [host, recipient, opponent_dinosaur] {
        assert!(
            !offered.contains(&TargetRef::Object(id)),
            "Dinosaur {id:?} offered"
        );
    }
    choose(&mut runner, TargetRef::Player(P1));
    let events = resolve_top(&mut runner);

    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.life(P1), before - 2);
    assert_eq!(
        damage_events(&events),
        [(recipient, TargetRef::Player(P1), 2, false)]
    );
}
