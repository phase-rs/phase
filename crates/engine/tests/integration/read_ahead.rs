//! CR 714.3b: choose a starting chapter while the Saga is entering.
//! CR 702.155a: only the chapter matching the actual lore total can trigger.

use crate::support::{assert_complete, pass_until_prompt, shared_card_db};
use engine::ai_support::legal_actions;
use engine::game::coverage::card_face_coverage;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AdditionalCost, ChoiceType, ChosenAttribute, ControllerRef, Effect,
    NumberDistinctness, QuantityExpr, QuantityRef, ReplacementMode, TargetFilter,
    TargetSelectionMode,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    GameState, NamedChoiceSourceBinding, PendingReplacement, ReplacementChoiceKind, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectIncarnationRef;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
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
    scenario.with_mana_pool(
        player,
        [color, color]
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
    // CR 714.4: sacrifice only after the final chapter has left the stack.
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
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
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
    assert!(libraries[searcher].iter().all(|id| cards.contains(id)));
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
    let untouched = &state.players[other.0 as usize];
    assert_eq!(untouched.hand, hand);
    assert_eq!(untouched.library, library);
    assert_eq!(untouched.life, life);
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
    gix_chapter_two(P0, Entry::OpposingTapEffects);
    gix_chapter_two(P1, Entry::OpposingTapEffects);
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
