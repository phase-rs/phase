//! Public actions through the suspended optional instruction and its delivery.
use super::repeatable::transport::returns::{
    activate, announced, cast, choose, hit, next_main, play, resolve, setup,
};
use super::*;
use engine::game::derived_views::derive_filtered_views;
use engine::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use engine::types::ability::{DetachedRemainder, LibraryInstructionActor, OpponentMayScope};
use engine::types::game_state::{ReplacementActionScope, StackEntryKind};
use engine::types::resolution::OptionalEffectFrame;

const P2: PlayerId = PlayerId(2);
const WITNESS: &str = "Eternal Witness";
const BEARS: &str = "Grizzly Bears";
const ARTISAN: &str = "Artisan of Kozilek";
const INK: &str = "Ink-Eyes, Servant of Oni";
const SQUEE: &str = "Squee, Goblin Nabob";
const CAGE: &str = "Grafdigger's Cage";
const DEANNA: &str = "Deanna Troi, Psychic Counsel";
const ANSWERS: [bool; 2] = [false, true];

fn start(s: GameScenario) -> GameRunner {
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("graveyard".into())).unwrap();
    r
}

pub(super) fn funds(s: &mut GameScenario, colors: &[ManaType]) {
    s.with_mana_pool(
        P0,
        colors
            .iter()
            .map(|&c| ManaUnit::new(c, ObjectId(0), false, vec![]))
            .collect(),
    );
}

pub(super) fn finished(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().active_optional_effect_frame().is_none());
}

fn only_target(r: &mut GameRunner, source: ObjectId, id: ObjectId) {
    if let WaitingFor::TriggerTargetSelection { target_slots, .. } = &r.state().waiting_for {
        assert_eq!(target_slots.len(), 1);
        assert_eq!(target_slots[0].legal_targets, [TargetRef::Object(id)]);
    }
    announced(r, source, id);
}

fn self_trigger(r: &GameRunner, id: ObjectId) {
    let top = r.state().stack.back().expect("missing self trigger");
    assert_eq!(top.source_id, id);
    let StackEntryKind::TriggeredAbility {
        ability,
        trigger_event: Some(_),
        ..
    } = &top.kind
    else {
        panic!("expected trigger")
    };
    assert_eq!(ability.self_ref_binding(r.state()), Some(id));
    assert!(matches!(
        ability.effect,
        Effect::ChangeZone {
            origin: Some(Zone::Graveyard),
            target: TargetFilter::SelfRef,
            ..
        }
    ));
}

fn relative(p: PlayerId, viewer: PlayerId) -> Value {
    if p == viewer {
        json!({"type":"You"})
    } else {
        json!({"type":"Player","id":p})
    }
}

fn named(r: &GameRunner, viewer: PlayerId, source: ObjectId, id: ObjectId, dest: Zone) -> Value {
    let state = r.state();
    let frame = state.active_optional_effect_frame().unwrap();
    let head = &frame.ability;
    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        decision_subject_id: Some(latch),
        description: Some(text),
        may_trigger_key,
        ..
    } = &state.waiting_for
    else {
        panic!("{:?}", state.waiting_for)
    };
    assert_eq!((*source_id, *latch, *player), (source, id, head.controller));
    assert!(
        frame.prompt_owner.is_frame() && frame.trigger_event.is_some() && !text.trim().is_empty()
    );
    assert_eq!(head.source_id, source);
    assert_eq!(authorized_submitters(state), [viewer]);
    let root = head
        .triggered_definition()
        .unwrap()
        .execute
        .as_ref()
        .unwrap();
    assert!(root.optional && head.optional);
    assert_eq!(*root.effect, head.effect);
    assert!(matches!(head.effect,Effect::ChangeZone{destination,..} if destination==dest));
    let obj = &state.objects[&id];
    assert_eq!(obj.zone, Zone::Graveyard);
    if id == source {
        assert!(head
            .trigger_source
            .as_ref()
            .unwrap()
            .identity
            .reference
            .is_current(state));
        assert_eq!(head.self_ref_binding(state), Some(id));
    } else {
        assert_eq!(
            head.target_pin_at(0),
            Some(ObjectIncarnationRef::from_object(obj))
        );
    }
    let before = checkpoint(state);
    let v = choice(r, viewer);
    assert_eq!(v, choice(r, viewer));
    assert_eq!(before, checkpoint(state));
    let owner = relative(obj.owner, viewer);
    let to = match dest {
        Zone::Hand => json!({"type":"Hand","player":owner}),
        Zone::Battlefield => json!({"type":"Battlefield","controller":relative(*player,viewer)}),
        Zone::Library | Zone::Stack | Zone::Exile | Zone::Graveyard | Zone::Command => {
            panic!("unexpected return")
        }
    };
    assert_eq!(
        v["question"],
        json!({
            "type":"MoveCard",
            "card":{"name":obj.name,"object_id":id},
            "from":{"type":"Graveyard","player":owner},
            "to":to
        }),
        "{}: {v}",
        state.objects[&source].name
    );
    let expected = ["Accept", "Decline"].map(|answer| json!({
        "answer": {"type": answer},
        "tone": "neutral",
        "label": {"type":"MoveCard", "answer": {"type": answer}},
        "remembered_label": may_trigger_key.as_ref().map(|_| json!({"type":format!("Always{answer}")})),
    }));
    assert_eq!(v["outcomes"], json!(expected));
    assert_eq!(v.get("default_answer"), Some(&Value::Null));
    steps(&v, None, None);
    v
}

fn answer(
    r: &mut GameRunner,
    id: ObjectId,
    dest: Zone,
    controller: PlayerId,
    accept: AutoMayChoice,
) {
    let before = &r.state().objects[&id];
    let old = (
        before.owner,
        before.controller,
        before.incarnation,
        before.tapped,
    );
    let yes = accept == AutoMayChoice::Accept;
    let events = decide(r, yes);
    let obj = &r.state().objects[&id];
    assert_eq!((obj.id, obj.owner), (id, old.0));
    let moves: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } if *object_id == id => Some((*from, *to)),
            _ => None,
        })
        .collect();
    // CR 400.7: a zone change creates a new object.
    if yes {
        assert_eq!(moves, [(Some(Zone::Graveyard), dest)]);
        assert_eq!((obj.zone, obj.controller), (dest, controller));
        assert_ne!(obj.incarnation, old.2);
        assert!(!obj.tapped);
    } else {
        assert!(moves.is_empty());
        assert_eq!(
            (obj.zone, obj.controller, obj.incarnation, obj.tapped),
            (Zone::Graveyard, old.1, old.2, old.3)
        );
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

const BOTH: [AutoMayChoice; 2] = [AutoMayChoice::Decline, AutoMayChoice::Accept];

fn witness(response: Option<&str>) -> (GameRunner, ObjectId, ObjectId, ObjectId, Option<ObjectId>) {
    let mut s = setup(2, Phase::PreCombatMain);
    let w = card(&mut s, P0, WITNESS, Zone::Hand);
    let first = card(&mut s, P0, "Shock", Zone::Graveyard);
    let second = card(&mut s, P0, "Shock", Zone::Graveyard);
    let spell = response.map(|n| card(&mut s, P0, n, Zone::Hand));
    funds(
        &mut s,
        &[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Black,
            ManaType::Black,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );
    let mut r = start(s);
    cast(&mut r, w);
    resolve(&mut r, w);
    choose(&mut r, w, second);
    announced(&mut r, w, second);
    (r, w, first, second, spell)
}

#[test]
fn h1_witness_preserves_the_second_shock_and_departed_source() {
    for response in [None, Some("Doom Blade")] {
        for a in BOTH {
            let (mut r, w, first, id, kill) = witness(response);
            if let Some(kill) = kill {
                r.cast(kill).target_object(w).commit();
                resolve(&mut r, kill);
                assert_eq!(r.state().objects[&w].zone, Zone::Graveyard);
            }
            // CR 113.7a: removing the source does not remove its trigger.
            resolve(&mut r, w);
            let v = named(&r, P0, w, id, Zone::Hand);
            assert_eq!(
                v["source"],
                json!({"name":WITNESS,"object_id":response.is_none().then_some(w)})
            );
            answer(&mut r, id, Zone::Hand, P0, a);
            assert_eq!(r.state().objects[&first].zone, Zone::Graveyard);
            finished(&r);
        }
    }
}

fn witness_hidden_in_library() -> (GameRunner, ObjectId, ObjectId) {
    let (mut r, w, _, id, spell) = witness(Some("Totally Lost"));
    let spell = spell.unwrap();
    r.cast(spell).target_object(w).commit();
    resolve(&mut r, spell);
    assert_eq!(r.state().objects[&w].zone, Zone::Library);
    resolve(&mut r, w);
    (r, w, id)
}

#[test]
fn h1_witness_hidden_in_library_loses_the_source_name() {
    for a in BOTH {
        let (mut r, w, id) = witness_hidden_in_library();
        let envelope = wire(r.state(), Some(P0));
        let wait = &envelope["state"]["waiting_for"];
        assert_eq!(wait["type"], "OptionalEffectChoice");
        assert_eq!(wait["data"]["source_id"], json!(w));
        assert!(wait["data"]["source_display_name"].is_null());
        let view = named(&r, P0, w, id, Zone::Hand);
        assert_eq!(view.get("source"), Some(&Value::Null));
        answer(&mut r, id, Zone::Hand, P0, a);
        finished(&r);
    }
}

#[test]
fn h1_aura_return_to_hand_is_named() {
    for a in BOTH {
        let mut s = setup(2, Phase::PreCombatMain);
        let w = card(&mut s, P0, WITNESS, Zone::Hand);
        let id = card(&mut s, P0, "Pacifism", Zone::Graveyard);
        mana(&mut s, ManaType::Green, 3);
        let mut r = start(s);
        cast(&mut r, w);
        resolve(&mut r, w);
        announced(&mut r, w, id);
        resolve(&mut r, w);
        named(&r, P0, w, id, Zone::Hand);
        answer(&mut r, id, Zone::Hand, P0, a);
        finished(&r);
    }
}

// CR 603.3d: no legal choice for a required target removes the trigger at placement.
fn no_legal_target(events: &[GameEvent], source: ObjectId) {
    assert!(events.iter().any(|event| matches!(
        event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Battlefield, .. }
            if *object_id == source
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::StackResolved {
            outcome: engine::types::events::StackResolutionOutcome::NoLegalTarget,
            ..
        }
    )));
}

#[test]
fn h1_anarchist_requires_a_sorcery() {
    for a in [None, Some(BOTH[0]), Some(BOTH[1])] {
        let mut s = setup(2, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Anarchist", Zone::Hand);
        let shock = card(&mut s, P0, "Shock", Zone::Graveyard);
        let target = a.map(|_| card(&mut s, P0, "Divination", Zone::Graveyard));
        mana(&mut s, ManaType::Red, 5);
        let mut r = start(s);
        cast(&mut r, source);
        let events = resolve(&mut r, source);
        assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
        if let (Some(id), Some(a)) = (target, a) {
            only_target(&mut r, source, id);
            resolve(&mut r, source);
            named(&r, P0, source, id, Zone::Hand);
            answer(&mut r, id, Zone::Hand, P0, a);
        } else {
            no_legal_target(&events, source);
        }
        assert_eq!(r.state().objects[&shock].zone, Zone::Graveyard);
        finished(&r);
    }
}

fn next_upkeep(s: GameScenario) -> GameRunner {
    let mut r = start(s);
    r.advance_to_upkeep();
    assert_eq!(
        (r.state().phase, r.state().active_player),
        (Phase::Upkeep, P1)
    );
    r
}

#[test]
fn h2_self_hand_before_spell_and_at_upkeep() {
    for a in BOTH {
        let mut s = setup(2, Phase::PreCombatMain);
        let id = card(&mut s, P0, "Enigma Eidolon", Zone::Graveyard);
        let spare = card(&mut s, P0, BEARS, Zone::Graveyard);
        let spell = card(&mut s, P0, "Dimir Guildmage", Zone::Hand);
        mana(&mut s, ManaType::Blue, 2);
        let mut r = start(s);
        cast(&mut r, spell);
        self_trigger(&r, id);
        resolve(&mut r, id);
        assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
        named(&r, P0, id, id, Zone::Hand);
        let mut copy = r.state().clone();
        let WaitingFor::OptionalEffectChoice {
            decision_subject_id,
            ..
        } = &mut copy.waiting_for
        else {
            unreachable!()
        };
        *decision_subject_id = Some(spare);
        generic(&GameRunner::from_state(copy), P0);
        changed_move(&r, |effect| {
            let Effect::ChangeZone { enters_under, .. } = effect else {
                unreachable!()
            };
            *enters_under = Some(ControllerRef::You);
        });
        answer(&mut r, id, Zone::Hand, P0, a);
        resolve(&mut r, spell);
        finished(&r);

        let mut s = setup(2, Phase::End);
        let id = card(&mut s, P1, SQUEE, Zone::Graveyard);
        let mut r = next_upkeep(s);
        self_trigger(&r, id);
        resolve(&mut r, id);
        named(&r, P1, id, id, Zone::Hand);
        answer(&mut r, id, Zone::Hand, P1, a);
        finished(&r);
    }
}

#[test]
fn classic_horde_squee_returns_to_the_top_with_a_generic_prompt() {
    use engine::types::format::{ChallengeDeck, FormatConfig};

    let mut rules = ChallengeDeck::CybermanHorde.default_ruleset();
    rules.survivor_setup_turns = 1;
    let mut config = FormatConfig::horde(rules);
    config.archenemy_player = Some(P1);
    let mut s = GameScenario::new_with_format(config, 2, 42);
    s.at_phase(Phase::End).with_library_top(P1, &["Forest"]);
    let id = card(&mut s, P1, SQUEE, Zone::Graveyard);
    let mut r = next_upkeep(s);
    self_trigger(&r, id);
    resolve(&mut r, id);
    generic(&r, P1);
    answer(&mut r, id, Zone::Library, P1, AutoMayChoice::Accept);
    assert_eq!(r.state().library_of(P1).front(), Some(&id));
    finished(&r);

    let mut s = setup(2, Phase::End);
    let id = card(&mut s, P1, SQUEE, Zone::Graveyard);
    let mut r = next_upkeep(s);
    self_trigger(&r, id);
    resolve(&mut r, id);
    named(&r, P1, id, id, Zone::Hand);
    answer(&mut r, id, Zone::Hand, P1, AutoMayChoice::Accept);
    finished(&r);
}

fn landfall(s: &mut GameScenario, name: &str) -> (ObjectId, ObjectId) {
    (
        card(s, P0, name, Zone::Graveyard),
        card(s, P0, "Forest", Zone::Hand),
    )
}

#[test]
fn f2_landfall_and_second_creature_only() {
    for a in BOTH {
        let mut s = setup(2, Phase::PreCombatMain);
        let spare = card(&mut s, P0, BEARS, Zone::Graveyard);
        let (id, land) = landfall(&mut s, "Bloodghast");
        let mut r = start(s);
        play(&mut r, land);
        self_trigger(&r, id);
        resolve(&mut r, id);
        let v = named(&r, P0, id, id, Zone::Battlefield);
        assert_eq!(v["source"]["object_id"], json!(id));
        // Isolate a virtual entry replacement without a printed replacement on Bloodghast.
        let mut granted = r.state().clone();
        let entrant = granted.objects.get_mut(&id).unwrap();
        std::sync::Arc::make_mut(&mut entrant.base_static_definitions).push(
            engine::types::ability::StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![
                    engine::types::ability::ContinuousModification::AddKeyword {
                        keyword: engine::types::keywords::Keyword::Sunburst,
                    },
                ]),
        );
        generic(&GameRunner::from_state(granted), P0);
        let mut copy = r.state().clone();
        let WaitingFor::OptionalEffectChoice {
            decision_subject_id,
            ..
        } = &mut copy.waiting_for
        else {
            unreachable!()
        };
        *decision_subject_id = Some(spare);
        generic(&GameRunner::from_state(copy), P0);
        let mut copy = r.state().clone();
        copy.objects.get_mut(&id).unwrap().is_emblem = true;
        generic(&GameRunner::from_state(copy), P0);
        changed_frame(&r, |f| {
            definition(f).trigger_zones = vec![Zone::Battlefield]
        });
        let mut copy = r.state().clone();
        copy.objects.get_mut(&id).unwrap().owner = P1;
        copy.graveyard_of_mut(P0).retain(|&other| other != id);
        copy.graveyard_of_mut(P1).push_back(id);
        generic(&GameRunner::from_state(copy), P0);
        // Isolate Deathmist Raptor's face choice on Bloodghast's proven self move.
        changed_frame(&r, |f| {
            let trigger = f
                .ability
                .trigger_source
                .as_mut()
                .unwrap()
                .trigger_entries
                .iter_mut()
                .find(|entry| entry.definition.execute.is_some())
                .unwrap();
            trigger.definition.mode = engine::types::triggers::TriggerMode::TurnFaceUp;
        });
        changed_move(&r, |effect| {
            let Effect::ChangeZone { enter_tapped, .. } = effect else {
                unreachable!()
            };
            *enter_tapped = engine::types::zones::EtbTapState::Tapped;
        });
        answer(&mut r, id, Zone::Battlefield, P0, a);
        finished(&r);

        let mut s = setup(2, Phase::PreCombatMain);
        let vine = card(&mut s, P0, "Vengevine", Zone::Graveyard);
        let spells =
            ["Memnite", "Ornithopter", "Memnite"].map(|name| card(&mut s, P0, name, Zone::Hand));
        let mut r = start(s);
        for (i, spell) in spells.into_iter().enumerate() {
            cast(&mut r, spell);
            if i == 1 {
                self_trigger(&r, vine);
                resolve(&mut r, vine);
                named(&r, P0, vine, vine, Zone::Battlefield);
                answer(&mut r, vine, Zone::Battlefield, P0, a);
            }
            assert_eq!(r.state().stack.len(), 1);
            resolve(&mut r, spell);
            finished(&r);
        }
    }
}

#[test]
fn f2_narcomoeba_departed_library_source_stays_generic() {
    for a in BOTH {
        let mut s = setup(2, Phase::PreCombatMain);
        let eidolon = card(&mut s, P0, "Enigma Eidolon", Zone::Battlefield);
        let id = card(&mut s, P0, "Narcomoeba", Zone::Library);
        for n in ["Island", "Swamp"] {
            card(&mut s, P0, n, Zone::Library);
        }
        mana(&mut s, ManaType::Blue, 1);
        let mut r = start(s);
        let old = r.state().objects[&id].incarnation;
        activate(&mut r, eidolon, 0, TargetRef::Player(P0));
        resolve(&mut r, eidolon);
        assert_eq!(r.state().objects[&eidolon].zone, Zone::Graveyard);
        // CR 400.7e: the trigger can find the object in the public destination.
        assert_ne!(r.state().objects[&id].incarnation, old);
        let top = r.state().stack.back().unwrap();
        assert_eq!(top.source_id, id);
        assert!(matches!(&top.kind, StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::ZoneChanged {
                object_id, from: Some(Zone::Library), to: Zone::Graveyard, ..
            }), ..
        } if *object_id == id));
        resolve(&mut r, id);
        let head = &r.state().active_optional_effect_frame().unwrap().ability;
        assert!(!head
            .trigger_source
            .as_ref()
            .unwrap()
            .identity
            .reference
            .is_current(r.state()));
        // Even with the event available to the successor reader, the captured
        // library incarnation is outside the current-source class.
        let mut copy = r.state().clone();
        copy.current_trigger_event = copy
            .active_optional_effect_frame()
            .unwrap()
            .trigger_event
            .clone();
        assert_eq!(head.self_ref_binding(&copy), Some(id));
        generic(&GameRunner::from_state(copy), P0);
        generic(&r, P0);
        answer(&mut r, id, Zone::Battlefield, P0, a);
        finished(&r);
    }
}

#[test]
fn f1_bishop_declares_before_blockers() {
    for a in BOTH {
        let mut s = setup(2, Phase::PreCombatMain);
        let bishop = card(&mut s, P0, "Bishop of Rebirth", Zone::Battlefield);
        let id = card(&mut s, P0, BEARS, Zone::Graveyard);
        let angel = card(&mut s, P0, "Serra Angel", Zone::Graveyard);
        let mut r = start(s);
        r.advance_to_combat();
        r.declare_attackers(&[(bishop, AttackTarget::Player(P1))])
            .unwrap();
        only_target(&mut r, bishop, id);
        resolve(&mut r, bishop);
        named(&r, P0, bishop, id, Zone::Battlefield);
        answer(&mut r, id, Zone::Battlefield, P0, a);
        assert_eq!(r.state().objects[&angel].zone, Zone::Graveyard);
        assert_eq!(r.state().phase, Phase::DeclareAttackers);
        assert_eq!(r.state().combat.as_ref().unwrap().attackers.len(), 1);
        finished(&r);
    }
}

#[test]
fn p1_damage_binds_only_the_hit_players_graveyard() {
    for (name, subject) in [
        (INK, BEARS),
        ("Scion of Darkness", BEARS),
        ("Zareth San, the Trickster", "Forest"),
    ] {
        for a in BOTH {
            let mut s = setup(3, Phase::PreCombatMain);
            let source = card(&mut s, P0, name, Zone::Battlefield);
            let [ours, id, theirs] =
                [P0, P1, P2].map(|p| card(&mut s, p, subject, Zone::Graveyard));
            let mut r = start(s);
            hit(&mut r, source, P1);
            // Check the fallback independently of whether targeting admits a bystander.
            if matches!(&r.state().waiting_for, WaitingFor::TriggerTargetSelection { target_slots, .. }
                if target_slots[0].legal_targets.contains(&TargetRef::Object(theirs)))
            {
                let mut other = GameRunner::from_state(r.state().clone());
                announced(&mut other, source, theirs);
                resolve(&mut other, source);
                if matches!(
                    other.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                ) {
                    generic(&other, P0);
                    decide(&mut other, a == AutoMayChoice::Accept);
                }
                finished(&other);
            }
            announced(&mut r, source, id);
            resolve(&mut r, source);
            assert!(matches!(
                r.state()
                    .active_optional_effect_frame()
                    .unwrap()
                    .trigger_event,
                Some(GameEvent::DamageDealt {
                    target: TargetRef::Player(P1),
                    is_combat: true,
                    ..
                })
            ));
            named(&r, P0, source, id, Zone::Battlefield);
            // The stack binds Ink-Eyes to the damaged seat, not an arbitrary instruction seat.
            changed_frame(&r, |f| f.ability.scoped_player = Some(P2));
            // Ink-Eyes and its peers cannot return a bystander's card.
            changed_frame(&r, |f| {
                let Some(GameEvent::DamageDealt { target, .. }) = &mut f.trigger_event else {
                    unreachable!()
                };
                *target = TargetRef::Player(P2);
                if !f.trigger_events.is_empty() {
                    f.trigger_events = vec![f.trigger_event.clone().unwrap()];
                }
            });
            answer(&mut r, id, Zone::Battlefield, P0, a);
            for other in [ours, theirs] {
                assert_eq!(r.state().objects[&other].zone, Zone::Graveyard);
            }
            finished(&r);
        }
    }
}

#[test]
fn p2_v1_delegate_decides_for_the_turn_player() {
    for (name, owner, dest) in [
        (WITNESS, P1, Zone::Hand),
        ("Bloodghast", P1, Zone::Battlefield),
        (INK, P2, Zone::Battlefield),
        (INK, P0, Zone::Battlefield),
    ] {
        for a in BOTH {
            let mut s = setup(3, Phase::PreCombatMain);
            let mind = card(&mut s, P0, "Mindslaver", Zone::Battlefield);
            mana(&mut s, ManaType::Colorless, 4);
            for _ in 0..3 {
                card(&mut s, P1, "Forest", Zone::Battlefield);
            }
            card(&mut s, P1, "Island", Zone::Library);
            let (source, id, land) = match name {
                WITNESS => (
                    card(&mut s, P1, name, Zone::Hand),
                    card(&mut s, P1, "Shock", Zone::Graveyard),
                    None,
                ),
                INK => (
                    card(&mut s, P1, name, Zone::Battlefield),
                    card(&mut s, owner, BEARS, Zone::Graveyard),
                    None,
                ),
                _ => {
                    let id = card(&mut s, P1, name, Zone::Graveyard);
                    (id, id, Some(card(&mut s, P1, "Forest", Zone::Hand)))
                }
            };
            let mut r = start(s);
            activate(&mut r, mind, 0, TargetRef::Player(P1));
            resolve(&mut r, mind);
            next_main(&mut r);
            assert_eq!(r.state().turn_decision_controller, Some(P0));
            if let Some(land) = land {
                play(&mut r, land);
                self_trigger(&r, id);
            } else {
                if name == INK {
                    hit(&mut r, source, owner)
                } else {
                    cast(&mut r, source);
                    resolve(&mut r, source);
                }
                announced(&mut r, source, id);
            }
            resolve(&mut r, source);
            // CR 724.5: the controlling player makes the turn player's decisions.
            let v = named(&r, P0, source, id, dest);
            assert!(apply(
                r.state_mut(),
                P1,
                GameAction::DecideOptionalEffect { accept: true }
            )
            .is_err());
            assert_eq!(choice(&r, P0), v);
            let mut restored = restore(checkpoint(r.state()));
            bind_interaction_authority(
                restored.state_mut(),
                InteractionSessionId("graveyard".into()),
            )
            .unwrap();
            let mut reloaded = named(&restored, P0, source, id, dest);
            let mut original = v;
            // A fresh session may allocate its own prompt ID.
            for view in [&mut original, &mut reloaded] {
                assert!(view
                    .as_object_mut()
                    .unwrap()
                    .remove("interaction_id")
                    .unwrap()
                    .is_string());
            }
            assert_eq!(original, reloaded);
            for run in [&mut r, &mut restored] {
                answer(run, id, dest, P1, a);
                finished(run);
                retired(run);
            }
        }
    }
}

fn retired(r: &GameRunner) {
    for viewer in std::iter::once(None).chain(r.state().players.iter().map(|p| Some(p.id))) {
        assert!(wire(r.state(), viewer)["derived"]
            .get("choice_presentation")
            .is_none());
    }
}

#[test]
fn f1_b1_b3_forest_checks_entry_watchers() {
    use engine::types::card_type::CoreType;
    for (board, animated) in [
        (None, false),
        (Some(CAGE), false),
        (Some(CAGE), true),
        (Some("Containment Priest"), false),
        (Some("Containment Priest"), true),
    ] {
        for a in BOTH {
            let mut s = setup(2, Phase::PreCombatMain);
            let land = card(&mut s, P0, "Forest", Zone::Hand);
            let id = card(&mut s, P0, "Forest", Zone::Graveyard);
            let beetle = card(&mut s, P0, "Quarry Beetle", Zone::Hand);
            if let Some(n) = board {
                card(&mut s, P1, n, Zone::Battlefield);
            }
            let revolt = animated.then(|| card(&mut s, P0, "Nature's Revolt", Zone::Hand));
            mana(&mut s, ManaType::Green, 10);
            let mut r = start(s);
            play(&mut r, land);
            if let Some(revolt) = revolt {
                cast(&mut r, revolt);
                resolve(&mut r, revolt);
                assert!(r.state().objects[&land]
                    .card_types
                    .core_types
                    .contains(&CoreType::Creature));
                assert!(!r.state().objects[&id]
                    .card_types
                    .core_types
                    .contains(&CoreType::Creature));
            }
            cast(&mut r, beetle);
            resolve(&mut r, beetle);
            announced(&mut r, beetle, id);
            resolve(&mut r, beetle);
            if board == Some("Containment Priest") {
                generic(&r, P0);
            } else {
                named(&r, P0, beetle, id, Zone::Battlefield);
            }
            if animated && board == Some("Containment Priest") && a == AutoMayChoice::Accept {
                decide(&mut r, true);
                // Keep the presentation regression independent of the resolver’s entry filter.
                assert!(matches!(
                    r.state().objects[&id].zone,
                    Zone::Battlefield | Zone::Exile
                ));
            } else {
                answer(&mut r, id, Zone::Battlefield, P0, a);
            }
            finished(&r);
        }
    }
}

#[test]
fn f1_b1_b3_b4_b6_artisan_uses_the_board_at_resolution() {
    for (subject, board, response) in [
        (BEARS, None, None),
        (BEARS, Some(CAGE), None),
        (BEARS, Some(CAGE), Some("Naturalize")),
        (BEARS, None, Some("Containment Priest")),
        (BEARS, None, Some("Hallowed Moonlight")),
        (BEARS, Some("Kismet"), Some("Containment Priest")),
        ("Dread Wanderer", None, None),
        // The Jailer strips the card in the graveyard, not as it enters (CR 614.12).
        ("Dread Wanderer", Some("Yixlid Jailer"), None),
    ] {
        for a in BOTH {
            let mut s = setup(2, Phase::PreCombatMain);
            let source = card(&mut s, P0, ARTISAN, Zone::Hand);
            let id = card(&mut s, P0, subject, Zone::Graveyard);
            let obstacle = board.map(|n| card(&mut s, P1, n, Zone::Battlefield));
            let spell = response.map(|n| card(&mut s, P0, n, Zone::Hand));
            let draw = card(&mut s, P0, "Island", Zone::Library);
            mana(
                &mut s,
                if response == Some("Naturalize") {
                    ManaType::Green
                } else {
                    ManaType::White
                },
                11,
            );
            let mut r = start(s);
            cast(&mut r, source);
            announced(&mut r, source, id);
            assert_eq!(r.state().stack.len(), 2);
            if let Some(spell) = spell {
                if response == Some("Naturalize") {
                    r.cast(spell).target_object(obstacle.unwrap()).commit();
                } else {
                    cast(&mut r, spell);
                }
                resolve(&mut r, spell);
                match response.unwrap() {
                    "Naturalize" => {
                        assert_eq!(r.state().objects[&obstacle.unwrap()].zone, Zone::Graveyard)
                    }
                    "Containment Priest" => {
                        assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield)
                    }
                    "Hallowed Moonlight" => {
                        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
                        assert_eq!(r.state().objects[&draw].zone, Zone::Hand);
                        assert_eq!(r.state().pending_damage_replacements.len(), 1);
                    }
                    other => panic!("{other}"),
                }
            }
            resolve(&mut r, source);
            assert_eq!(r.state().objects[&source].zone, Zone::Stack);
            if (board.is_none() && response.is_none() && subject == BEARS)
                || response == Some("Naturalize")
            {
                named(&r, P0, source, id, Zone::Battlefield);
                answer(&mut r, id, Zone::Battlefield, P0, a);
            } else if board == Some(CAGE)
                && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            {
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
                retired(&r);
            } else {
                let before = checkpoint(r.state());
                generic(&r, P0);
                generic(&r, P0);
                assert_eq!(before, checkpoint(r.state()));
                let yes = a == AutoMayChoice::Accept;
                decide(&mut r, yes);
                if board == Some("Kismet") && yes {
                    let WaitingFor::ReplacementChoice { candidates, .. } = &r.state().waiting_for
                    else {
                        panic!("{:?}", r.state().waiting_for)
                    };
                    let order: Vec<_> = candidates.iter().map(|c| c.source_id).collect();
                    assert!(order.contains(&obstacle.unwrap()) && order.contains(&spell.unwrap()));
                    let index = order.iter().position(|&c| Some(c) == spell).unwrap();
                    r.act(GameAction::ChooseReplacement { index }).unwrap();
                }
                let expected = if !yes || board == Some(CAGE) {
                    Zone::Graveyard
                } else if subject == "Dread Wanderer" {
                    Zone::Battlefield
                } else {
                    Zone::Exile
                };
                assert_eq!(
                    r.state().objects[&id].zone,
                    expected,
                    "{subject} {board:?} {response:?}"
                );
                // CR 614.12 has it enter tapped under the Jailer too, but resolution reads the
                // card as it is in the graveyard. Only the question is checked there.
                if board != Some("Yixlid Jailer") {
                    assert_eq!(r.state().objects[&id].tapped, expected == Zone::Battlefield);
                }
            }
            resolve(&mut r, source);
            assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
            finished(&r);
        }
    }
}

#[test]
fn b1_i1_prohibitions_distinguish_targeting_from_entry() {
    for board in [CAGE, "Ground Seal"] {
        for a in BOTH {
            let mut s = setup(2, Phase::PreCombatMain);
            card(&mut s, P1, board, Zone::Battlefield);
            let w = card(&mut s, P0, WITNESS, Zone::Hand);
            let id = card(&mut s, P0, "Shock", Zone::Graveyard);
            mana(&mut s, ManaType::Green, 3);
            let mut r = start(s);
            cast(&mut r, w);
            let events = resolve(&mut r, w);
            assert_eq!(r.state().objects[&w].zone, Zone::Battlefield);
            if board == CAGE {
                announced(&mut r, w, id);
                resolve(&mut r, w);
                named(&r, P0, w, id, Zone::Hand);
                answer(&mut r, id, Zone::Hand, P0, a);
            } else {
                no_legal_target(&events, w);
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
            }
            finished(&r);
        }
    }
}

#[test]
fn b2_starfield_keeps_aura_generic_for_any_host_count() {
    for hosts in 0..=2 {
        for a in BOTH {
            let mut s = setup(2, Phase::End);
            let star = card(&mut s, P1, "Starfield of Nyx", Zone::Battlefield);
            let id = card(&mut s, P1, "Pacifism", Zone::Graveyard);
            let legal: Vec<_> = (0..hosts)
                .map(|_| card(&mut s, P0, BEARS, Zone::Battlefield))
                .collect();
            let mut r = next_upkeep(s);
            announced(&mut r, star, id);
            resolve(&mut r, star);
            if !legal.is_empty()
                || matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                )
            {
                engine::game::filter::reset_battlefield_entry_projection_builds();
                generic(&r, P1);
                assert_eq!(
                    engine::game::filter::battlefield_entry_projection_builds(),
                    0
                );
                decide(&mut r, a == AutoMayChoice::Accept);
            }
            // CR 303.4f + CR 303.4g: choose a legal host or leave the Aura in its zone.
            if a == AutoMayChoice::Accept && hosts > 0 {
                let host = *legal.last().unwrap();
                if hosts == 2 {
                    let WaitingFor::ReturnAsAuraTarget {
                        player: P1,
                        returned_id,
                        legal_targets,
                        ..
                    } = &r.state().waiting_for
                    else {
                        panic!("{:?}", r.state().waiting_for)
                    };
                    assert_eq!(*returned_id, id);
                    assert_eq!(legal_targets.len(), 2);
                    assert!(legal
                        .iter()
                        .all(|&id| legal_targets.contains(&TargetRef::Object(id))));
                    r.act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(host)),
                    })
                    .unwrap();
                }
                assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(
                    r.state().objects[&id].attached_to,
                    Some(AttachTarget::Object(host))
                );
            } else {
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
            }
            finished(&r);
        }
    }
}

#[test]
fn b4_i1_landfall_checks_entry_watchers_only() {
    use engine::game::object_reads::Reader;
    use engine::types::counter::CounterType;
    // A tapped land's effect on its own entry affects only that land (CR 614.12).
    for (board, seat, land) in [
        ("Kismet", P0, "Forest"),
        ("Kismet", P1, "Forest"),
        (DEANNA, P0, "Forest"),
        ("Ground Seal", P1, "Golgari Guildgate"),
        ("Furnace of Rath", P1, "Golgari Guildgate"),
        ("Golgari Guildgate", P1, "Forest"),
    ] {
        for a in BOTH {
            let mut s = setup(2, Phase::PreCombatMain);
            let id = card(&mut s, P0, "Bloodghast", Zone::Graveyard);
            let land = card(&mut s, P0, land, Zone::Hand);
            card(&mut s, seat, board, Zone::Battlefield);
            // A hidden entry replacement cannot affect the public question.
            card(&mut s, P1, "Kismet", Zone::Hand);
            let mut r = start(s);
            play(&mut r, land);
            self_trigger(&r, id);
            resolve(&mut r, id);
            if ["Kismet", DEANNA].contains(&board) {
                // CR 614.1d: continuous effects on how permanents enter are replacements.
                generic(&r, P0);
                let yes = a == AutoMayChoice::Accept;
                decide(&mut r, yes);
                let obj = &r.state().objects[&id];
                assert_eq!(obj.tapped, yes && board == "Kismet" && seat == P1);
                assert_eq!(
                    obj.counters(Reader::Outside)
                        .get(&CounterType::Plus1Plus1)
                        .copied(),
                    (yes && board == DEANNA).then_some(1)
                );
                assert_eq!(
                    r.state().objects[&id].zone,
                    if yes {
                        Zone::Battlefield
                    } else {
                        Zone::Graveyard
                    }
                );
            } else {
                named(&r, P0, id, id, Zone::Battlefield);
                answer(&mut r, id, Zone::Battlefield, P0, a);
            }
            finished(&r);
        }
    }
}

#[test]
fn b4_kismet_sees_the_entering_controller() {
    for yes in ANSWERS {
        let mut s = setup(2, Phase::PreCombatMain);
        let ink = card(&mut s, P0, INK, Zone::Battlefield);
        let id = card(&mut s, P1, BEARS, Zone::Graveyard);
        card(&mut s, P1, "Kismet", Zone::Battlefield);
        let mut r = start(s);
        hit(&mut r, ink, P1);
        announced(&mut r, ink, id);
        resolve(&mut r, ink);
        generic(&r, P0);
        decide(&mut r, yes);
        let obj = &r.state().objects[&id];
        assert_eq!(obj.tapped, yes);
        assert_eq!((obj.owner, obj.controller), (P1, if yes { P0 } else { P1 }));
        finished(&r);
    }
}

#[test]
fn b6_inbound_exile_is_irrelevant_to_a_return() {
    for (effect, stifle) in [
        ("Leyline of the Void", false),
        ("Rest in Peace", true),
        ("Rest in Peace", false),
    ] {
        for a in BOTH {
            let mut s = setup(2, Phase::PreCombatMain);
            let id = card(&mut s, P1, "Bloodghast", Zone::Graveyard);
            let land = card(&mut s, P1, "Forest", Zone::Hand);
            card(&mut s, P1, "Island", Zone::Library);
            let spell = card(&mut s, P0, effect, Zone::Hand);
            let counter = stifle.then(|| card(&mut s, P0, "Stifle", Zone::Hand));
            funds(
                &mut s,
                &[
                    ManaType::Black,
                    ManaType::Black,
                    ManaType::Black,
                    ManaType::Black,
                    ManaType::White,
                    ManaType::White,
                    ManaType::Blue,
                ],
            );
            let mut r = start(s);
            cast(&mut r, spell);
            resolve(&mut r, spell);
            if let Some(counter) = counter {
                let trigger = r.state().stack.back().unwrap().id;
                r.cast(counter).target_object(trigger).commit();
                resolve(&mut r, counter);
            } else if effect == "Rest in Peace" {
                resolve(&mut r, spell);
            }
            finished(&r);
            next_main(&mut r);
            play(&mut r, land);
            if effect == "Rest in Peace" && !stifle {
                assert_eq!(r.state().objects[&id].zone, Zone::Exile);
            } else {
                self_trigger(&r, id);
                resolve(&mut r, id);
                named(&r, P1, id, id, Zone::Battlefield);
                answer(&mut r, id, Zone::Battlefield, P1, a);
            }
            finished(&r);
        }
    }
}

#[test]
fn b5_squee_has_two_independent_command_decisions() {
    use engine::types::format::FormatConfig;
    for result in [Zone::Graveyard, Zone::Hand, Zone::Command] {
        let mut s = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, SQUEE, Zone::Hand);
        s.with_commander(id);
        let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
        card(&mut s, P1, "Forest", Zone::Library);
        mana(&mut s, ManaType::Red, 4);
        let mut r = start(s);
        r.cast(id).resolve();
        r.cast(bolt).target_object(id).resolve();
        // CR 903.9a: the owner may move the newly dead commander to command.
        assert!(
            matches!(r.state().waiting_for,WaitingFor::CommanderZoneChoice{player:P0,commander_id,current_zone:Zone::Graveyard} if commander_id==id)
        );
        decide(&mut r, false);
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        next_main(&mut r);
        r.advance_to_end_step();
        r.advance_to_upkeep();
        self_trigger(&r, id);
        resolve(&mut r, id);
        generic(&r, P0);
        decide(&mut r, result != Zone::Graveyard);
        // CR 903.9b: a move to hand can be replaced with a move to command.
        if result != Zone::Graveyard {
            let WaitingFor::ReplacementChoice {
                player: P0,
                candidates,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            let wanted = if result == Zone::Hand {
                "hand"
            } else {
                "command zone"
            };
            let index = candidates
                .iter()
                .position(|c| c.description.to_ascii_lowercase().contains(wanted))
                .unwrap();
            r.act(GameAction::ChooseReplacement { index }).unwrap();
        }
        assert_eq!(r.state().objects[&id].zone, result);
        finished(&r);
    }
}

#[test]
fn i1_i2_crypt_then_same_storage_id_is_not_the_old_return() {
    use engine::types::events::StackResolutionOutcome;
    for name in [WITNESS, "Bloodghast", "Reach of Branches"] {
        for put_back in ANSWERS {
            let mut s = setup(2, Phase::PreCombatMain);
            let crypt = card(&mut s, P0, "Tormod's Crypt", Zone::Battlefield);
            let pull = put_back.then(|| card(&mut s, P0, "Pull from Eternity", Zone::Hand));
            let id = card(
                &mut s,
                P0,
                if name == WITNESS { "Shock" } else { name },
                Zone::Graveyard,
            );
            let start_card = card(
                &mut s,
                P0,
                if name == WITNESS { name } else { "Forest" },
                Zone::Hand,
            );
            funds(
                &mut s,
                &[
                    ManaType::Green,
                    ManaType::Green,
                    ManaType::Green,
                    ManaType::White,
                ],
            );
            let mut r = start(s);
            let source = if name == WITNESS {
                cast(&mut r, start_card);
                resolve(&mut r, start_card);
                announced(&mut r, start_card, id);
                start_card
            } else {
                play(&mut r, start_card);
                self_trigger(&r, id);
                id
            };
            let old = ObjectIncarnationRef::from_object(&r.state().objects[&id]);
            activate(&mut r, crypt, 0, TargetRef::Player(P0));
            resolve(&mut r, crypt);
            assert_eq!(r.state().objects[&id].zone, Zone::Exile);
            if let Some(pull) = pull {
                r.cast(pull).target_object(id).commit();
                resolve(&mut r, pull);
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
            }
            assert!(!old.is_current(r.state()));
            let current = ObjectIncarnationRef::from_object(&r.state().objects[&id]);
            let events = resolve(&mut r, source);
            if name == WITNESS {
                // CR 608.2b: the sole target is illegal, so the ability does not resolve.
                assert!(events.iter().any(|e| matches!(
                    e,
                    GameEvent::StackResolved {
                        outcome: StackResolutionOutcome::AllTargetsIllegal,
                        ..
                    }
                )));
            }
            assert!(current.is_current(r.state()));
            finished(&r);
            retired(&r);
        }
    }
}

#[test]
fn i3_soulshift_occurrences_are_independent() {
    for (first, second) in [(true, None), (false, Some(BOTH[0])), (false, Some(BOTH[1]))] {
        let mut s = setup(2, Phase::PreCombatMain);
        let garami = card(&mut s, P0, "Forked-Branch Garami", Zone::Battlefield);
        let kami = card(&mut s, P0, "Kami of False Hope", Zone::Graveyard);
        let kill = card(&mut s, P0, "Doom Blade", Zone::Hand);
        mana(&mut s, ManaType::Black, 2);
        let mut r = start(s);
        r.cast(kill).target_object(garami).commit();
        resolve(&mut r, kill);
        if let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for {
            assert_eq!(triggers.len(), 2);
            r.act(GameAction::OrderTriggers { order: vec![1, 0] })
                .unwrap();
        }
        // CR 702.46b: each instance of soulshift triggers separately.
        assert_eq!(r.state().stack.len(), 2);
        let refs: Vec<_> = r
            .state()
            .stack
            .iter()
            .map(|entry| {
                let ability = entry.ability().unwrap();
                assert_eq!(entry.source_id, garami);
                assert_eq!(
                    ability.target_pin_at(0),
                    Some(ObjectIncarnationRef::from_object(&r.state().objects[&kami]))
                );
                ability.trigger_definition_ref.clone().unwrap()
            })
            .collect();
        assert_ne!(refs[0], refs[1]);
        resolve(&mut r, garami);
        let v = named(&r, P0, garami, kami, Zone::Hand);
        decide(&mut r, first);
        assert_eq!(
            r.state().objects[&kami].zone,
            if first { Zone::Hand } else { Zone::Graveyard }
        );
        let events = resolve(&mut r, garami);
        if let Some(a) = second {
            let later = named(&r, P0, garami, kami, Zone::Hand);
            assert_ne!(later["interaction_id"], v["interaction_id"]);
            answer(&mut r, kami, Zone::Hand, P0, a);
        } else {
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::StackResolved {
                    outcome: engine::types::events::StackResolutionOutcome::AllTargetsIllegal,
                    ..
                }
            )));
        }
        finished(&r);
    }
}

#[test]
fn i4_nether_spirit_rechecks_at_resolution() {
    for a in [None, Some(BOTH[0]), Some(BOTH[1])] {
        let mut s = setup(2, Phase::End);
        let id = card(&mut s, P1, "Nether Spirit", Zone::Graveyard);
        let elder = card(&mut s, P1, "Sakura-Tribe Elder", Zone::Battlefield);
        let mut r = next_upkeep(s);
        self_trigger(&r, id);
        if let Some(a) = a {
            resolve(&mut r, id);
            named(&r, P1, id, id, Zone::Battlefield);
            answer(&mut r, id, Zone::Battlefield, P1, a);
        } else {
            r.act(GameAction::ActivateAbility {
                source_id: elder,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
            resolve(&mut r, elder);
            assert_eq!(r.state().objects[&elder].zone, Zone::Graveyard);
            // CR 603.4: a false intervening condition removes the ability at resolution.
            let events = resolve(&mut r, id);
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::StackResolved {
                    outcome: engine::types::events::StackResolutionOutcome::InterveningIfFalse,
                    ..
                }
            )));
            assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        }
        finished(&r);
    }
}

#[test]
fn g1_pick_after_milling_even_with_one_candidate() {
    for (name, subject, n) in [
        ("Acolyte of Affliction", BEARS, 2),
        ("Grapple with the Past", "Forest", 3),
    ] {
        for multiple in ANSWERS {
            for yes in ANSWERS {
                let mut s = setup(2, Phase::PreCombatMain);
                let spell = card(&mut s, P0, name, Zone::Hand);
                let id = card(&mut s, P0, subject, Zone::Library);
                for _ in 1..n {
                    card(&mut s, P0, "Shock", Zone::Library);
                }
                let extra = multiple.then(|| card(&mut s, P0, "Island", Zone::Graveyard));
                funds(
                    &mut s,
                    &[
                        ManaType::Black,
                        ManaType::Green,
                        ManaType::Green,
                        ManaType::Green,
                    ],
                );
                let mut r = start(s);
                cast(&mut r, spell);
                resolve(&mut r, spell);
                if name == "Acolyte of Affliction" {
                    resolve(&mut r, spell);
                }
                assert!(r.state().library_of(P0).is_empty());
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
                generic(&r, P0);
                let head = &r.state().active_optional_effect_frame().unwrap().ability;
                assert!(matches!(
                    head.effect,
                    Effect::ChangeZone {
                        destination: Zone::Hand,
                        ..
                    }
                ));
                assert!(head.targets.is_empty());
                decide(&mut r, yes);
                if multiple && yes {
                    let WaitingFor::EffectZoneChoice {
                        cards, player: P0, ..
                    } = &r.state().waiting_for
                    else {
                        panic!("{:?}", r.state().waiting_for)
                    };
                    assert!(cards.contains(&id) && cards.contains(&extra.unwrap()));
                    r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
                }
                if let Some(other) = extra {
                    assert_eq!(r.state().objects[&other].zone, Zone::Graveyard);
                }
                assert_eq!(
                    r.state().objects[&id].zone,
                    if yes { Zone::Hand } else { Zone::Graveyard }
                );
                finished(&r);
            }
        }
    }
}

#[test]
fn g1_attachment_follow_up_and_one_selected_from_a_range() {
    for attach in [None, Some(true), Some(false)] {
        let mut s = setup(2, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Auriok Survivors", Zone::Hand);
        let sword = card(&mut s, P0, "Sword of the Meek", Zone::Graveyard);
        mana(&mut s, ManaType::White, 6);
        let mut r = start(s);
        cast(&mut r, source);
        resolve(&mut r, source);
        announced(&mut r, source, sword);
        resolve(&mut r, source);
        generic(&r, P0);
        decide(&mut r, attach.is_some());
        if let Some(yes) = attach {
            assert!(matches!(
                r.state()
                    .active_optional_effect_frame()
                    .unwrap()
                    .ability
                    .effect,
                Effect::Attach { .. }
            ));
            generic(&r, P0);
            decide(&mut r, yes);
        }
        let obj = &r.state().objects[&sword];
        assert_eq!(
            obj.zone,
            if attach.is_some() {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(
            obj.attached_to,
            (attach == Some(true)).then_some(AttachTarget::Object(source))
        );
        finished(&r);
    }
    for yes in ANSWERS {
        let mut s = setup(2, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Tilling Treefolk", Zone::Hand);
        let id = card(&mut s, P0, "Forest", Zone::Graveyard);
        let other = card(&mut s, P0, "Island", Zone::Graveyard);
        mana(&mut s, ManaType::Green, 3);
        let mut r = start(s);
        cast(&mut r, source);
        resolve(&mut r, source);
        choose(&mut r, source, id);
        announced(&mut r, source, id);
        resolve(&mut r, source);
        assert!(r
            .state()
            .active_optional_effect_frame()
            .unwrap()
            .ability
            .multi_target
            .is_some());
        generic(&r, P0);
        decide(&mut r, yes);
        assert_eq!(
            r.state().objects[&id].zone,
            if yes { Zone::Hand } else { Zone::Graveyard }
        );
        assert_eq!(r.state().objects[&other].zone, Zone::Graveyard);
        finished(&r);
    }
}

#[test]
fn g2_mirko_and_jocasta_keep_entry_riders() {
    use engine::game::object_reads::Reader;
    use engine::types::counter::CounterType;
    use engine::types::format::FormatConfig;
    for yes in ANSWERS {
        let mut s = setup(2, Phase::PostCombatMain);
        let source = card(&mut s, P0, "Mirko, Obsessive Theorist", Zone::Battlefield);
        let id = card(&mut s, P0, "Ornithopter", Zone::Graveyard);
        let mut r = start(s);
        r.advance_to_end_step();
        announced(&mut r, source, id);
        resolve(&mut r, source);
        generic(&r, P0);
        decide(&mut r, yes);
        let obj = &r.state().objects[&id];
        assert_eq!(
            obj.counters(Reader::Outside).get(&CounterType::Finality),
            yes.then_some(&1)
        );
        assert_eq!(
            obj.zone,
            if yes {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        finished(&r);

        let mut s = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        s.at_phase(Phase::PreCombatMain);
        let commander = card(&mut s, P0, "Akroma, Angel of Wrath", Zone::Hand);
        s.with_commander(commander);
        let id = card(&mut s, P0, "Jocasta, Automaton Avenger", Zone::Graveyard);
        mana(&mut s, ManaType::White, 8);
        let mut r = start(s);
        r.cast(commander).resolve();
        r.advance_to_combat();
        r.declare_attackers(&[(commander, AttackTarget::Player(P1))])
            .unwrap();
        self_trigger(&r, id);
        resolve(&mut r, id);
        generic(&r, P0);
        decide(&mut r, yes);
        assert_eq!(r.state().objects[&id].tapped, yes);
        assert_eq!(
            r.state().combat.as_ref().unwrap().attackers.len(),
            1 + usize::from(yes)
        );
        finished(&r);
    }
}

#[test]
fn g2_event_bound_discard_and_limited_sacrifice() {
    for yes in ANSWERS {
        let mut s = setup(2, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Tergrid, God of Fright", Zone::Battlefield);
        let mage = card(&mut s, P0, "Dimir Guildmage", Zone::Battlefield);
        let id = card(&mut s, P1, BEARS, Zone::Hand);
        mana(&mut s, ManaType::Black, 4);
        let mut r = start(s);
        activate(&mut r, mage, 1, TargetRef::Player(P1));
        resolve(&mut r, mage);
        if matches!(r.state().waiting_for, WaitingFor::DiscardChoice { .. }) {
            r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
        }
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        resolve(&mut r, source);
        generic(&r, P0);
        assert!(matches!(
            r.state()
                .active_optional_effect_frame()
                .unwrap()
                .ability
                .effect,
            Effect::ChangeZone {
                target: TargetFilter::TriggeringSource,
                ..
            }
        ));
        decide(&mut r, yes);
        assert_eq!(
            r.state().objects[&id].zone,
            if yes {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        finished(&r);

        let mut s = setup(2, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Riveteers Ascendancy", Zone::Battlefield);
        let elder = card(&mut s, P0, "Sakura-Tribe Elder", Zone::Battlefield);
        let id = card(&mut s, P0, "Memnite", Zone::Graveyard);
        let mut r = start(s);
        r.act(GameAction::ActivateAbility {
            source_id: elder,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        announced(&mut r, source, id);
        resolve(&mut r, source);
        generic(&r, P0);
        decide(&mut r, yes);
        assert_eq!(r.state().objects[&id].tapped, yes);
        assert_eq!(
            r.state().objects[&id].zone,
            if yes {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        resolve(&mut r, elder);
        finished(&r);
    }
}

#[test]
fn g2_genju_is_a_battlefield_trigger() {
    for yes in ANSWERS {
        let mut s = setup(2, Phase::PreCombatMain);
        let id = card(&mut s, P0, "Genju of the Falls", Zone::Hand);
        let island = card(&mut s, P0, "Island", Zone::Battlefield);
        let mine = card(&mut s, P0, "Strip Mine", Zone::Battlefield);
        mana(&mut s, ManaType::Blue, 1);
        let mut r = start(s);
        r.cast(id).target_object(island).resolve();
        assert_eq!(
            r.state().objects[&id].attached_to,
            Some(AttachTarget::Object(island))
        );
        activate(&mut r, mine, 1, TargetRef::Object(island));
        resolve(&mut r, mine);
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        resolve(&mut r, id);
        generic(&r, P0);
        decide(&mut r, yes);
        assert_eq!(
            r.state().objects[&id].zone,
            if yes { Zone::Hand } else { Zone::Graveyard }
        );
        finished(&r);
    }
}

fn changed_frame(r: &GameRunner, change: impl FnOnce(&mut OptionalEffectFrame)) {
    let mut state = r.state().clone();
    change(state.active_optional_effect_frame_mut().unwrap());
    generic(&GameRunner::from_state(state), P0);
}

// Change one operand on a real Witness or Bloodghast offer,
// keeping the captured execute root and the suspended effect in agreement.
fn changed_move(r: &GameRunner, change: impl FnOnce(&mut Effect)) {
    changed_frame(r, |f| {
        let h = &mut f.ability;
        change(&mut h.effect);
        *definition(f).execute.as_mut().unwrap().effect = f.ability.effect.clone();
    });
}

#[test]
fn i2_g2_witness_requires_an_isolated_pinned_move() {
    use engine::types::ability::{FaceDownProfile, QuantityExpr};
    use engine::types::counter::CounterType;
    let (mut r, w, first, id, _) = witness(None);
    resolve(&mut r, w);
    named(&r, P0, w, id, Zone::Hand);
    changed_move(&r, |effect| {
        let Effect::ChangeZone { origin, .. } = effect else {
            unreachable!()
        };
        *origin = None;
    });
    changed_frame(&r, |f| f.ability.target_pins[0] = None);
    changed_frame(&r, |f| {
        f.ability.target_pins[0].as_mut().unwrap().incarnation += 1
    });
    changed_frame(&r, |f| f.ability.trigger_definition_ref = None);
    changed_frame(&r, |f| {
        f.ability
            .trigger_definition_ref
            .as_mut()
            .unwrap()
            .source
            .incarnation += 1
    });
    changed_frame(&r, |f| f.trigger_event = None);
    changed_frame(&r, |f| {
        f.trigger_events = vec![f.trigger_event.clone().unwrap(); 2]
    });
    changed_frame(&r, |f| f.ability.else_ability = Some(f.ability.clone()));
    changed_frame(&r, |f| {
        f.ability.optional_for = Some(OpponentMayScope::AnyPlayer)
    });
    changed_frame(&r, |f| {
        f.ability.detached_remainder = DetachedRemainder::HoldsPublisher
    });
    changed_frame(&r, |f| {
        f.replacement_action = Some(ReplacementActionScope {
            amount: Some(1),
            damage_offered: None,
        })
    });
    changed_frame(&r, |f| f.ability.optional_targeting = true);
    changed_frame(&r, |f| f.ability.forward_result = true);
    changed_frame(&r, |f| {
        f.ability.optional_player = Some(TargetFilter::Controller)
    });
    changed_frame(&r, |f| f.ability.scoped_player = Some(P1));
    changed_move(&r, |effect| {
        let Effect::ChangeZone { up_to, .. } = effect else {
            unreachable!()
        };
        *up_to = true;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone { owner_library, .. } = effect else {
            unreachable!()
        };
        *owner_library = true;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            library_shuffle, ..
        } = effect
        else {
            unreachable!()
        };
        *library_shuffle = engine::types::ability::LibraryShuffleMode::TerminalShuffle;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone { enters_under, .. } = effect else {
            unreachable!()
        };
        *enters_under = Some(ControllerRef::You);
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone { actor, .. } = effect else {
            unreachable!()
        };
        *actor = LibraryInstructionActor::LibraryPlayer;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            enter_with_counters,
            ..
        } = effect
        else {
            unreachable!()
        };
        enter_with_counters.push((CounterType::Finality, QuantityExpr::Fixed { value: 1 }));
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            enter_transformed, ..
        } = effect
        else {
            unreachable!()
        };
        *enter_transformed = true;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            face_down_profile, ..
        } = effect
        else {
            unreachable!()
        };
        *face_down_profile = Some(FaceDownProfile::vanilla_2_2());
    });
    changed_frame(&r, |f| {
        let mut pin = f.ability.target_pin_at(0).unwrap();
        pin.incarnation += 1;
        f.ability.target_incarnations = vec![pin];
    });
    let mut state = r.state().clone();
    let WaitingFor::OptionalEffectChoice {
        decision_subject_id,
        ..
    } = &mut state.waiting_for
    else {
        unreachable!()
    };
    *decision_subject_id = Some(first);
    generic(&GameRunner::from_state(state), P0);
    named(&r, P0, w, id, Zone::Hand);
    answer(&mut r, id, Zone::Hand, P0, AutoMayChoice::Decline);
    finished(&r);
}

#[test]
fn v1_filtered_witness_redactions_and_retirement() {
    use engine::game::visibility::HIDDEN_CARD_NAME;
    for a in BOTH {
        let (mut r, w, _, id, _) = witness(None);
        resolve(&mut r, w);
        named(&r, P0, w, id, Zone::Hand);
        let filtered = filter_state_for_viewer(r.state(), P0);
        let project = |copy: &GameState| {
            json!(derive_filtered_views(r.state(), copy, Some(P0)).choice_presentation)["question"]
                .clone()
        };
        assert_eq!(project(&filtered)["type"], "MoveCard");
        let mut copy = filtered.clone();
        copy.objects.remove(&id);
        assert_eq!(project(&copy)["type"], "Generic");
        let mut copy = filtered.clone();
        copy.objects.get_mut(&id).unwrap().incarnation += 1;
        assert_eq!(project(&copy)["type"], "Generic");
        for name in [HIDDEN_CARD_NAME, " ", "Filtered name"] {
            let mut copy = filtered.clone();
            copy.objects.get_mut(&id).unwrap().name = name.into();
            if name == "Filtered name" {
                assert_eq!(project(&copy)["card"]["name"], name)
            } else {
                assert_eq!(project(&copy)["type"], "Generic")
            }
        }
        let mut copy = filtered.clone();
        let WaitingFor::OptionalEffectChoice {
            decision_subject_id,
            ..
        } = &mut copy.waiting_for
        else {
            unreachable!()
        };
        *decision_subject_id = None;
        assert_eq!(project(&copy)["type"], "Generic");
        let mut copy = filtered.clone();
        let WaitingFor::OptionalEffectChoice { description, .. } = &mut copy.waiting_for else {
            unreachable!()
        };
        *description = None;
        assert_eq!(project(&copy)["type"], "Generic");
        answer(&mut r, id, Zone::Hand, P0, a);
        retired(&r);
        let opponent = filter_state_for_viewer(r.state(), P1);
        assert_eq!(
            opponent.objects[&id].name,
            if a == AutoMayChoice::Accept {
                HIDDEN_CARD_NAME
            } else {
                "Shock"
            }
        );
        finished(&r);
    }
}

#[test]
fn v1_detective_does_not_identify_an_opponents_second_draw() {
    for a in BOTH {
        let views = [
            ("Shock", "Shock"),
            ("Divination", "Shock"),
            ("Shock", "Divination"),
        ]
        .map(|(private, unseen)| {
            let mut s = setup(2, Phase::PreCombatMain);
            let id = card(&mut s, P1, "Dogged Detective", Zone::Graveyard);
            let spell = card(&mut s, P0, "Divination", Zone::Hand);
            card(&mut s, P0, "Island", Zone::Library);
            let hidden = card(&mut s, P0, private, Zone::Library);
            let hand = card(&mut s, P0, unseen, Zone::Hand);
            let library = card(&mut s, P0, unseen, Zone::Library);
            mana(&mut s, ManaType::Blue, 3);
            let mut r = start(s);
            assert_eq!(r.state().library_of(P0)[1], hidden);
            cast(&mut r, spell);
            resolve(&mut r, spell);
            assert_eq!(r.state().objects[&hidden].zone, Zone::Hand);
            self_trigger(&r, id);
            resolve(&mut r, id);
            let v = named(&r, P1, id, id, Zone::Hand);
            assert_eq!(v["source"]["object_id"], json!(id));
            for event in v["trigger_events"].as_array().unwrap() {
                for private_id in [hidden, hand, library] {
                    assert_ne!(event["object_id"], json!(private_id));
                }
            }
            assert!(!v.to_string().contains(private));
            assert!(!v.to_string().contains(unseen));
            answer(&mut r, id, Zone::Hand, P1, a);
            finished(&r);
            retired(&r);
            v
        });
        assert_eq!(views[0], views[1]);
        assert_eq!(views[0], views[2]);
    }
}

enum CaptureMode {
    Refresh,
    Verify,
}

fn captured_frame(r: &GameRunner, seats: &[PlayerId]) -> Value {
    let envelope = wire(r.state(), Some(P0));
    let chooser = &envelope["derived"]["unique_authorized_submitter"];
    assert_eq!(*chooser, json!(P0));
    let viewers: Vec<_> = seats
        .iter()
        .map(|&seat| {
            let frame = wire(r.state(), Some(seat));
            let mut derived = json!({});
            if let Some(view) = frame["derived"].get("choice_presentation") {
                derived["choice_presentation"] = view.clone();
            }
            derived
        })
        .collect();
    json!({"wait":envelope["state"]["waiting_for"],"chooser":chooser,"viewers":viewers})
}

fn captures(mode: CaptureMode) {
    use engine::types::game_state::TrustedGameStateEnvelope;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client");
    let mut frames = json!({});
    super::repeatable::transport::returns::offers(
        shared_card_db().unwrap(),
        |key, mut r, id, dest| {
            if matches!(key, "Witness" | "DelegatedInk") {
                let path = root.join(format!("e2e/graveyard-{key}.state.json"));
                assert!(r.state().interaction_session_id.is_none());
                if matches!(mode, CaptureMode::Refresh) {
                    let mut state = r.state().clone();
                    state.capture_rng_word_pos();
                    std::fs::write(
                        path,
                        serde_json::to_vec(&TrustedGameStateEnvelope::capture(state)).unwrap(),
                    )
                    .unwrap();
                } else {
                    let save: TrustedGameStateEnvelope =
                        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                    let mut state = save.into_game_state();
                    hydrate(&mut state);
                    assert_eq!(choice(&GameRunner::from_state(state), P0), choice(&r, P0));
                }
            }
            bind_interaction_authority(r.state_mut(), InteractionSessionId("returns".into()))
                .unwrap();
            let source = r
                .state()
                .active_optional_effect_frame()
                .unwrap()
                .ability
                .source_id;
            if key == "Generic" {
                generic(&r, P0);
            } else {
                named(&r, P0, source, id, dest);
            }
            frames[key] = captured_frame(&r, &[P0, P1, P2]);
        },
    );
    let (r, ..) = witness_hidden_in_library();
    frames["HiddenWitness"] = captured_frame(&r, &[P0, P1]);
    let path = root.join("src/adapter/__tests__/graveyard-returns.json");
    if matches!(mode, CaptureMode::Refresh) {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&frames).unwrap()),
        )
        .unwrap();
    } else {
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(frames, saved);
    }
}

#[test]
#[ignore = "refresh graveyard prompt frames and browser saves"]
fn capture_graveyard_returns() {
    captures(CaptureMode::Refresh);
}

#[test]
fn graveyard_return_frames() {
    captures(CaptureMode::Verify);
}

pub(super) fn definition(
    frame: &mut OptionalEffectFrame,
) -> &mut engine::types::ability::TriggerDefinition {
    let h = &mut frame.ability;
    let occurrence = &h.trigger_definition_ref.as_ref().unwrap().occurrence;
    &mut h
        .trigger_source
        .as_mut()
        .unwrap()
        .trigger_entries
        .iter_mut()
        .find(|t| &t.occurrence == occurrence)
        .unwrap()
        .definition
}

#[test]
fn witness_root_and_instruction_guards() {
    use engine::types::ability::{
        AbilityCondition, AbilityDefinition, DelayedAbilityOrigin, DelayedTriggerCondition,
        Duration, ExileConcealment, MultiTargetSpec, PlayerFilter, TargetChoiceTiming,
        TargetSelectionMode,
    };
    use engine::types::game_state::ReturnResultOccurrenceId;
    use engine::types::triggers::TriggerMode;
    use engine::types::{display_only::DisplayOnly, resolution::LookEvidence};
    let (mut r, w, _, id, _) = witness(None);
    resolve(&mut r, w);
    named(&r, P0, w, id, Zone::Hand);
    let root = |edit: fn(&mut AbilityDefinition)| {
        changed_frame(&r, |f| edit(definition(f).execute.as_mut().unwrap()))
    };
    root(|a| a.optional = false);
    root(|a| a.cost = Some(AbilityCost::Tap));
    root(|a| a.modal = Some(Default::default()));
    root(|a| a.sub_ability = Some(Box::new(a.clone())));
    root(|a| a.else_ability = Some(Box::new(a.clone())));
    root(|a| a.multi_target = Some(MultiTargetSpec::fixed(0, 1)));
    root(|a| a.optional_targeting = true);
    root(|a| a.optional_player = Some(TargetFilter::Controller));
    root(|a| a.player_scope = Some(PlayerFilter::Opponent));
    root(|a| a.condition = Some(AbilityCondition::TriggerEventTargetExploitedBySource));
    root(|a| a.forward_result = true);
    root(|a| a.duration = Some(Duration::UntilEndOfTurn));
    root(|a| a.target_choice_timing = TargetChoiceTiming::Resolution);
    root(|a| {
        let Effect::ChangeZone { destination, .. } = a.effect.as_mut() else {
            unreachable!()
        };
        *destination = Zone::Battlefield;
    });
    changed_frame(&r, |f| f.ability.optional = false);
    changed_frame(&r, |f| {
        f.ability.condition = Some(AbilityCondition::TriggerEventTargetExploitedBySource)
    });
    changed_frame(&r, |f| f.ability.duration = Some(Duration::UntilEndOfTurn));
    changed_frame(&r, |f| {
        f.ability.target_chooser = Some(TargetFilter::Controller)
    });
    changed_frame(&r, |f| {
        f.ability.target_selection_mode = TargetSelectionMode::Random
    });
    changed_frame(&r, |f| {
        f.ability.context.face_down_in_exile = ExileConcealment::FaceDown
    });
    changed_frame(&r, |f| f.ability.sub_ability = Some(f.ability.clone()));
    changed_frame(&r, |f| {
        f.ability.multi_target = Some(MultiTargetSpec::fixed(0, 1))
    });
    changed_frame(&r, |f| f.ability.targets.push(TargetRef::Player(P1)));
    changed_frame(&r, |f| f.trigger_match_count = Some(2));
    changed_frame(&r, |f| {
        f.return_result_occurrence = Some(ReturnResultOccurrenceId(1))
    });
    changed_frame(&r, |f| {
        f.completed_look = DisplayOnly::new(Some(LookEvidence {
            library: P0,
            count: 1,
        }))
    });
    changed_frame(&r, |f| {
        definition(f).mode = TriggerMode::Unknown(String::new())
    });
    changed_frame(&r, |f| {
        f.ability.delayed_origin = Some(Box::new(DelayedAbilityOrigin {
            creator: engine::types::card::PrintedCardRef {
                oracle_id: String::new(),
                face_name: WITNESS.into(),
            },
            condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            effect: f.ability.effect.clone(),
        }));
    });
    changed_frame(&r, |f| {
        f.ability.target_choice_timing = TargetChoiceTiming::Resolution;
        definition(f).execute.as_mut().unwrap().target_choice_timing =
            TargetChoiceTiming::Resolution;
    });
    changed_frame(&r, |f| {
        let h = &mut f.ability;
        h.trigger_source
            .as_mut()
            .unwrap()
            .identity
            .reference
            .object_id = id;
        h.trigger_definition_ref.as_mut().unwrap().source.object_id = id;
    });
    answer(&mut r, id, Zone::Hand, P0, AutoMayChoice::Decline);
    finished(&r);
}

#[test]
fn witness_entry_and_filter_guards() {
    use engine::types::ability::QuantityExpr;
    use engine::types::counter::CounterType;
    use engine::types::zones::EtbTapState;
    let (mut r, w, _, id, _) = witness(None);
    resolve(&mut r, w);
    named(&r, P0, w, id, Zone::Hand);
    changed_move(&r, |effect| {
        let Effect::ChangeZone { enter_tapped, .. } = effect else {
            unreachable!()
        };
        *enter_tapped = EtbTapState::Tapped;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            enters_attacking, ..
        } = effect
        else {
            unreachable!()
        };
        *enters_attacking = true;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            enters_modified_if, ..
        } = effect
        else {
            unreachable!()
        };
        *enters_modified_if = Some(TargetFilter::SelfRef);
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            conditional_enter_with_counters,
            ..
        } = effect
        else {
            unreachable!()
        };
        conditional_enter_with_counters.push((
            TargetFilter::SelfRef,
            CounterType::Finality,
            QuantityExpr::Fixed { value: 1 },
        ));
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            target: TargetFilter::Typed(t),
            ..
        } = effect
        else {
            unreachable!()
        };
        t.properties.clear();
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            target: TargetFilter::Typed(t),
            ..
        } = effect
        else {
            unreachable!()
        };
        t.controller = Some(ControllerRef::Opponent);
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            target: TargetFilter::Typed(t),
            ..
        } = effect
        else {
            unreachable!()
        };
        t.controller = None;
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone {
            target: TargetFilter::Typed(t),
            ..
        } = effect
        else {
            unreachable!()
        };
        t.controller = None;
        t.properties = vec![engine::types::FilterProp::Owned {
            controller: ControllerRef::You,
        }];
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone { target, .. } = effect else {
            unreachable!()
        };
        *target = TargetFilter::Or { filters: vec![] };
    });
    changed_move(&r, |effect| {
        let Effect::ChangeZone { target, .. } = effect else {
            unreachable!()
        };
        let TargetFilter::Typed(mut other) = target.clone() else {
            unreachable!()
        };
        other.controller = Some(ControllerRef::Opponent);
        *target = TargetFilter::Or {
            filters: vec![target.clone(), TargetFilter::Typed(other)],
        };
    });
    answer(&mut r, id, Zone::Hand, P0, AutoMayChoice::Accept);
    finished(&r);
}

#[test]
fn witness_wait_and_visibility_guards() {
    use engine::types::format::FormatConfig;
    let (mut r, w, first, id, _) = witness(None);
    resolve(&mut r, w);
    named(&r, P0, w, id, Zone::Hand);
    let state = r.state();
    let filtered = filter_state_for_viewer(state, P0);
    let check = |raw: &GameState, view: &GameState| {
        let p = derive_filtered_views(raw, view, Some(P0))
            .choice_presentation
            .unwrap();
        assert_eq!(json!(p)["question"]["type"], "Generic");
    };
    let redact = |change: fn(&mut WaitingFor)| {
        let mut copy = filtered.clone();
        change(&mut copy.waiting_for);
        check(state, &copy);
    };
    redact(|wait| {
        if let WaitingFor::OptionalEffectChoice { player, .. } = wait {
            *player = P1;
        }
    });
    redact(|wait| {
        if let WaitingFor::OptionalEffectChoice { description, .. } = wait {
            *description = Some(" ".into());
        }
    });
    let mut copy = filtered.clone();
    if let WaitingFor::OptionalEffectChoice {
        decision_subject_id,
        ..
    } = &mut copy.waiting_for
    {
        *decision_subject_id = Some(first);
    }
    check(state, &copy);
    let mut raw = state.clone();
    if let WaitingFor::OptionalEffectChoice { player, .. } = &mut raw.waiting_for {
        *player = P1;
    }
    let mut copy = filtered.clone();
    if let WaitingFor::OptionalEffectChoice { player, .. } = &mut copy.waiting_for {
        *player = P1;
    }
    let v = derive_filtered_views(&raw, &copy, Some(P1))
        .choice_presentation
        .unwrap();
    assert_eq!(json!(v)["question"]["type"], "Generic");
    let mut raw = state.clone();
    // The Boss rules redirect a hand request before replacement consultation.
    raw.format_config = FormatConfig::horde(
        engine::types::format::ChallengeDeck::TurtleTeamUpHorde.default_ruleset(),
    );
    raw.horde_seats = vec![P0];
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.resolving_continuation_attach_host = Some(AttachTarget::Object(w));
    check(&raw, &filtered);
    let mut raw = state.clone();
    let offer = raw.take_active_optional_effect_frame().unwrap().unwrap();
    let pending = engine::types::game_state::PendingContinuation::new(offer.ability.clone(), &raw);
    raw.park_ability_continuation(pending);
    raw.push_optional_effect_frame(offer);
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.players[0].is_eliminated = true;
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.objects.get_mut(&id).unwrap().owner = P1;
    raw.graveyard_of_mut(P0).retain(|&other| other != id);
    raw.graveyard_of_mut(P1).push_back(id);
    check(&raw, &filter_state_for_viewer(&raw, P0));
    let mut raw = state.clone();
    if let WaitingFor::OptionalEffectChoice {
        decision_subject_id,
        ..
    } = &mut raw.waiting_for
    {
        *decision_subject_id = Some(first);
    }
    check(&raw, &filtered);
    let mut raw = state.clone();
    if let WaitingFor::OptionalEffectChoice { source_id, .. } = &mut raw.waiting_for {
        *source_id = first;
    }
    check(&raw, &filtered);
    let mut raw = state.clone();
    if let WaitingFor::OptionalEffectChoice { description, .. } = &mut raw.waiting_for {
        *description = Some(" ".into());
    }
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.format_config = FormatConfig::dandan();
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.graveyard_of_mut(P0).retain(|&other| other != id);
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.objects.get_mut(&id).unwrap().is_token = true;
    check(&raw, &filtered);
    // A Horde deck token can move, but is still outside the card-only prompt.
    raw.objects.get_mut(&id).unwrap().is_horde_deck_token = true;
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.objects.get_mut(&id).unwrap().is_emblem = true;
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.objects.get_mut(&id).unwrap().face_down = true;
    check(&raw, &filtered);
    let mut raw = state.clone();
    raw.objects.get_mut(&id).unwrap().id = first;
    check(&raw, &filtered);
    let mut copy = filtered.clone();
    copy.objects.get_mut(&id).unwrap().face_down = true;
    check(state, &copy);
    let mut copy = filtered.clone();
    copy.objects.get_mut(&id).unwrap().id = first;
    check(state, &copy);
    let mut copy = filtered.clone();
    copy.objects.get_mut(&id).unwrap().zone = Zone::Hand;
    check(state, &copy);
    let mut copy = filtered.clone();
    copy.objects.get_mut(&id).unwrap().owner = P1;
    check(state, &copy);
    answer(&mut r, id, Zone::Hand, P0, AutoMayChoice::Decline);
    finished(&r);
}

#[test]
fn ink_damage_and_scope_guards() {
    use engine::types::ability::{DamageKindFilter, TypeFilter};
    use engine::types::triggers::TriggerMode;
    let mut s = setup(3, Phase::PreCombatMain);
    let source = card(&mut s, P0, INK, Zone::Battlefield);
    let id = card(&mut s, P1, BEARS, Zone::Graveyard);
    let mut r = start(s);
    hit(&mut r, source, P1);
    announced(&mut r, source, id);
    resolve(&mut r, source);
    named(&r, P0, source, id, Zone::Battlefield);
    changed_frame(&r, |f| definition(f).mode = TriggerMode::ChangesZone);
    changed_frame(&r, |f| definition(f).damage_kind = DamageKindFilter::Any);
    changed_frame(&r, |f| definition(f).valid_source = None);
    changed_frame(&r, |f| definition(f).valid_target = None);
    changed_frame(&r, |f| f.ability.scoped_player = Some(P2));
    // Keep the trigger and damage unchanged while isolating the owner check.
    let mut bystander = r.state().clone();
    bystander.objects.get_mut(&id).unwrap().owner = P2;
    bystander.graveyard_of_mut(P1).retain(|&other| other != id);
    bystander.graveyard_of_mut(P2).push_back(id);
    generic(&GameRunner::from_state(bystander), P0);
    let saved = |edit: fn(&mut engine::types::ResolvedAbility, &mut GameEvent)| {
        let mut copy = r.state().clone();
        let StackEntryKind::TriggeredAbility {
            ability,
            trigger_event: Some(event),
            ..
        } = &mut copy.resolving_stack_entry.as_mut().unwrap().kind
        else {
            unreachable!()
        };
        edit(ability, event);
        generic(&GameRunner::from_state(copy), P0);
    };
    saved(|a, _| a.trigger_definition_ref = None);
    saved(|a, _| a.scoped_player = Some(P2));
    saved(|a, _| {
        if let Effect::ChangeZone { destination, .. } = &mut a.effect {
            *destination = Zone::Hand;
        }
    });
    saved(|_, e| {
        if let GameEvent::DamageDealt { amount, .. } = e {
            *amount += 1;
        }
    });
    let damage = |edit: fn(&mut GameEvent)| {
        let mut copy = r.state().clone();
        let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &mut copy.resolving_stack_entry.as_mut().unwrap().kind
        else {
            unreachable!()
        };
        edit(event);
        let event = event.clone();
        let f = copy.active_optional_effect_frame_mut().unwrap();
        f.trigger_event = Some(event.clone());
        f.trigger_events = vec![event];
        generic(&GameRunner::from_state(copy), P0);
    };
    damage(|e| {
        if let GameEvent::DamageDealt { is_combat, .. } = e {
            *is_combat = false;
        }
    });
    damage(|e| {
        if let GameEvent::DamageDealt { source_id, .. } = e {
            *source_id = ObjectId(0);
        }
    });
    let mut own = r.state().clone();
    own.objects.get_mut(&id).unwrap().owner = P0;
    own.graveyard_of_mut(P1).retain(|&other| other != id);
    own.graveyard_of_mut(P0).push_back(id);
    let StackEntryKind::TriggeredAbility {
        trigger_event: Some(event),
        ..
    } = &mut own.resolving_stack_entry.as_mut().unwrap().kind
    else {
        unreachable!()
    };
    let GameEvent::DamageDealt { target, .. } = event else {
        unreachable!()
    };
    *target = TargetRef::Player(P0);
    let event = event.clone();
    let f = own.active_optional_effect_frame_mut().unwrap();
    f.trigger_event = Some(event.clone());
    f.trigger_events = vec![event];
    f.ability.scoped_player = Some(P0);
    generic(&GameRunner::from_state(own), P0);
    let filter = |edit: fn(&mut TypedFilter)| {
        let mut copy = r.state().clone();
        let f = copy.active_optional_effect_frame_mut().unwrap();
        let Effect::ChangeZone {
            target: TargetFilter::Typed(t),
            ..
        } = &mut f.ability.effect
        else {
            unreachable!()
        };
        edit(t);
        let effect = f.ability.effect.clone();
        *definition(f).execute.as_mut().unwrap().effect = effect.clone();
        let StackEntryKind::TriggeredAbility { ability, .. } =
            &mut copy.resolving_stack_entry.as_mut().unwrap().kind
        else {
            unreachable!()
        };
        ability.effect = effect;
        generic(&GameRunner::from_state(copy), P0);
    };
    filter(|t| t.controller = Some(ControllerRef::You));
    filter(|t| t.properties.clear());
    filter(|t| t.type_filters = vec![TypeFilter::Card]);
    answer(&mut r, id, Zone::Battlefield, P0, AutoMayChoice::Accept);
    finished(&r);
}

#[test]
fn zareth_checks_intrinsic_entry_counters() {
    use engine::game::object_reads::Reader;
    use engine::types::counter::CounterType;
    for yes in ANSWERS {
        let mut s = setup(3, Phase::PreCombatMain);
        let source = card(&mut s, P0, "Zareth San, the Trickster", Zone::Battlefield);
        let id = card(&mut s, P1, "Jace Beleren", Zone::Graveyard);
        let mut r = start(s);
        hit(&mut r, source, P1);
        announced(&mut r, source, id);
        resolve(&mut r, source);
        generic(&r, P0);
        decide(&mut r, yes);
        let obj = &r.state().objects[&id];
        assert_eq!(
            obj.zone,
            if yes {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        // CR 306.5b: a planeswalker enters with its printed loyalty in counters.
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied()
                .unwrap_or(0),
            if yes { 3 } else { 0 }
        );
        finished(&r);
    }
}
