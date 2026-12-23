//! Public-action controls for separate and shared destruction instructions.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, InstructionJoin};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    BatchCompletion, BatchDeliveryStage, GameState, PersistedGameState, StagedMemberOperation,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolution::ResolutionFrame;
use engine::types::zones::Zone;

const CALMING_VERSE: &str = "Destroy all enchantments you don't control. Then if you control an untapped land, destroy all enchantments you control.";
const BACK_TO_NATURE: &str = "Destroy all enchantments.";
const FIGHT_TO_THE_DEATH: &str = "Destroy all blocking creatures and all blocked creatures.";
const WRATH_OF_GOD: &str = "Destroy all creatures. They can't be regenerated.";
const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const SPIDER_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has reach. (It can block creatures with flying.)\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";

fn main_phase(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn calming_verse_scenario() -> GameScenario {
    main_phase(&[
        ManaType::Green,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ])
}

fn add_calming_verse(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Calming Verse", false, CALMING_VERSE)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        })
        .id()
}

fn pass_to_resolve_spell(cast: &mut CastCommit<'_>) -> Vec<GameEvent> {
    assert_eq!(
        cast.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    cast.act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_eq!(
        cast.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    cast.act(GameAction::PassPriority)
        .expect("P1 passes priority")
        .events
}

fn assert_destroy_chain(state: &GameState, spell: ObjectId, second_join: InstructionJoin) {
    let entry = state.stack.last().expect("committed spell on the stack");
    assert_eq!(entry.source_id, spell);
    let first = entry.ability().expect("spell has a resolved ability");
    assert!(matches!(&first.effect, Effect::DestroyAll { .. }));
    assert_eq!(first.instruction_join, Some(InstructionJoin::Own));
    let second = first.sub_ability.as_deref().expect("second destroy clause");
    assert!(matches!(&second.effect, Effect::DestroyAll { .. }));
    assert_eq!(second.instruction_join, Some(second_join));
}

fn battlefield_departures(events: &[GameEvent]) -> Vec<(ObjectId, Zone)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to,
                ..
            } => Some((*object_id, *to)),
            _ => None,
        })
        .collect()
}

fn assert_death_records_once(state: &GameState, objects: [ObjectId; 2]) {
    for object in objects {
        let records = state.zone_changes_this_turn.iter().filter(|record| {
            record.object_id == object
                && record.from_zone == Some(Zone::Battlefield)
                && record.to_zone == Zone::Graveyard
        });
        assert_eq!(records.count(), 1, "one death record per object");
    }
}

fn assert_settled(state: &GameState, chainsaw: ObjectId, revs: u32) {
    assert!(state.stack.is_empty(), "remaining stack: {:?}", state.stack);
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority {
            player: state.active_player,
        }
    );
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("resolution state settled at normal priority");
    let chainsaw = &state.objects[&chainsaw];
    assert_eq!(chainsaw.zone, Zone::Battlefield);
    assert_eq!(
        chainsaw
            .counters(Reader::Outside)
            .get(&CounterType::Generic("rev".into()))
            .copied()
            .unwrap_or_default(),
        revs,
        "Chainsaw puts a rev counter on itself for each death occurrence"
    );
}

/// CR 608.2c + CR 603.2c: the two instructions cause separate death occurrences.
/// On cddec394a both Coursers died, but Chainsaw received only one rev counter.
#[test]
fn calming_verse_two_destroy_instructions_fire_chainsaw_twice() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = calming_verse_scenario();
    let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
    let own = scenario.add_real_card(P0, "Courser of Kruphix", Zone::Battlefield, db);
    let opposing = scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db);
    let land = scenario.add_land(P0, "Forest").id();
    let spell = add_calming_verse(&mut scenario);
    let mut runner = scenario.build();
    let mut cast = runner.cast(spell).commit();
    assert_destroy_chain(cast.state(), spell, InstructionJoin::Own);
    assert!(!cast.state().objects[&land].tapped);

    let events = pass_to_resolve_spell(&mut cast);
    assert_eq!(
        battlefield_departures(&events),
        [(opposing, Zone::Graveyard), (own, Zone::Graveyard)]
    );
    assert_eq!(cast.state().players[0].graveyard.len(), 2);
    assert!(cast.state().players[0].graveyard.contains(&own));
    assert!(cast.state().players[0].graveyard.contains(&spell));
    assert_eq!(cast.state().players[1].graveyard.len(), 1);
    assert!(cast.state().players[1].graveyard.contains(&opposing));
    assert_eq!(cast.state().objects[&land].zone, Zone::Battlefield);

    let outcome = cast.resolve();
    assert_settled(outcome.state(), chainsaw, 2);
}

/// CR 603.2c + CR 603.10a: the two deaths are part of the same destruction.
/// Both deaths and the one rev counter were also verified on cddec394a.
#[test]
fn back_to_nature_destroys_both_coursers_in_one_occurrence() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = main_phase(&[ManaType::Green, ManaType::Colorless]);
    let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
    let own = scenario.add_real_card(P0, "Courser of Kruphix", Zone::Battlefield, db);
    let opposing = scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Back to Nature", true, BACK_TO_NATURE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .id();

    let mut runner = scenario.build();
    let mut cast = runner.cast(spell).commit();
    let events = pass_to_resolve_spell(&mut cast);
    let mut departures = battlefield_departures(&events);
    departures.sort_by_key(|(object, _)| *object);
    let mut expected = [(own, Zone::Graveyard), (opposing, Zone::Graveyard)];
    expected.sort_by_key(|(object, _)| *object);
    assert_eq!(departures, expected);
    assert_death_records_once(cast.state(), [own, opposing]);

    let outcome = cast.resolve();
    assert_settled(outcome.state(), chainsaw, 1);
}

/// CR 509.1a, 509.1h + CR 603.2c: both combat roles are reached by one instruction.
/// Both deaths and the one rev counter were also verified on cddec394a.
#[test]
fn fight_to_the_death_reaches_both_combat_roles_in_one_occurrence() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = main_phase(&[]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
    let blocker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let attacker = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fight to the Death", true, FIGHT_TO_THE_DEATH)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red, ManaCostShard::White],
        })
        .id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::DeclareAttackers);
    // Pass through P0's turn without attacks to reach the opposing attack.
    runner
        .declare_attackers(&[])
        .expect("P0 declares no attackers");
    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::DeclareAttackers);
    assert_eq!(runner.state().active_player, P1);
    let attack = runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1 declares the attacker");
    assert!(attack.events.iter().any(|event| matches!(
        event,
        GameEvent::AttackersDeclared { attacks, .. }
            if attacks.as_slice() == [(attacker, AttackTarget::Player(P0))]
    )));
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes after declaring attackers");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes after declaring attackers");
    let block = runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("P0 declares the blocker");
    assert!(block.events.iter().any(|event| matches!(
        event,
        GameEvent::BlockersDeclared { assignments, ..}
            if assignments.as_slice() == [(blocker, attacker)]
    )));
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P1 yields to P0");

    let mut cast = runner.cast(spell).commit();
    assert_destroy_chain(cast.state(), spell, InstructionJoin::ListSlot);
    let events = pass_to_resolve_spell(&mut cast);
    let departures = battlefield_departures(&events);
    assert_eq!(departures.len(), 2);
    assert!(departures.contains(&(blocker, Zone::Graveyard)));
    assert!(departures.contains(&(attacker, Zone::Graveyard)));

    let outcome = cast.resolve();
    assert_settled(outcome.state(), chainsaw, 1);
}

/// CR 608.2c + CR 603.2c: an empty or skipped instruction does not add a death.
/// Each case already produced one death and one rev counter on cddec394a.
#[test]
fn calming_verse_empty_or_skipped_instruction_adds_no_rev() {
    let db = shared_card_db().expect("integration card database");
    for (has_opposing_courser, tapped_forest) in [(true, true), (false, false)] {
        let mut scenario = calming_verse_scenario();
        let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
        let own = scenario.add_real_card(P0, "Courser of Kruphix", Zone::Battlefield, db);
        let opposing = has_opposing_courser
            .then(|| scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db));
        let land = scenario.add_land(P0, "Forest").id();
        let spell = add_calming_verse(&mut scenario);
        let mut runner = scenario.build();
        runner.state_mut().objects.get_mut(&land).unwrap().tapped = tapped_forest;
        let mut cast = runner.cast(spell).commit();
        assert_eq!(cast.state().objects[&land].tapped, tapped_forest);
        let events = pass_to_resolve_spell(&mut cast);
        assert_eq!(
            battlefield_departures(&events),
            [(opposing.unwrap_or(own), Zone::Graveyard)],
            "tapped Forest: {tapped_forest}"
        );
        let own_zone = if tapped_forest {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(cast.state().objects[&own].zone, own_zone);

        let outcome = cast.resolve();
        assert_settled(outcome.state(), chainsaw, 1);
    }
}

fn add_umbra_pair(scenario: &mut GameScenario) -> [ObjectId; 2] {
    [("Hyena Umbra", HYENA_UMBRA), ("Spider Umbra", SPIDER_UMBRA)].map(|(name, oracle)| {
        scenario
            .add_enchantment_from_oracle(P0, name, oracle)
            .with_subtypes(vec!["Aura"])
            .id()
    })
}

fn attach_umbra_pair(runner: &mut GameRunner, auras: [ObjectId; 2], host: ObjectId) {
    for aura in auras {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        let aura = &runner.state().objects[&aura];
        assert_eq!(aura.controller, P0);
        assert_eq!(
            aura.attached_to.and_then(|target| target.as_object()),
            Some(host)
        );
    }
    engine::game::layers::flush_layers(runner.state_mut());
}

fn verify_umbra_prompt(state: &GameState, host: ObjectId, mut auras: [ObjectId; 2]) -> usize {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &state.waiting_for
    else {
        panic!(
            "expected an Umbra armor choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(
        state
            .pending_replacement
            .as_ref()
            .and_then(|pending| pending.proposed.affected_object_id()),
        Some(host)
    );
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("the Umbra armor prompt has a valid resolution state");
    let chosen = auras[0];
    auras.sort();
    let mut offered: Vec<_> = candidates
        .iter()
        .map(|candidate| candidate.source_id)
        .collect();
    offered.sort();
    assert_eq!(offered, auras);
    candidates
        .iter()
        .position(|candidate| candidate.source_id == chosen)
        .expect("Hyena Umbra is an offered replacement")
}

fn assert_staged_umbra_prompt(state: &GameState, spell: ObjectId, host: ObjectId) {
    let owner = state
        .active_batch_delivery()
        .expect("the replacement prompt holds its staged destruction owner");
    assert!(matches!(
        &owner.completion,
        Some(BatchCompletion::DestroyPopulationSettled { ability, .. })
            if ability.source_id == spell && matches!(&ability.effect, Effect::DestroyAll { .. })
    ));
    let staged = owner
        .staged
        .as_ref()
        .expect("the owner tracks its population");
    assert_eq!(staged.stage, BatchDeliveryStage::Approving);
    let [member] = staged.members.as_slice() else {
        panic!("expected one destruction member, got {:?}", staged.members);
    };
    assert_eq!(member.identity.object_id, host);
    assert_eq!(staged.asking, Some(member.identity));
    assert!(matches!(
        member.operation,
        StagedMemberOperation::Destroy(destroy) if destroy.source == Some(spell)
    ));
}

fn restore_saved_game(saved: &[u8]) -> GameRunner {
    let restored = serde_json::from_slice::<PersistedGameState>(saved)
        .expect("decode the saved replacement pause")
        .into_game_state()
        .expect("restore the saved replacement pause");
    GameRunner::from_state(restored)
}

fn round_trip_staged_umbra_prompt(
    state: &GameState,
    spell: ObjectId,
    host: ObjectId,
    auras: [ObjectId; 2],
) -> GameRunner {
    verify_umbra_prompt(state, host, auras);
    assert_staged_umbra_prompt(state, spell, host);
    let saved = serde_json::to_vec(&PersistedGameState::capture(state.clone()))
        .expect("serialize the actual replacement pause");
    let restored = restore_saved_game(&saved);
    assert_eq!(restored.state().waiting_for, state.waiting_for);
    assert_staged_umbra_prompt(restored.state(), spell, host);
    restored
}

/// CR 614.6 + CR 702.89a: Wrath destroys a singleton creature, or only the
/// chosen Aura when Umbra armor replaces that destruction.
/// The same departures and rev counters were verified on cddec394a with inline delivery.
#[test]
fn wrath_of_god_single_creature_has_exactly_one_terminal_after_an_umbra_choice() {
    let db = shared_card_db().expect("integration card database");
    for protected in [false, true] {
        let mut scenario = main_phase(&[
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
        ]);
        let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
        let host = scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db);
        let auras = protected.then(|| add_umbra_pair(&mut scenario));
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Wrath of God", false, WRATH_OF_GOD)
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::White, ManaCostShard::White],
            })
            .id();
        let mut runner = scenario.build();
        if let Some(auras) = auras {
            attach_umbra_pair(&mut runner, auras, host);
        }
        let mut cast = runner.cast(spell).commit();
        let events = pass_to_resolve_spell(&mut cast);
        if let Some([hyena, spider]) = auras {
            assert!(battlefield_departures(&events).is_empty());
            let mut restored =
                round_trip_staged_umbra_prompt(cast.state(), spell, host, [hyena, spider]);
            let index = verify_umbra_prompt(restored.state(), host, [hyena, spider]);
            let answered = restored
                .act(GameAction::ChooseReplacement { index })
                .expect("P1 chooses Hyena Umbra");
            assert_eq!(
                battlefield_departures(&answered.events),
                [(hyena, Zone::Graveyard)]
            );
            assert_eq!(restored.state().objects[&host].zone, Zone::Battlefield);
            let remaining = &restored.state().objects[&spider];
            assert_eq!(remaining.zone, Zone::Battlefield);
            assert_eq!(
                remaining.attached_to.and_then(|target| target.as_object()),
                Some(host)
            );
            restored.advance_until_stack_empty();
            assert_settled(restored.state(), chainsaw, 0);
        } else {
            assert_eq!(battlefield_departures(&events), [(host, Zone::Graveyard)]);
            let outcome = cast.resolve();
            assert_settled(outcome.state(), chainsaw, 1);
        }
    }
}

/// CR 608.2c + CR 702.89a: the saved first instruction destroys the chosen
/// Aura via Umbra armor, then the second instruction destroys its own population.
/// The same departures and rev counter were verified on cddec394a with inline delivery.
#[test]
fn calming_verse_resumes_the_second_instruction_once_after_an_umbra_choice() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = calming_verse_scenario();
    let chainsaw = scenario.add_real_card(P0, "Chainsaw", Zone::Battlefield, db);
    let own = scenario.add_real_card(P0, "Courser of Kruphix", Zone::Battlefield, db);
    let opposing = scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db);
    let [hyena, spider] = add_umbra_pair(&mut scenario);
    let forest = scenario.add_land(P0, "Forest").id();
    let spell = add_calming_verse(&mut scenario);
    let mut runner = scenario.build();
    attach_umbra_pair(&mut runner, [hyena, spider], opposing);
    let mut cast = runner.cast(spell).commit();
    assert_destroy_chain(cast.state(), spell, InstructionJoin::Own);
    let events = pass_to_resolve_spell(&mut cast);
    assert!(battlefield_departures(&events).is_empty());
    assert!(!cast.state().objects[&forest].tapped);
    for object in [own, opposing, hyena, spider] {
        assert_eq!(cast.state().objects[&object].zone, Zone::Battlefield);
    }

    let mut restored =
        round_trip_staged_umbra_prompt(cast.state(), spell, opposing, [hyena, spider]);
    finish_calming_verse_umbra_pause(
        &mut restored,
        chainsaw,
        own,
        opposing,
        [hyena, spider],
        spell,
    );
}

/// CR 608.2c + CR 702.89a: the inline pause written by cddec394a still
/// finishes with the three departures and one rev counter observed on that writer.
#[test]
fn calming_verse_preserves_the_saved_inline_umbra_continuation() {
    let mut restored = restore_saved_game(include_bytes!(
        "../fixtures/cddec394a_calming_verse_inline_umbra.json"
    ));
    // Incarnations and IDs were captured by casting Calming Verse on cddec394a.
    let [chainsaw, own, opposing, hyena, spider, spell] = [1, 2, 3, 4, 5, 7].map(ObjectId);
    assert!(restored
        .state()
        .resolution_stack
        .iter()
        .all(|frame| !matches!(frame, ResolutionFrame::BatchDelivery(_))));
    assert_eq!(restored.state().objects[&spell].name, "Calming Verse");
    assert_eq!(
        restored.state().objects[&opposing].name,
        "Courser of Kruphix"
    );
    assert_eq!(restored.state().objects[&hyena].name, "Hyena Umbra");
    assert_eq!(restored.state().objects[&spider].name, "Spider Umbra");

    finish_calming_verse_umbra_pause(
        &mut restored,
        chainsaw,
        own,
        opposing,
        [hyena, spider],
        spell,
    );
}

fn finish_calming_verse_umbra_pause(
    restored: &mut GameRunner,
    chainsaw: ObjectId,
    own: ObjectId,
    opposing: ObjectId,
    [hyena, spider]: [ObjectId; 2],
    spell: ObjectId,
) {
    let index = verify_umbra_prompt(restored.state(), opposing, [hyena, spider]);
    let answered = restored
        .act(GameAction::ChooseReplacement { index })
        .expect("P1 chooses Hyena Umbra");
    let departures = battlefield_departures(&answered.events);
    assert_eq!(departures.len(), 3);
    assert_eq!(departures[0], (hyena, Zone::Graveyard));
    assert!(departures[1..].contains(&(own, Zone::Graveyard)));
    assert!(departures[1..].contains(&(spider, Zone::Graveyard)));
    assert_death_records_once(restored.state(), [own, spider]);
    assert_eq!(restored.state().objects[&opposing].zone, Zone::Battlefield);
    assert_eq!(restored.state().objects[&spell].zone, Zone::Graveyard);
    assert!(restored.state().pending_replacement.is_none());

    restored.advance_until_stack_empty();
    assert_settled(restored.state(), chainsaw, 1);
}
