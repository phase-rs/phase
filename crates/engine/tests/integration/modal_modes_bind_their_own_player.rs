//! CR 700.2: "their graveyard" in a chosen mode names that mode's own target
//! player, whichever modes were chosen before it.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DONNIE_AND_APRIL: &str = "When Donnie & April enter, choose one or both. Each mode must target a different player.\n• Target player draws two cards.\n• Target player returns an artifact, instant, or sorcery card from their graveyard to their hand.";
const OBSCURA_CONFLUENCE: &str = "Choose three. You may choose the same mode more than once.\n• Until end of turn, target creature loses all abilities and has base power and toughness 1/1.\n• Target creature connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on that creature.)\n• Target player returns a creature card from their graveyard to their hand.";
const SCOUR_FOR_SCRAP: &str = "Choose one or both —\n• Search your library for an artifact card, reveal it, put it into your hand, then shuffle.\n• Return target artifact card from your graveyard to your hand.";
const SURGE_OF_SALVATION: &str = "You and permanents you control gain hexproof until end of turn. Prevent all damage that black and/or red sources would deal to creatures you control this turn.";

#[test]
fn donnie_and_april_second_mode_reads_its_own_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [mine, theirs] = [P0, P1].map(|player| {
        [(); 2].map(|()| scenario.add_spell_to_graveyard(player, "Shock", true).id())
    });
    scenario.with_library_top(P0, &["A", "B", "C"]);
    let duo = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Donnie & April, Adorkable Duo",
            2,
            2,
            DONNIE_AND_APRIL,
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(duo).resolve();
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 1],
        })
        .expect("both modes are chosen");
    for player in [P0, P1] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("each mode targets its player");
    }
    runner.advance_until_stack_empty();
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    assert_eq!(cards.to_vec(), theirs.to_vec());
    runner
        .act(GameAction::SelectCards {
            cards: vec![theirs[0]],
        })
        .expect("the second mode's player picks a card");
    let zone = |id| runner.state().objects[&id].zone;
    assert_eq!(theirs.map(zone), [Zone::Hand, Zone::Graveyard]);
    assert_eq!(mine.map(zone), [Zone::Graveyard; 2]);
}

/// CR 608.2b + CR 702.11c: P1 gains hexproof in response, so the return mode's
/// target is illegal. The draw still happens; nobody returns a card, neither
/// from P1's graveyard nor from the caster's.
#[test]
fn donnie_and_april_return_mode_skips_a_player_with_hexproof() {
    for caster_graveyard in [0, 2] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut graveyards: Vec<_> = (0..caster_graveyard)
            .map(|_| scenario.add_spell_to_graveyard(P0, "Shock", true).id())
            .collect();
        graveyards
            .extend([(); 2].map(|()| scenario.add_spell_to_graveyard(P1, "Shock", true).id()));
        scenario.with_library_top(P0, &["A", "B", "C"]);
        let duo = scenario
            .add_creature_to_hand_from_oracle(
                P0,
                "Donnie & April, Adorkable Duo",
                2,
                2,
                DONNIE_AND_APRIL,
            )
            .with_mana_cost(ManaCost::zero())
            .id();
        let surge = scenario
            .add_spell_to_hand_from_oracle(P1, "Surge of Salvation", true, SURGE_OF_SALVATION)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(duo).resolve();
        runner
            .act(GameAction::SelectModes {
                indices: vec![0, 1],
            })
            .expect("both modes are chosen");
        for player in [P0, P1] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(player)),
                })
                .expect("each mode targets its player");
        }
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes with the trigger on the stack");
        runner.cast(surge).commit();
        assert_eq!(runner.state().stack.len(), 2, "Surge is above the trigger");
        runner.advance_until_stack_empty();

        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "nobody is asked for a card: {:?}",
            runner.state().waiting_for
        );
        let zone = |id: &_| runner.state().objects[id].zone;
        assert_eq!(runner.state().players[0].hand.len(), 2, "P0 drew two");
        assert!(graveyards.iter().all(|id| zone(id) == Zone::Graveyard));
        assert_eq!(zone(&surge), Zone::Graveyard, "Surge of Salvation resolved");
    }
}

/// CR 700.2d + CR 608.2b + CR 702.11c: the same mode is chosen three times, for
/// P1, P0 and P1, and P1 gains hexproof in response. Each mode is judged by its
/// own target, so the middle one still happens between two that do nothing.
#[test]
fn obscura_confluence_legal_mode_resolves_between_two_illegal_ones() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [mine, theirs] = [P0, P1].map(|player| {
        ["Grizzly Bears", "Hill Giant"]
            .map(|name| scenario.add_creature_to_graveyard(player, name, 2, 2).id())
    });
    let confluence = scenario
        .add_spell_to_hand_from_oracle(P0, "Obscura Confluence", true, OBSCURA_CONFLUENCE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let surge = scenario
        .add_spell_to_hand_from_oracle(P1, "Surge of Salvation", true, SURGE_OF_SALVATION)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(confluence)
        .modes(&[2, 2, 2])
        .target_players(&[P1, P0, P1])
        .commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with Obscura Confluence on the stack");
    runner.cast(surge).commit();
    assert_eq!(runner.state().stack.len(), 2, "Surge is above the spell");
    runner.advance_until_stack_empty();

    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0, "only the second mode asks for a card");
    let mut offered = cards.to_vec();
    offered.sort();
    assert_eq!(offered, mine);
    runner
        .act(GameAction::SelectCards {
            cards: vec![mine[1]],
        })
        .expect("P0 picks a creature card");

    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the third mode asks nobody: {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty() && state.resolving_stack_entry.is_none());
    let zone = |id| state.objects[&id].zone;
    assert_eq!(mine.map(zone), [Zone::Graveyard, Zone::Hand]);
    assert_eq!(theirs.map(zone), [Zone::Graveyard; 2]);
    assert_eq!(zone(surge), Zone::Graveyard, "Surge of Salvation resolved");
}

/// CR 601.2c + CR 700.2c: a search is not a target, and it doesn't hide the
/// target of the mode that follows it.
#[test]
fn scour_for_scrap_search_mode_keeps_the_return_modes_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [left, returned] = ["Sol Ring", "Mind Stone"].map(|name| {
        scenario
            .add_spell_to_graveyard(P0, name, false)
            .as_artifact()
            .id()
    });
    let library = ["Ornithopter", "Memnite"].map(|name| {
        scenario
            .add_spell_to_library_top(P0, name, false)
            .as_artifact()
            .id()
    });
    let creature = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let scour = scenario
        .add_spell_to_hand_from_oracle(P0, "Scour for Scrap", true, SCOUR_FOR_SCRAP)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(scour)
        .modes(&[0, 1])
        .target_objects(&[returned])
        .commit();
    let spell = runner
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability());
    let return_mode = std::iter::successors(spell, |node| node.sub_ability.as_deref())
        .find(|node| node.modal_instruction_ordinal == Some(1))
        .expect("Scour for Scrap is on the stack with both modes");
    assert_eq!(
        return_mode.targets,
        [TargetRef::Object(returned)],
        "the return mode has Mind Stone as its target before anything resolves"
    );

    runner.advance_until_stack_empty();
    let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no search: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    let mut offered = cards.to_vec();
    offered.sort();
    assert_eq!(offered, library, "only the library's artifact cards");
    runner
        .act(GameAction::SelectCards {
            cards: vec![library[1]],
        })
        .expect("an artifact card is found");

    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty() && state.resolving_stack_entry.is_none());
    let zone = |id| state.objects[&id].zone;
    assert_eq!(library.map(zone), [Zone::Library, Zone::Hand]);
    assert_eq!([left, returned].map(zone), [Zone::Graveyard, Zone::Hand]);
    assert_eq!(zone(creature), Zone::Library);
}
