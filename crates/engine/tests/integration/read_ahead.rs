//! CR 715.3b: choose a starting chapter while the Saga is entering.
//! CR 702.155a: only the chapter matching the actual lore total can trigger.

use crate::support::{assert_complete, pass_until_prompt, shared_card_db};
use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_coverage;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AdditionalCost, ChoiceType, ChosenAttribute, ControllerRef, Effect, EffectKind,
    NumberDistinctness, QuantityExpr, QuantityRef, ReplacementMode, TargetFilter, TargetRef,
    TargetSelectionMode,
};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, NamedChoiceSourceBinding, PendingReplacement,
    ReplacementChoiceKind, StackEntryKind, WaitingFor, ZoneDeparture,
};
use engine::types::identifiers::ObjectIncarnationRef;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::proposed_event::{EntryChoices, ProposedEvent, ReplacementId};
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;
use engine::types::{ObjectId, PlayerId};

const GIX: &str = "The Cruelty of Gix";
const WAR: &str = "The Elder Dragon War";
const CHAPTERS: ChoiceType = ChoiceType::NumberRange {
    min: 1,
    max: Some(3),
    distinctness: NumberDistinctness::Repeatable,
};

fn fund(scenario: &mut GameScenario, player: PlayerId, color: ManaType, generic: usize) {
    fund_spell(scenario, player, [color, color], generic);
}

fn fund_spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    colored: impl IntoIterator<Item = ManaType>,
    generic: usize,
) {
    scenario.with_mana_pool(
        player,
        colored
            .into_iter()
            .chain(std::iter::repeat_n(ManaType::Colorless, generic))
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn pending_entry(state: &GameState, spell: ObjectIncarnationRef) -> &PendingReplacement {
    let entrant = &state.objects[&spell.object_id];
    assert_eq!(entrant.zone, Zone::Stack);
    assert_eq!(ObjectIncarnationRef::from_object(entrant), spell);
    let pending = state.pending_replacement.as_ref().expect("parked entry");
    assert!(!pending.is_optional);
    assert!(matches!(
        pending.proposed,
        ProposedEvent::ZoneChange {
            object_id,
            from: Zone::Stack,
            to: Zone::Battlefield,
            controller_override: Some(P0),
            ..
        } if object_id == spell.object_id
    ));
    pending
}

fn choose(number: u32) -> GameAction {
    GameAction::ChooseOption {
        choice: number.to_string(),
    }
}

// CR 614.12a: even the singleton replacement asks before entry.
fn chapter_prompt(
    state: &GameState,
    spell: ObjectIncarnationRef,
    actor: PlayerId,
) -> ReplacementId {
    let WaitingFor::NamedChoice {
        player,
        choice_type,
        options,
        source: Some(source),
        free_entry: None,
        ..
    } = &state.waiting_for
    else {
        panic!("expected starting chapter, got {:?}", state.waiting_for);
    };
    assert_eq!(*player, actor);
    assert_eq!(*choice_type, CHAPTERS);
    assert_eq!(options.as_slice(), ["1", "2", "3"]);
    assert_eq!(source.binding, NamedChoiceSourceBinding::PendingEntry);
    assert_eq!(source.prompt.identity.reference, spell);
    let actions = legal_actions(state);
    assert_eq!(actions.len(), 3);
    assert!((1..=3).all(|n| actions.contains(&choose(n))));

    let pending = pending_entry(state, spell);
    let [rid] = pending.candidates.as_slice() else {
        panic!("the Saga alone owns the number prompt");
    };
    assert_eq!(rid.source, spell.object_id);
    assert!(!pending.proposed.already_applied(rid));
    *rid
}

fn assert_saga(state: &GameState, saga: ObjectId, chosen: u32, lore: u32) {
    let object = &state.objects[&saga];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.chosen_number(), Some(chosen));
    assert_eq!(
        object.counters(Reader::Outside).get(&CounterType::Lore),
        Some(&lore)
    );
    assert_eq!(
        state
            .battlefield_entries_this_turn
            .iter()
            .filter(|entry| entry.object_id == saga)
            .count(),
        1
    );
}

// CR 603.3a + CR 702.155a: one chapter for the Saga's controller.
fn resolve_chapter(runner: &mut GameRunner, saga: ObjectId, actor: PlayerId) {
    let state = runner.state();
    assert!(state.pending_replacement.is_none());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
    let chapter = &state.stack[0];
    assert!(matches!(
        chapter.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(chapter.source_id, saga);
    assert_eq!(chapter.controller, actor);
    pass_until_prompt(runner);
}

#[test]
fn two_sagas_remember_independent_starting_chapters() {
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [first, last] = [(); 2].map(|_| {
        fund(&mut scenario, P0, ManaType::Red, 2);
        scenario.add_real_card(P0, WAR, Zone::Hand, db)
    });
    let mut runner = scenario.build();
    let life = runner.state().players[1].life;
    for (saga, number) in [(first, 1), (last, 3)] {
        runner.cast(saga).resolve();
        let spell = ObjectIncarnationRef::from_object(&runner.state().objects[&saga]);
        chapter_prompt(runner.state(), spell, P0);
        runner.act(choose(number)).unwrap();
        assert_saga(runner.state(), saga, number, number);
        assert_saga(runner.state(), first, 1, 1);
        resolve_chapter(&mut runner, saga, P0);
        assert_complete(runner.state());
        assert!(runner.state().pending_replacement.is_none());
        assert_eq!(runner.state().players[1].life, life - 2);
    }
    // CR 715.4: sacrifice only after the final chapter has left the stack.
    let state = runner.state();
    assert_eq!(state.objects[&last].zone, Zone::Graveyard);
    assert_saga(state, first, 1, 1);
    let mut tokens = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|o| o.is_token);
    let dragon = tokens.next().expect("chapter III creates a Dragon");
    assert_eq!(dragon.controller, P0);
    assert!(dragon
        .card_types
        .subtypes
        .iter()
        .any(|kind| kind == "Dragon"));
    assert_eq!(dragon.power(Reader::Outside), Some(4));
    assert_eq!(dragon.toughness(Reader::Outside), Some(4));
    assert!(tokens.next().is_none());
}

// CR 110.2b + CR 400.7a: the caster remains the default controller.
fn steal_gix(runner: &mut GameRunner, gix: ObjectId, snatch: ObjectId) -> ObjectIncarnationRef {
    runner.cast(gix).commit();
    let spell = ObjectIncarnationRef::from_object(&runner.state().objects[&gix]);
    runner.act(GameAction::PassPriority).unwrap();
    let theft = runner
        .cast(snatch)
        .target_object(gix)
        .commit()
        .stop_at_optional()
        .try_resolve()
        .unwrap();
    assert!(matches!(
        theft.final_waiting_for(),
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    let state = runner.state();
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].source_id, gix);
    assert_eq!(state.stack[0].controller, P0);
    let object = &state.objects[&gix];
    assert_eq!(object.owner, P0);
    assert_eq!(object.controller, P1);
    assert_eq!(object.zone, Zone::Stack);
    assert_eq!(ObjectIncarnationRef::from_object(object), spell);
    pass_until_prompt(runner);
    spell
}

// CR 616.1: match the public menu to the exact still-applicable replacements.
fn order<const N: usize>(
    state: &GameState,
    spell: ObjectIncarnationRef,
    actor: PlayerId,
    sources: [ObjectId; N],
) -> [(usize, ReplacementId); N] {
    let WaitingFor::ReplacementChoice {
        player,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!("expected replacement ordering, got {:?}", state.waiting_for);
    };
    assert_eq!(*player, actor);
    let pending = pending_entry(state, spell);
    assert_eq!(candidates.len(), N);
    assert_eq!(pending.candidates.len(), N);
    sources.map(|source| {
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == source)
            .expect("offered replacement source");
        let rid = pending.candidates[index];
        assert_eq!(rid.source, source);
        assert!(!pending.proposed.already_applied(&rid));
        (index, rid)
    })
}

fn order_gix_first(
    runner: &mut GameRunner,
    spell: ObjectIncarnationRef,
    actor: PlayerId,
    archelos: ObjectId,
    orb: ObjectId,
) {
    let [(index, gix), (_, untap), (_, tap)] = order(
        runner.state(),
        spell,
        actor,
        [spell.object_id, archelos, orb],
    );
    runner.act(GameAction::ChooseReplacement { index }).unwrap();
    assert_eq!(chapter_prompt(runner.state(), spell, actor), gix);
    runner.act(choose(2)).unwrap();

    // CR 614.5 + CR 616.1f: the same event still needs both tap writers.
    let state = runner.state();
    let [(index, next), (_, remaining)] = order(state, spell, actor, [archelos, orb]);
    assert_eq!((next, remaining), (untap, tap));
    let proposed = &pending_entry(state, spell).proposed;
    assert_eq!(proposed.applied_set().len(), 1);
    assert!(proposed.already_applied(&gix));
    let ProposedEvent::ZoneChange {
        enter_with_choices,
        enter_with_counters,
        ..
    } = proposed
    else {
        unreachable!();
    };
    assert_eq!(
        EntryChoices::of(enter_with_choices),
        [ChosenAttribute::Number(2)]
    );
    assert_eq!(enter_with_counters.as_slice(), [(CounterType::Lore, 2)]);
    runner.act(GameAction::ChooseReplacement { index }).unwrap();
}

enum Entry {
    Alone,
    Doubled,
    OpposingTapEffects,
}

fn gix_chapter_two(actor: PlayerId, entry: Entry) {
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gix = scenario.add_real_card(P0, GIX, Zone::Hand, db);
    fund(&mut scenario, P0, ManaType::Black, 3);
    let theft = (actor == P1).then(|| {
        fund(&mut scenario, P1, ManaType::Blue, 4);
        scenario.add_real_card(P1, "Aethersnatch", Zone::Hand, db)
    });
    let other = if actor == P0 { P1 } else { P0 };
    let creature = scenario.add_real_card(other, "Grizzly Bears", Zone::Hand, db);
    let libraries =
        [(P0, ["Forest", "Plains"]), (P1, ["Mountain", "Island"])].map(|(owner, names)| {
            names.map(|name| scenario.add_real_card(owner, name, Zone::Library, db))
        });
    let writers = matches!(entry, Entry::OpposingTapEffects).then(|| {
        let archelos = scenario.add_real_card(P0, "Archelos, Lagoon Mystic", Zone::Battlefield, db);
        let orb = scenario.add_real_card(P0, "Orb of Dreams", Zone::Battlefield, db);
        (archelos, orb)
    });
    // CR 614.16: Doubling Season modifies counters supplied by a replacement.
    let number = if matches!(entry, Entry::Doubled) {
        scenario.add_real_card(P0, "Doubling Season", Zone::Battlefield, db);
        1
    } else {
        2
    };
    let mut runner = scenario.build();
    let spell = if let Some(snatch) = theft {
        steal_gix(&mut runner, gix, snatch)
    } else {
        runner.cast(gix).resolve();
        ObjectIncarnationRef::from_object(&runner.state().objects[&gix])
    };
    let before = &runner.state().players[other.0 as usize];
    let (hand, library, life) = (before.hand.clone(), before.library.clone(), before.life);
    assert!(hand.contains(&creature));
    let searcher = actor.0 as usize;
    let starting_life = runner.state().players[searcher].life;

    if let Some((archelos, orb)) = writers {
        assert!(!runner.state().objects[&archelos].tapped);
        order_gix_first(&mut runner, spell, actor, archelos, orb);
    } else {
        let rid = chapter_prompt(runner.state(), spell, actor);
        let prompt = runner.state().waiting_for.clone();
        for invalid in [0, 4] {
            assert!(runner.act(choose(invalid)).is_err());
            assert_eq!(runner.state().waiting_for, prompt);
            assert_eq!(chapter_prompt(runner.state(), spell, actor), rid);
        }
        runner.act(choose(number)).unwrap();
    }
    assert_saga(runner.state(), gix, number, 2);
    let saga = &runner.state().objects[&gix];
    assert_eq!(saga.owner, P0);
    assert_eq!(saga.base_controller, Some(P0));
    assert_eq!(saga.controller, actor);
    assert_eq!(saga.tapped, writers.is_some());
    resolve_chapter(&mut runner, gix, actor);
    finish_search(&mut runner, actor, libraries[searcher], starting_life);
    let untouched = &runner.state().players[other.0 as usize];
    assert_eq!(untouched.hand, hand);
    assert_eq!(untouched.library, library);
    assert_eq!(untouched.life, life);
}

fn finish_search(
    runner: &mut GameRunner,
    actor: PlayerId,
    library: [ObjectId; 2],
    starting_life: i32,
) {
    let searcher = actor.0 as usize;
    // CR 109.5 + CR 701.23d: the chapter's controller must find one card.
    let WaitingFor::SearchChoice {
        player,
        library_owner,
        cards,
        count: 1,
        up_to: false,
        allows_partial_find: false,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected mandatory search, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, actor);
    assert_eq!(*library_owner, Some(actor));
    assert_eq!(cards.len(), 2);
    assert!(library.iter().all(|id| cards.contains(id)));
    let (left, selected) = (cards[0], cards[1]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![selected],
        })
        .unwrap();
    let state = runner.state();
    assert_complete(state);
    assert!(state.pending_replacement.is_none());
    let after = &state.players[searcher];
    assert!(after.hand.contains(&selected));
    assert_eq!(state.objects[&selected].zone, Zone::Hand);
    assert_eq!(after.library.len(), 1);
    assert_eq!(after.library[0], left);
    assert_eq!(after.life, starting_life - 3);
}

// CR 112.1 + CR 614.12a: the spell is still on the stack during entry choices,
// even though the engine has popped it for resolution.
fn assert_resolving_spell(state: &GameState, spell: ObjectIncarnationRef) {
    let object = &state.objects[&spell.object_id];
    assert_eq!(object.zone, Zone::Stack);
    assert_eq!(ObjectIncarnationRef::from_object(object), spell);
    assert!(state.stack.is_empty());
    let entry = state
        .resolving_stack_entry
        .as_ref()
        .expect("resolving spell");
    assert_eq!(entry.id, spell.object_id);
    assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));
}

// CR 800.4a + CR 608.3: the spell leaves with its owner before it can enter.
fn assert_entry_left_game(state: &GameState, gix: ObjectId, events: &[GameEvent]) {
    assert_complete(state);
    assert!(state
        .objects
        .get(&gix)
        .is_none_or(|o| o.zone == Zone::Exile));
    assert!(state.pending_replacement.is_none());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.active_spell_resolution().is_none());
    let moves: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record,
                ..
            } if *object_id == gix => Some((*from, *to, record.departure)),
            _ => None,
        })
        .collect();
    assert_eq!(
        moves,
        [(Some(Zone::Stack), Zone::Exile, ZoneDeparture::LeftGame)]
    );
    assert!(!state
        .battlefield_entries_this_turn
        .iter()
        .any(|entry| entry.object_id == gix));
    assert!(!events.iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == gix)
    ));
}

// CR 800.4a: the control effect ends with its recipient. The owner's
// departure instead removes the spell, and a bystander's changes neither.
#[test]
fn stolen_gix_reconsults_the_surviving_entrant_after_departure() {
    const P2: PlayerId = PlayerId(2);
    let db = shared_card_db().expect("integration cards");
    for departed in [P1, P2, P0] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let gix = scenario.add_real_card(P0, GIX, Zone::Hand, db);
        let snatch = scenario.add_real_card(P1, "Aethersnatch", Zone::Hand, db);
        fund(&mut scenario, P0, ManaType::Black, 3);
        fund(&mut scenario, P1, ManaType::Blue, 4);
        let libraries = [P0, P1, P2].map(|player| {
            ["Island", "Forest"].map(|name| scenario.add_real_card(player, name, Zone::Library, db))
        });
        let mut runner = scenario.build();
        let spell = steal_gix(&mut runner, gix, snatch);
        let rid = chapter_prompt(runner.state(), spell, P1);
        assert_resolving_spell(runner.state(), spell);
        let actor = if departed == P1 { P0 } else { P1 };
        let life = runner.state().players[actor.0 as usize].life;
        let bystander = &runner.state().players[2];
        let untouched = (
            bystander.life,
            bystander.hand.clone(),
            bystander.library.clone(),
        );
        let events = runner
            .act(GameAction::Concede {
                player_id: departed,
            })
            .unwrap()
            .events;
        if departed == P0 {
            assert_entry_left_game(runner.state(), gix, &events);
            continue;
        }
        assert_eq!(chapter_prompt(runner.state(), spell, actor), rid);
        // CR 613.1b + CR 800.4a: only the thief's departure ends the theft.
        let state = runner.state();
        assert_resolving_spell(state, spell);
        assert_eq!(state.objects[&gix].controller, actor);
        assert_eq!(
            pending_entry(state, spell).proposed.affected_player(state),
            actor
        );
        runner.act(choose(2)).unwrap();
        assert_saga(runner.state(), gix, 2, 2);
        let saga = &runner.state().objects[&gix];
        assert_eq!((saga.owner, saga.controller), (P0, actor));
        resolve_chapter(&mut runner, gix, actor);
        finish_search(&mut runner, actor, libraries[actor.0 as usize], life);
        if departed == P1 {
            let bystander = &runner.state().players[2];
            assert_eq!(
                (bystander.life, &bystander.hand, &bystander.library),
                (untouched.0, &untouched.1, &untouched.2)
            );
        }
    }
}

#[test]
fn gix_leaves_with_its_owner_during_the_casters_replacement_order() {
    const P2: PlayerId = PlayerId(2);
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let archelos = scenario.add_real_card(P2, "Archelos, Lagoon Mystic", Zone::Battlefield, db);
    let orb = scenario.add_real_card(P2, "Orb of Dreams", Zone::Battlefield, db);
    let insight = scenario.add_real_card(P0, "Siphon Insight", Zone::Hand, db);
    let gix = scenario.add_real_card(P1, GIX, Zone::Library, db);
    let island = scenario.add_real_card(P1, "Island", Zone::Library, db);
    fund_spell(
        &mut scenario,
        P0,
        [
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
        ],
        3,
    );
    let mut runner = scenario.build();
    runner.cast(insight).target_player(P1).commit();
    pass_until_prompt(&mut runner);
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::DigChoice { player: P0, library_owner: P1, cards, .. }
            if cards.len() == 2 && cards.contains(&gix) && cards.contains(&island)
    ));
    let select = GameAction::SelectCards { cards: vec![gix] };
    assert!(legal_actions(runner.state()).contains(&select));
    runner.act(select).unwrap();
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&gix].zone, Zone::Exile);

    // CR 112.2 + CR 601.2a: P0 casts the spell from exile, but P1 still owns it.
    runner.cast(gix).commit();
    let spell = ObjectIncarnationRef::from_object(&runner.state().objects[&gix]);
    pass_until_prompt(&mut runner);
    let state = runner.state();
    assert!(!state.objects[&archelos].tapped);
    let choices = order(state, spell, P0, [gix, archelos, orb]);
    let actions = legal_actions(state);
    for (index, _) in choices {
        assert!(actions.contains(&GameAction::ChooseReplacement { index }));
    }
    assert_resolving_spell(state, spell);
    let object = &state.objects[&gix];
    assert_eq!((object.owner, object.controller), (P1, P0));
    let frame = state.active_spell_resolution().expect("pending Gix entry");
    assert_eq!(frame.object_id, gix);
    assert_eq!(frame.cast_controller, Some(P0));
    assert_eq!(frame.cast_from_zone, Some(Zone::Exile));

    let events = runner
        .act(GameAction::Concede { player_id: P1 })
        .unwrap()
        .events;
    let state = runner.state();
    assert_entry_left_game(state, gix, &events);
    // CR 400.7: the departed object must not inherit the canceled entry's cast origin.
    assert!(state
        .objects
        .get(&gix)
        .is_none_or(|o| o.cast_from_zone.is_none()));
    for source in [archelos, orb] {
        assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    }
}

#[test]
fn gix_chooses_two_before_entry_and_skips_one() {
    gix_chapter_two(P0, Entry::Alone);
}

#[test]
fn gix_remembers_one_but_triggers_two_after_doubling() {
    gix_chapter_two(P0, Entry::Doubled);
}

#[test]
fn stolen_gix_asks_its_entering_controller() {
    gix_chapter_two(P1, Entry::Alone);
}

#[test]
fn gix_carries_the_answer_through_another_replacement_order() {
    use engine::game::filter::{
        battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
    };

    let builds = [P0, P1].map(|actor| {
        reset_battlefield_entry_projection_builds();
        gix_chapter_two(actor, Entry::OpposingTapEffects);
        battlefield_entry_projection_builds()
    });
    println!("Gix battlefield entry projection builds [P0, P1] = {builds:?}");
    assert_eq!(builds, [0, 0]);
}

#[test]
fn zhalfir_creates_for_each_destroyed_creatures_controller() {
    let db = shared_card_db().expect("integration cards");
    for populated in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let saga = scenario.add_real_card(P0, "The Phasing of Zhalfir", Zone::Hand, db);
        fund(&mut scenario, P0, ManaType::Blue, 2);
        let myr = scenario.add_real_card(P1, "Darksteel Myr", Zone::Battlefield, db);
        let bears = populated.then(|| {
            [P0, P1, P1].map(|p| scenario.add_real_card(p, "Grizzly Bears", Zone::Battlefield, db))
        });
        let mut runner = scenario.build();
        runner.cast(saga).resolve();
        let spell = ObjectIncarnationRef::from_object(&runner.state().objects[&saga]);
        chapter_prompt(runner.state(), spell, P0);
        runner.act(choose(3)).unwrap();
        assert_saga(runner.state(), saga, 3, 3);
        resolve_chapter(&mut runner, saga, P0);
        let state = runner.state();
        assert_complete(state);
        assert!(state.pending_replacement.is_none());
        assert_eq!(state.objects[&saga].zone, Zone::Graveyard);
        assert_eq!(state.objects[&myr].zone, Zone::Battlefield);
        if let Some(ids) = bears {
            assert!(ids
                .iter()
                .all(|id| state.objects[id].zone == Zone::Graveyard));
            assert_creations(state, ["Phyrexian"; 3]);
        } else {
            assert_creations(state, []);
        }
    }
}

// CR 111.2: the creator both owns and controls the new token.
fn assert_creations<const N: usize>(state: &GameState, expected: [&str; N]) {
    let mut owners = Vec::new();
    for token in state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|o| o.is_token)
    {
        assert_eq!(token.owner, token.controller);
        assert!(token.card_types.core_types.contains(&CoreType::Creature));
        let (size, color, keyword) = match token.name.as_str() {
            "Phyrexian" => (2, ManaColor::Black, None),
            "Spirit" => (1, ManaColor::White, Some(Keyword::Flying)),
            "Centaur" => (3, ManaColor::Green, None),
            "Cat" => (2, ManaColor::Green, Some(Keyword::Haste)),
            name => panic!("unexpected token {name}"),
        };
        assert!(token.card_types.subtypes.contains(&token.name));
        assert_eq!(token.color, [color]);
        assert_eq!(token.power(Reader::Outside), Some(size));
        assert_eq!(token.toughness(Reader::Outside), Some(size));
        if let Some(keyword) = keyword {
            assert!(token.has_keyword(&keyword));
        }
        owners.push((token.owner, token.name.as_str()));
    }
    owners.sort_unstable();
    assert_eq!(owners.len(), N);
    assert!(
        owners
            .iter()
            .copied()
            .eq([P0, P1, P1].into_iter().zip(expected)),
        "{owners:?}"
    );
}

// CR 608.2h: check who controlled each creature just before it left.
#[test]
fn march_of_souls_uses_the_last_controller_even_for_a_stolen_creature() {
    let db = shared_card_db().expect("integration cards");
    for stolen in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let march = scenario.add_spell_to_hand_from_oracle(
            P0, "March of Souls", false,
            "Destroy all creatures. They can't be regenerated. For each creature destroyed this way, its controller creates a 1/1 white Spirit creature token with flying.",
        ).with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 4,
        }).id();
        fund_spell(&mut scenario, P0, [ManaType::White], 4);
        let owners = [if stolen { P1 } else { P0 }, P1, P1];
        let bears =
            owners.map(|p| scenario.add_real_card(p, "Grizzly Bears", Zone::Battlefield, db));
        let act = stolen.then(|| {
            fund_spell(&mut scenario, P0, [ManaType::Red], 2);
            scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db)
        });
        let mut runner = scenario.build();
        if let Some(act) = act {
            runner.cast(act).target_object(bears[0]).resolve();
            assert_complete(runner.state());
            let bear = &runner.state().objects[&bears[0]];
            assert_eq!((bear.owner, bear.controller), (P1, P0));
        }
        runner.cast(march).resolve();
        let state = runner.state();
        assert_complete(state);
        assert!(state.pending_replacement.is_none());
        assert_eq!(state.objects[&march].zone, Zone::Graveyard);
        for (id, owner) in bears.into_iter().zip(owners) {
            assert!(state.players[owner.0 as usize].graveyard.contains(&id));
        }
        assert_creations(state, ["Spirit"; 3]);
    }
}

// CR 608.2f + CR 614.5: one simultaneous creation gives Jinnie one
// opportunity to replace both of her controller's tokens.
#[test]
fn rampage_parks_all_creators_for_one_replacement_decision() {
    let db = shared_card_db().expect("integration cards");
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_spell_to_hand_from_oracle(
            P0, "Rampage of the Clans", true,
            "Destroy all artifacts and enchantments. For each permanent destroyed this way, its controller creates a 3/3 green Centaur creature token.",
        ).with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 3,
        }).id();
        fund_spell(&mut scenario, P0, [ManaType::Green], 3);
        let crypts = [P0, P1, P1].map(|owner| {
            (
                owner,
                scenario.add_real_card(owner, "Tormod's Crypt", Zone::Battlefield, db),
            )
        });
        let jinnie =
            scenario.add_real_card(P1, "Jinnie Fay, Jetmir's Second", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.cast(spell).commit();
        pass_until_prompt(&mut runner);
        let state = runner.state();
        for (owner, id) in crypts {
            assert!(state.players[owner.0 as usize].graveyard.contains(&id));
        }
        assert_eq!(state.objects[&jinnie].zone, Zone::Battlefield);
        assert_creations(state, []);
        assert!(matches!(&state.waiting_for, WaitingFor::ReplacementChoice {
                player: P1, kind: ReplacementChoiceKind::OptionalBranch, candidates, ..
            } if candidates.iter().any(|c| c.source_id == jinnie)));
        let batches = state
            .pending_replacement
            .as_ref()
            .unwrap()
            .proposed
            .token_batch_views()
            .expect("one compound proposal");
        let mut creators: Vec<_> = batches
            .into_iter()
            .map(|batch| {
                let ProposedEvent::CreateToken {
                    owner, count: 1, ..
                } = batch
                else {
                    panic!("expected a single creation per destroyed artifact")
                };
                owner
            })
            .collect();
        creators.sort_unstable();
        assert_eq!(creators, [P0, P1, P1]);
        let answer = GameAction::ChooseReplacement {
            index: usize::from(!accept),
        };
        assert!(legal_actions(state).contains(&answer));
        runner.act(answer).unwrap();
        if accept {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseOneOfBranch { player: P1, .. }
            ));
            assert_creations(runner.state(), []);
            let cats = GameAction::ChooseBranch { index: 0 };
            assert!(legal_actions(runner.state()).contains(&cats));
            runner.act(cats).unwrap();
        }
        let state = runner.state();
        assert_complete(state);
        assert!(state.pending_replacement.is_none());
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        let other = if accept { "Cat" } else { "Centaur" };
        assert_creations(state, ["Centaur", other, other]);
    }
}

#[test]
fn founding_offers_only_the_new_copy_at_full_cost_during_resolution() {
    for choice in [CastChoice::Cast, CastChoice::Decline] {
        founding_copy("Lightning Bolt", Some(choice));
    }
    // CR 608.2d: there is no spell for Counterspell to target.
    founding_copy("Counterspell", None);
}

fn choose_card(id: ObjectId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    }
}

fn graveyard_target(
    runner: &mut GameRunner,
    source: ObjectId,
    eligible: [ObjectId; 2],
    rival: ObjectId,
    action: GameAction,
) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::TriggerTargetSelection {
            player: P0, source_id: Some(id), ..
        } if id == source)
    );
    let legal = legal_actions(state);
    assert!(eligible.iter().all(|id| legal.contains(&choose_card(*id))));
    assert!(!legal.contains(&choose_card(rival)));
    assert!(legal.contains(&action));
    runner.act(action).unwrap();
    let state = runner.state();
    assert_eq!(state.stack.len(), 1);
    let entry = &state.stack[0];
    assert_eq!((entry.source_id, entry.controller), (source, P0));
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
}

fn resolve_trigger(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap().events
}

// CR 707.12: the original changes zones, then a distinct copy is made there.
fn exiled_copy(events: &[GameEvent], source: ObjectId, original: ObjectId) -> ObjectId {
    let moved = events
        .iter()
        .position(|event| {
            matches!(event, GameEvent::ZoneChanged {
        object_id, from: Some(Zone::Graveyard), to: Zone::Exile, ..
    } if *object_id == original)
        })
        .expect("chosen card exiled");
    let mut copies = events[moved + 1..].iter().filter_map(|event| match event {
        GameEvent::EffectResolved {
            kind: EffectKind::CopySpell,
            source_id,
            subject: Some(copy),
        } if *source_id == source => Some(copy),
        _ => None,
    });
    let copy = copies.next().expect("copy made after the selected exile");
    assert_eq!((copy.owner, copy.zone), (P0, Zone::Exile));
    assert_ne!(copy.identity.object_id, original);
    assert!(copies.next().is_none());
    copy.identity.object_id
}

fn answer_offer(
    runner: &mut GameRunner,
    source: ObjectId,
    original: ObjectId,
    copy: ObjectId,
    choice: CastChoice,
) {
    let state = runner.state();
    let WaitingFor::CastOffer {
        player: P0,
        kind:
            CastOfferKind::GraveyardPaidCast {
                hit_card,
                cleanup,
                additional_cost: None,
                alternative_cost: None,
                mana_spend_permission: None,
                ..
            },
    } = &state.waiting_for
    else {
        panic!("expected paid offer, got {:?}", state.waiting_for)
    };
    assert_eq!(*hit_card, copy);
    assert_eq!(cleanup.source_id, source);
    assert!(cleanup.offer_id.is_some());
    let card = &state.objects[&copy];
    assert!(card.is_copy);
    assert_eq!((card.zone, card.owner), (Zone::Exile, P0));
    assert_eq!(card.copied_from_zone.as_ref().unwrap().zone, Zone::Exile);
    assert_eq!(card.name, state.objects[&original].name);
    assert_unlicensed(state, original);
    let action = GameAction::GraveyardPaidCastChoice { choice };
    assert!(legal_actions(state).contains(&action));
    runner.act(action).unwrap();
}

fn assert_unlicensed(state: &GameState, id: ObjectId) {
    let card = &state.objects[&id];
    assert_eq!(card.zone, Zone::Exile);
    assert!(!card.is_copy);
    assert!(card.casting_permissions.is_empty());
    assert!(!legal_actions(state).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id)
    ));
}

// CR 608.2g: a paid copy goes through the normal casting steps now.
fn pay_for_copy(runner: &mut GameRunner, copy: ObjectId, lands: &[ObjectId]) {
    assert!(lands
        .iter()
        .all(|land| !runner.state().objects[land].tapped));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let events = runner.act(GameAction::PassPriority).unwrap().events;
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast {
        object_id, controller: P0, cast_mana_spent: Some(spent), ..
    } if *object_id == copy && *spent as usize == lands.len())));
    let state = runner.state();
    assert!(lands.iter().all(|land| state.objects[land].tapped));
    assert_eq!(state.stack.len(), 1);
    assert_eq!((state.stack[0].id, state.stack[0].controller), (copy, P0));
    assert_eq!(state.objects[&copy].zone, Zone::Stack);
    pass_until_prompt(runner);
}

fn founding_copy(name: &str, choice: Option<CastChoice>) {
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario.add_real_card(P0, "Founding the Third Path", Zone::Hand, db);
    fund_spell(&mut scenario, P0, [ManaType::Blue], 1);
    let land = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let islands = choice
        .is_none()
        .then(|| [(); 2].map(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db)));
    let original = scenario.add_real_card(P0, name, Zone::Graveyard, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let rival = scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
    let other = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let mut runner = scenario.build();
    let life = runner.state().players[1].life;
    runner.cast(saga).resolve();
    let spell = ObjectIncarnationRef::from_object(&runner.state().objects[&saga]);
    chapter_prompt(runner.state(), spell, P0);
    runner.act(choose(3)).unwrap();
    assert_saga(runner.state(), saga, 3, 3);
    graveyard_target(
        &mut runner,
        saga,
        [original, shock],
        rival,
        choose_card(original),
    );
    let events = resolve_trigger(&mut runner);
    let copy = exiled_copy(&events, saga, original);
    assert_ne!(copy, other);
    let cast = matches!(choice, Some(CastChoice::Cast));
    if let Some(choice) = choice {
        answer_offer(&mut runner, saga, original, copy, choice);
        if cast {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, .. }
            ));
            let target = GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            };
            assert!(legal_actions(runner.state()).contains(&target));
            runner.act(target).unwrap();
            pay_for_copy(&mut runner, copy, &[land]);
        }
    } else {
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    }
    let state = runner.state();
    assert_complete(state);
    assert!(state.pending_replacement.is_none());
    assert_eq!(state.objects[&saga].zone, Zone::Graveyard);
    assert_eq!(state.objects[&land].tapped, cast);
    assert!(islands
        .into_iter()
        .flatten()
        .all(|id| !state.objects[&id].tapped));
    assert_eq!(state.players[1].life, if cast { life - 3 } else { life });
    assert_eq!(state.objects[&shock].zone, Zone::Graveyard);
    assert_eq!(state.objects[&rival].zone, Zone::Graveyard);
    assert_unlicensed(state, original);
    assert_unlicensed(state, other);
    // CR 704.5e: an uncast or resolved copy ceases to exist.
    assert!(!state.objects.contains_key(&copy));
}

// CR 109.5 + CR 603.3a: the attacker's controller chooses from their
// graveyard and casts the sorcery copy during combat.
#[test]
fn stolen_demilich_uses_the_trigger_controllers_graveyard_and_mana() {
    enum Selection {
        Cast,
        Skip,
        Invalidate,
    }
    let db = shared_card_db().expect("integration cards");
    for selection in [Selection::Cast, Selection::Skip, Selection::Invalidate] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let lich = scenario.add_real_card(P1, "Demilich", Zone::Battlefield, db);
        let act = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db);
        fund_spell(&mut scenario, P0, [ManaType::Red], 2);
        let islands = [(); 3].map(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db));
        let library =
            ["Mountain", "Plains"].map(|name| scenario.add_real_card(P0, name, Zone::Library, db));
        let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
        let shock = scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
        let other = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
        let crypt = scenario.add_real_card(P0, "Tormod's Crypt", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.cast(act).target_object(lich).resolve();
        assert_complete(runner.state());
        let creature = &runner.state().objects[&lich];
        assert_eq!((creature.owner, creature.controller), (P1, P0));
        assert!(creature.has_keyword(&Keyword::Haste));
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(lich, AttackTarget::Player(P1))])
            .unwrap();
        let action = match selection {
            Selection::Skip => GameAction::ChooseTarget { target: None },
            _ => choose_card(divination),
        };
        graveyard_target(&mut runner, lich, [divination, act], shock, action);
        if matches!(selection, Selection::Invalidate) {
            // CR 608.2b: move the sole target before the trigger resolves.
            runner
                .act(GameAction::ActivateAbility {
                    source_id: crypt,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
            let target = GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            };
            assert!(legal_actions(runner.state()).contains(&target));
            runner.act(target).unwrap();
            assert_eq!(runner.state().stack.len(), 2);
            runner.act(GameAction::PassPriority).unwrap();
            runner.act(GameAction::PassPriority).unwrap();
            assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
            assert_eq!(runner.state().stack[0].source_id, lich);
        }
        let events = resolve_trigger(&mut runner);
        if matches!(selection, Selection::Cast) {
            let copy = exiled_copy(&events, lich, divination);
            assert_ne!(copy, other);
            answer_offer(&mut runner, lich, divination, copy, CastChoice::Cast);
            pay_for_copy(&mut runner, copy, &islands);
            assert_unlicensed(runner.state(), divination);
            assert!(library
                .iter()
                .all(|id| runner.state().players[0].hand.contains(id)));
        } else {
            assert!(!events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::CopySpell,
                    subject: Some(_),
                    ..
                } | GameEvent::SpellCast { .. }
            )));
            assert!(islands.iter().all(|id| !runner.state().objects[id].tapped));
            assert!(runner.state().players[0].hand.is_empty());
            if matches!(selection, Selection::Skip) {
                assert_eq!(runner.state().objects[&divination].zone, Zone::Graveyard);
            } else {
                assert_unlicensed(runner.state(), divination);
            }
        }
        let state = runner.state();
        assert_complete(state);
        assert!(state.pending_replacement.is_none());
        assert_eq!(state.phase, Phase::DeclareAttackers);
        assert_eq!(state.objects[&shock].zone, Zone::Graveyard);
        assert!(state.players[1].hand.is_empty());
        assert!(!state.objects.values().any(|obj| obj.is_copy));
        assert_unlicensed(state, other);
    }
}

#[test]
fn printed_read_ahead_faces_clear_only_their_bound_number_gap() {
    let db = shared_card_db().expect("integration cards");
    let urza = "Urza Assembles the Titans";
    for name in [
        "Braids's Frightful Return",
        "Founding the Third Path",
        "Love Song of Night and Day",
        GIX,
        WAR,
        "The Phasing of Zhalfir",
        "The Weatherseed Treaty",
        "The World Spell",
        "Yotia Declares War",
        urza,
    ] {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert!(face.keywords.contains(&Keyword::ReadAhead));
        assert_eq!(
            face.triggers
                .iter()
                .filter_map(|trigger| trigger.saga_chapter)
                .max(),
            Some(3)
        );
        let [repl] = face.replacements.as_slice() else {
            panic!("expected one entry replacement on {name}");
        };
        assert_eq!(repl.event, ReplacementEvent::Moved);
        assert!(matches!(repl.mode, ReplacementMode::Mandatory));
        assert!(matches!(repl.valid_card, Some(TargetFilter::SelfRef)));
        assert_eq!(repl.destination_zone, Some(Zone::Battlefield));
        let choice = repl.execute.as_deref().unwrap();
        assert!(matches!(choice.effect.as_ref(), Effect::Choose {
            chooser: ControllerRef::You, choice_type, persist: true, selection: TargetSelectionMode::Chosen,
        } if *choice_type == CHAPTERS));
        let tail = choice.sub_ability.as_deref().unwrap();
        assert!(matches!(
            tail.effect.as_ref(),
            Effect::PutCounter {
                counter_type: CounterType::Lore,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::ChosenNumber
                },
                target: TargetFilter::SelfRef,
            }
        ));
        assert!(tail.sub_ability.is_none());
        let coverage = card_face_coverage(face);
        if name == urza {
            assert_eq!(coverage.gap_handlers(), ["Effect:unrecognized_clause_head"]);
            assert_eq!(coverage.gaps[0].source_text.as_deref(), Some("activate the loyalty abilities of planeswalkers you control twice this turn rather than only once"));
        } else {
            assert!(
                coverage.gap_handlers().is_empty(),
                "{name}: {:?}",
                coverage.gaps
            );
            assert!(coverage.is_supported(), "{name}");
        }
    }
    let fire = db.get_face_by_name("Liquid Fire").unwrap();
    let Some(AdditionalCost::Required(AbilityCost::EffectCost { effect })) = &fire.additional_cost
    else {
        panic!("expected Liquid Fire's additional cost");
    };
    assert!(matches!(
        effect.as_ref(),
        Effect::Choose {
            choice_type: ChoiceType::NumberRange {
                min: 0,
                max: Some(5),
                ..
            },
            persist: false,
            ..
        }
    ));
    assert!(matches!(
        fire.abilities[0].effect.as_ref(),
        Effect::DealDamage {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::ChosenNumber
            },
            ..
        }
    ));
    assert_eq!(
        card_face_coverage(fire).gap_handlers(),
        ["ResolverFeature:quantity_ref:ChosenNumber"]
    );
}
