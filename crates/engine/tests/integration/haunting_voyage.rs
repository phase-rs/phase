use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ChoiceType;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const HAUNTING_VOYAGE: &str = "Choose a creature type. Return up to two creature cards of that type from your graveyard to the battlefield. If this spell was foretold, return all creature cards of that type from your graveyard to the battlefield instead.\nForetell {5}{B}{B} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
}

// CR 702.143a: Foretell now and cast on a later turn.
fn foretell_and_wait(r: &mut GameRunner, voyage: ObjectId) {
    let turn = r.state().turn_number;
    r.act(GameAction::Foretell {
        object_id: voyage,
        card_id: r.state().objects[&voyage].card_id,
    })
    .expect("pay two to foretell");
    assert_eq!(r.state().objects[&voyage].zone, Zone::Exile);
    for _ in 0..100 {
        if r.state().turn_number == turn + 2
            && r.state().active_player == P0
            && r.state().phase == Phase::PreCombatMain
        {
            settled(r);
            assert_eq!(r.state().objects[&voyage].zone, Zone::Exile);
            return;
        }
        match &r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("no attacks");
            }
            other => panic!("unexpected prompt before next main phase: {other:?}"),
        }
    }
    panic!("never reached our next main phase");
}

fn voyage(foretold: bool, creature_type: &str, returned: &[usize]) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand(P0, "Haunting Voyage", false)
        .from_oracle_text_with_keywords(&["Foretell"], HAUNTING_VOYAGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 4,
        })
        .id();
    let goblins = [(); 3].map(|_| card(&mut s, P0, "Raging Goblin", Zone::Graveyard));
    let zombie = card(&mut s, P0, "Walking Corpse", Zone::Graveyard);
    let theirs = card(&mut s, P1, "Raging Goblin", Zone::Graveyard);
    for p in [P0, P1] {
        for _ in 0..3 {
            card(&mut s, p, "Island", Zone::Library);
        }
    }
    let swamps: Vec<_> = (0..7)
        .map(|_| card(&mut s, P0, "Swamp", Zone::Battlefield))
        .collect();
    s.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
            if foretold { 2 } else { 6 }
        ],
    );
    let mut r = s.build();
    if foretold {
        foretell_and_wait(&mut r, spell);
        for id in swamps {
            let (_, _, grouped) = legal_actions_full(r.state());
            let tap = grouped[&id]
                .iter()
                .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
                .expect("Swamp offers black mana")
                .clone();
            r.act(tap).expect("tap Swamp");
        }
        assert_eq!(r.state().players[0].mana_pool.total(), 7);
    }
    r.cast(spell).commit();
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    // CR 115.1a: The spell has no targets.
    assert_eq!(r.state().stack.len(), 1);
    let spell_ability = r.state().stack[0].ability().expect("spell ability");
    assert!(spell_ability.targets.is_empty());

    // CR 608.2d + CR 205.3e: Choose an existing creature type on resolution.
    r.resolve_top();
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::CreatureType { .. },
        options,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected a creature type, got {:?}", r.state().waiting_for);
    };
    assert!(options.iter().any(|t| t == creature_type));
    for invalid in ["Artifact", "Snow", "Aura"] {
        assert!(!options.iter().any(|t| t == invalid));
    }
    r.act(GameAction::ChooseOption {
        choice: creature_type.into(),
    })
    .expect("choose creature type");
    // CR 614.15: Only the ordinary return asks for a subset.
    if !foretold {
        assert!(
            matches!(&r.state().waiting_for,
            WaitingFor::EffectZoneChoice { player: P0, cards, min_count: 0, count: 2, .. }
            if cards.len() == 3 && goblins.iter().all(|id| cards.contains(id))),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::SelectCards {
            cards: returned.iter().map(|&i| goblins[i]).collect(),
        })
        .expect("choose up to two Goblins");
    }
    settled(&r);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    for (i, id) in goblins.into_iter().enumerate() {
        let expected = if returned.contains(&i) {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(r.state().objects[&id].zone, expected, "Goblin {i}");
    }
    for id in [zombie, theirs] {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
}

#[test]
fn normal_cast_returns_two_nonadjacent_goblins() {
    voyage(false, "Goblin", &[2, 0]);
}

#[test]
fn normal_cast_can_leave_all_three_goblins() {
    voyage(false, "Goblin", &[]);
}

#[test]
fn foretold_cast_returns_every_matching_card_without_a_subset_choice() {
    voyage(true, "Goblin", &[0, 1, 2]);
}

#[test]
fn foretold_cast_requires_a_type_even_when_it_has_no_matches() {
    voyage(true, "Elf", &[]);
}
