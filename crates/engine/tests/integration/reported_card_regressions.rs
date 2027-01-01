//! Printed-card regressions for reported issues that current rules handling already
//! covers: #4221, #4724 and #4747.

use crate::support::shared_card_db;
use engine::game::effects::search_library::is_zone_choice;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn fund(s: &mut GameScenario, colors: &[ManaType]) {
    s.with_mana_pool(
        P0,
        colors
            .iter()
            .map(|&c| ManaUnit::new(c, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
}

fn choose_trigger(r: &mut GameRunner, target: TargetRef) {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected trigger target, got {:?}", r.state().waiting_for)
    };
    let slot = &target_slots[selection.current_slot];
    assert!(slot.legal_targets.contains(&target), "missing {target:?}");
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("choose trigger target");
}

fn assert_attachment(r: &GameRunner, attachment: ObjectId, host: ObjectId) {
    let obj = &r.state().objects[&attachment];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(
        obj.attached_to.as_ref().and_then(|t| t.as_object()),
        Some(host)
    );
    assert!(r.state().objects[&host].attachments.contains(&attachment));
}

fn plus_counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

// #4221
#[test]
fn cauldron_grants_the_exiled_ability_to_an_earthbent_land() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let cauldron = card(&mut s, P0, "Agatha's Soul Cauldron", Zone::Battlefield);
    let donor = card(&mut s, P0, "Prodigal Sorcerer", Zone::Graveyard);
    let bearer = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let cub = card(&mut s, P0, "Badgermole Cub", Zone::Hand);
    let bent = card(&mut s, P0, "Forest", Zone::Battlefield);
    let inert = card(&mut s, P0, "Forest", Zone::Battlefield);
    let arbor = card(&mut s, P0, "Dryad Arbor", Zone::Battlefield);
    s.with_counter(inert, CounterType::Plus1Plus1, 1);
    fund(&mut s, &[ManaType::Green; 2]);
    let mut r = s.build();
    // CR 613.1d + CR 613.1f: earthbending makes the Forest a creature in layer 4, so
    // the Cauldron grants it the ping in layer 6.
    r.activate(cauldron, 0)
        .target_objects(&[donor, bearer])
        .resolve();
    settled(&r);
    assert_eq!(r.state().objects[&donor].zone, Zone::Exile);
    assert_eq!(plus_counters(&r, bearer), 1);
    assert_eq!(plus_counters(&r, bent), 0);
    r.cast(cub).target_object(bent).resolve();
    settled(&r);
    for (id, creature, counters) in [(bent, true, 1), (inert, false, 1), (arbor, true, 0)] {
        let obj = &r.state().objects[&id];
        assert!(obj.card_types.core_types.contains(&CoreType::Land));
        assert_eq!(
            obj.card_types.core_types.contains(&CoreType::Creature),
            creature
        );
        assert_eq!(plus_counters(&r, id), counters);
        assert!(!obj.tapped);
    }
    let index = r.state().objects[&bent]
        .granted_abilities_from
        .expect("earthbent Forest gains the ping");
    for id in [inert, arbor] {
        assert!(r.state().objects[&id].granted_abilities_from.is_none());
        assert!(
            r.act(GameAction::ActivateAbility {
                source_id: id,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
            "ineligible land {id:?} activated the granted ability"
        );
        settled(&r);
    }
    let life = r.life(P1);
    r.activate(bent, index).target_player(P1).resolve();
    settled(&r);
    assert!(r.state().objects[&bent].tapped);
    assert_eq!(r.life(P1), life - 1);
}

// #4724, CR 701.23a: the search finds the Web and attaches it to the chosen target.
fn spinner(origin: Zone) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spider = card(&mut s, P0, "Arachnus Spinner", Zone::Battlefield);
    let web = card(&mut s, P0, "Arachnus Web", origin);
    card(&mut s, P0, "Island", Zone::Library);
    let other = card(&mut s, P1, "Memnite", Zone::Battlefield);
    let host = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();
    r.activate(spider, 0)
        .target_object(host)
        .pay_with(&[spider])
        .resolve();
    // CR 608.2d: "and/or" asks which zones to search; branch 0 is both.
    assert!(
        is_zone_choice(&r.state().waiting_for),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseBranch { index: 0 })
        .expect("search both zones");
    assert!(
        matches!(&r.state().waiting_for,
        WaitingFor::SearchChoice { player: P0, cards, count: 1, .. } if cards.as_slice() == [web]),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().objects[&spider].tapped);
    assert_eq!(r.state().objects[&web].zone, origin);
    r.act(GameAction::SelectCards { cards: vec![web] })
        .expect("find the Web");
    settled(&r);
    assert_attachment(&r, web, host);
    assert_eq!(r.state().objects[&web].name, "Arachnus Web");
    assert!(r.state().objects[&other].attachments.is_empty());
    assert!(r.state().objects[&spider].attached_to.is_none());
    assert_eq!(r.state().objects[&spider].zone, Zone::Battlefield);
    assert_eq!(
        r.state()
            .battlefield
            .iter()
            .filter(|&&id| r.state().objects[&id].name == "Arachnus Spinner")
            .count(),
        1
    );
}

#[test]
fn arachnus_spinner_finds_web_in_library() {
    spinner(Zone::Library);
}

#[test]
fn arachnus_spinner_finds_web_in_graveyard() {
    spinner(Zone::Graveyard);
}

// #4747, CR 603.3d: the tap clause has its own opponent target.
#[test]
fn assassin_gauntlet_attaches_and_taps_only_the_chosen_opponents_creatures() {
    let p2 = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let gauntlet = card(&mut s, P0, "Assassin Gauntlet", Zone::Hand);
    let teams = [P0, P1, p2].map(|p| {
        [
            card(&mut s, p, "Memnite", Zone::Battlefield),
            card(&mut s, p, "Grizzly Bears", Zone::Battlefield),
        ]
    });
    fund(&mut s, &[ManaType::Blue; 3]);
    let mut r = s.build();
    assert!(teams
        .iter()
        .flatten()
        .all(|id| !r.state().objects[id].tapped));
    let host = teams[0][1];
    r.cast(gauntlet).commit();
    r.resolve_top();
    choose_trigger(&mut r, TargetRef::Object(host));
    choose_trigger(&mut r, TargetRef::Player(p2));
    r.resolve_top();
    settled(&r);
    assert_attachment(&r, gauntlet, host);
    for (i, pair) in teams.into_iter().enumerate() {
        for id in pair {
            assert_eq!(
                r.state().objects[&id].tapped,
                i == 2,
                "P{i} creature {id:?}"
            );
        }
    }
}
