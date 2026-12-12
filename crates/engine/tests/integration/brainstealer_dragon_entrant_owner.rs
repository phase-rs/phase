use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);

fn resolve_bribery(runner: &mut GameRunner, spell: ObjectId, owner: PlayerId, entrant: ObjectId) {
    runner.cast(spell).target_player(owner).commit();
    runner.resolve_top();
    let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("Bribery must prompt its caster to search the targeted library");
    };
    assert_eq!(*player, P0);
    assert!(cards.contains(&entrant));
    runner
        .act(GameAction::SelectCards {
            cards: vec![entrant],
        })
        .expect("choose the creature to put onto the battlefield");
}

fn assert_entrant_trigger(runner: &GameRunner, entrant: ObjectId, owner: PlayerId) {
    let creature = &runner.state().objects[&entrant];
    assert_eq!(creature.zone, Zone::Battlefield);
    assert_eq!(creature.controller, P0);
    assert_eq!(creature.owner, owner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Brainstealer queues one trigger"
    );
    assert!(runner.state().stack[0]
        .ability()
        .is_some_and(|ability| ability.targets.is_empty()));
}

/// CR 110.2 + CR 608.2h: entrants keep their owners and the trigger reads their mana values.
#[test]
fn cz309_brainstealer_drains_each_entrant_owner_using_live_or_last_known_mana_value() {
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // Parse the printed Dragon here so this runtime test covers the owner binding.
    let dragon = db
        .get_face_by_name("Brainstealer Dragon")
        .expect("Dragon fixture");
    scenario
        .add_creature_from_oracle(
            P0,
            &dragon.name,
            6,
            6,
            dragon.oracle_text.as_deref().expect("Dragon Oracle text"),
        )
        .with_mana_cost(dragon.mana_cost.clone());
    let live = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let bounced = scenario.add_real_card(P2, "Clone", Zone::Library, db);
    let first_bribery = scenario.add_real_card(P0, "Bribery", Zone::Hand, db);
    let second_bribery = scenario.add_real_card(P0, "Bribery", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let own = scenario.add_real_card(P0, "Memnite", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..11)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    resolve_bribery(&mut runner, first_bribery, P1, live);
    assert_entrant_trigger(&runner, live, P1);
    runner.resolve_top();
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [20, 18, 20]
    );
    assert_eq!(runner.state().objects[&live].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());

    resolve_bribery(&mut runner, second_bribery, P2, bounced);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("Clone must offer its copy replacement");
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_name == "Clone")
        .expect("Clone's replacement is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("apply Clone's replacement");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyTargetChoice { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(live)),
        })
        .expect("Clone enters as a copy of Grizzly Bears");
    assert_entrant_trigger(&runner, bounced, P2);
    assert_eq!(runner.state().objects[&bounced].name, "Grizzly Bears");
    assert_eq!(runner.state().objects[&bounced].effective_mana_value(), 2);
    runner.cast(unsummon).target_object(bounced).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bounced].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bounced].name, "Clone");
    assert_eq!(runner.state().objects[&bounced].effective_mana_value(), 4);
    assert!(runner.state().players[P2.0 as usize]
        .hand
        .contains(&bounced));
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the Dragon trigger is still queued"
    );
    runner.resolve_top();
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [20, 18, 18]
    );
    assert!(runner.state().stack.is_empty());

    runner.cast(own).commit();
    for _ in 0..runner.state().players.len() {
        runner.act(GameAction::PassPriority).expect("pass priority");
        if runner.state().objects[&own].zone == Zone::Battlefield {
            break;
        }
    }
    assert_eq!(runner.state().objects[&own].zone, Zone::Battlefield);
    assert!(
        runner.state().stack.is_empty(),
        "a self-owned entrant queues no trigger"
    );
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [20, 18, 18]
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().resolution_stack.is_empty());
}
