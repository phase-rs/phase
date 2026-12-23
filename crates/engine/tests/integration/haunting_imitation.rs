//! A single reveal instruction spans every library, including empty ones.
use crate::support::{advance_until_stack_empty_and_collect_events, shared_card_db};
use engine::game::coverage::card_face_coverage;
use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityKind;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SPELL: &str = "Haunting Imitation";
const BEARS: &str = "Grizzly Bears";
const GIANT: &str = "Hill Giant";

fn check(tops: &[Option<&str>], expected: &[&str]) {
    let db = shared_card_db().unwrap();
    let face = db.get_face_by_name(SPELL).unwrap();
    let coverage = card_face_coverage(face);
    assert!(coverage.is_supported(), "{:?}", coverage.gaps);
    assert!(face.parse_warnings.is_empty());
    assert_eq!(face.abilities.len(), 1);
    assert_eq!(face.abilities[0].kind, AbilityKind::Spell);
    let mut scenario = GameScenario::new_n_player(tops.len() as u8, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
    );
    let spell = scenario.add_real_card(P0, SPELL, Zone::Hand, db);
    let libraries: Vec<_> = tops
        .iter()
        .enumerate()
        .map(|(i, top)| {
            let player = PlayerId(i as u8);
            let id = top.map(|name| scenario.add_real_card(player, name, Zone::Library, db));
            (player, id)
        })
        .collect();
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    assert_eq!(runner.state().stack.len(), 1);
    let events = advance_until_stack_empty_and_collect_events(&mut runner);
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );

    // CR 701.20a + CR 701.20b + CR 609.3: empty seats disclose nothing.
    // Every card shown stays on top of its owner's library.
    let shown: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.as_slice())),
            _ => None,
        })
        .collect();
    let expected_shown: Vec<_> = libraries
        .iter()
        .filter_map(|(player, id)| id.as_ref().map(|id| (*player, std::slice::from_ref(id))))
        .collect();
    assert_eq!(shown, expected_shown, "{tops:?}");
    for (player, id) in libraries {
        assert_eq!(state.library_of(player).front().copied(), id);
    }

    // CR 608.2m + CR 608.2n: a successful self-return precedes spell cleanup.
    let destination = if expected.is_empty() {
        Zone::Hand
    } else {
        Zone::Graveyard
    };
    let exits: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to,
                ..
            } if *object_id == spell => Some(*to),
            _ => None,
        })
        .collect();
    assert_eq!(exits, [destination], "{tops:?}");
    assert_eq!(state.objects[&spell].zone, destination);
    assert_eq!(state.players[0].hand.contains(&spell), expected.is_empty());

    // CR 707.2 + CR 707.9a + CR 707.9b: retain each source's name and
    // creature type, with the printed additions and base power/toughness.
    let mut names = Vec::new();
    for token in state.objects.values().filter(|o| o.is_token) {
        assert_eq!(token.zone, Zone::Battlefield);
        assert_eq!(token.controller, P0);
        assert!(token.card_types.core_types.contains(&CoreType::Creature));
        let retained = match token.name.as_str() {
            BEARS => "Bear",
            GIANT => "Giant",
            other => panic!("unexpected token {other}"),
        };
        for subtype in [retained, "Spirit"] {
            assert!(token.card_types.subtypes.iter().any(|s| s == subtype));
        }
        assert_eq!(token.power(Reader::Outside), Some(1));
        assert_eq!(token.toughness(Reader::Outside), Some(1));
        assert!(object_has_effective_keyword_kind(
            state,
            token.id,
            KeywordKind::Flying
        ));
        names.push(token.name.as_str());
    }
    names.sort_unstable();
    assert_eq!(names, expected, "{tops:?}");
}

#[test]
fn first_seat_only() {
    check(&[Some(BEARS), Some("Forest")], &[BEARS]);
    check(&[Some(BEARS), Some("Forest"), Some("Island")], &[BEARS]);
}

#[test]
fn middle_seat_only() {
    check(&[Some("Island"), Some(GIANT), Some("Forest")], &[GIANT]);
}

#[test]
fn last_seat_only() {
    check(&[Some("Forest"), Some(GIANT)], &[GIANT]);
    check(&[Some("Forest"), Some("Island"), Some(GIANT)], &[GIANT]);
}

#[test]
fn two_different_creatures() {
    check(&[Some(GIANT), Some(BEARS)], &[BEARS, GIANT]);
    check(&[Some(BEARS), Some("Island"), Some(GIANT)], &[BEARS, GIANT]);
}

#[test]
fn lands_only() {
    check(&[Some("Forest"), Some("Island")], &[]);
    check(&[Some("Forest"), Some("Island"), Some("Forest")], &[]);
}

#[test]
fn empty_final_seat_after_hit() {
    check(&[Some(GIANT), None], &[GIANT]);
    check(&[Some("Island"), Some(GIANT), None], &[GIANT]);
}

#[test]
fn all_empty() {
    check(&[None, None], &[]);
    check(&[None, None, None], &[]);
}

// CR 614.12a: Caprichrome's copy devours as it enters, before the return is
// checked. What it sacrifices, or nothing, does not change what was revealed.
#[test]
fn devouring_copy_does_not_return_the_spell() {
    let db = shared_card_db().unwrap();
    for (other, devours) in [
        ("Forest", true),
        ("Forest", false),
        (BEARS, true),
        (BEARS, false),
    ] {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
        );
        let spell = scenario.add_real_card(P0, SPELL, Zone::Hand, db);
        let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Caprichrome", Zone::Library, db);
        scenario.add_real_card(P1, other, Zone::Library, db);
        let mut runner = scenario.build();
        runner.cast(spell).commit();
        advance_until_stack_empty_and_collect_events(&mut runner);
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::EffectZoneChoice { player: P0, cards, .. } if cards == &[ring]),
            "{:?}",
            runner.state().waiting_for
        );
        let cards = if devours { vec![ring] } else { vec![] };
        runner.act(GameAction::SelectCards { cards }).unwrap();
        advance_until_stack_empty_and_collect_events(&mut runner);
        let state = runner.state();
        assert!(state.stack.is_empty());
        assert_eq!(
            state.objects[&spell].zone,
            Zone::Graveyard,
            "{other}, devours: {devours}"
        );
        let devoured = state.objects[&ring].zone == Zone::Graveyard;
        assert_eq!(devoured, devours);
        // CR 702.82c: the 1/1 copy has a counter for a devoured artifact.
        let mut tokens: Vec<_> = state
            .objects
            .values()
            .filter(|object| object.is_token)
            .map(|token| (token.name.as_str(), token.power(Reader::Outside)))
            .collect();
        tokens.sort_unstable();
        let mut expected = vec![("Caprichrome", Some(1 + i32::from(devours)))];
        if other == BEARS {
            expected.push((BEARS, Some(1)));
        }
        assert_eq!(tokens, expected);
    }
}
