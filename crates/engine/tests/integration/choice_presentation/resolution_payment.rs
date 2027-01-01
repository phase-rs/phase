//! The offer, its private projection and the actual result are separate observations.
use super::repeatable::transport::boards;
use super::*;
use boards::{pass, resolve_trigger, Board};
use engine::ai_support::{flat_priority_actions, legal_actions_full};
use engine::game::object_reads::Reader;
use engine::types::ability::{AbilityCondition, QuantityExpr, ResolvedAbility, TriggerDefinition};
use engine::types::game_state::{ManaAmountComposition, ManaChoice, PayableResource};
use engine::types::mana::parse_mtgjson_mana_cost as price;
use engine::types::resolution::OptionalEffectFrame;
use engine::types::triggers::TriggerMode;

const DAWN: &str = "Dawn of Hope";
const VAULT: &str = "Mana Vault";
const TITHE: &str = "Smothering Tithe";
const INITIATE: &str = "Apothecary Initiate";
const BRIGID: &str = "Brigid, Clachan's Heart";
const DOUN: &str = "Brigid, Doun's Mind";
const ASHLING: &str = "Ashling, Rekindled";
const WELL: &str = "Well of Lost Dreams";
const P2: PlayerId = PlayerId(2);
fn board(name: &str, p: PlayerId, n: u8, funds: usize) -> Board {
    boards::board(shared_card_db().unwrap(), name, p, n, funds)
}
fn frame(r: &GameRunner) -> &OptionalEffectFrame {
    r.state().active_optional_effect_frame().unwrap()
}
fn tapped(r: &GameRunner, ids: &[ObjectId]) -> usize {
    ids.iter().filter(|id| r.state().objects[id].tapped).count()
}
fn treasures(r: &GameRunner, owner: PlayerId) -> Vec<ObjectId> {
    r.state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let o = &r.state().objects[id];
            if o.name != "Treasure Token" {
                return false;
            }
            assert_eq!((o.controller, o.owner), (owner, owner));
            assert!(
                o.is_token
                    && !o.tapped
                    && o.effective_colors().is_empty()
                    && o.abilities
                        .iter()
                        .any(engine::types::ability::is_mana_ability)
            );
            assert!(o
                .card_types
                .core_types
                .contains(&engine::types::card_type::CoreType::Artifact));
            true
        })
        .collect()
}
fn on_accept(instruction: Value) -> Value {
    json!({"answer":{"type":"Accept"},"instruction":instruction})
}
fn draw() -> Value {
    on_accept(json!({"type":"Draw","player":{"type":"You"},"count":1}))
}
fn gain(amount: i32) -> Value {
    on_accept(json!({"type":"GainLife","player":{"type":"You"},"amount":amount}))
}
fn treasure(player: Value) -> Value {
    json!({"answer":{"type":"Decline"},"instruction":{"type":"CreateToken","player":player,"count":1,"kind":"Treasure"}})
}
fn other(p: PlayerId) -> Value {
    json!({"type":"Player","id":p})
}
fn payment(
    r: &GameRunner,
    viewer: PlayerId,
    p: PlayerId,
    source: ObjectId,
    cost: &str,
    expected: Value,
) -> Value {
    let state = r.state();
    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        description: Some(text),
        may_trigger_key,
        ..
    } = &state.waiting_for
    else {
        panic!("{:?}", state.waiting_for)
    };
    assert_eq!((*player, *source_id), (p, source));
    assert!(frame(r).prompt_owner.is_frame());
    assert_eq!(frame(r).ability.source_id, source);
    if !expected.is_null() {
        let child = frame(r).ability.sub_ability.as_deref().unwrap();
        assert_eq!(child.source_id, source);
        assert_eq!(
            child.sub_link,
            engine::types::ability::SubAbilityLink::SequentialSibling
        );
        assert!(!child.optional);
        let gate = child.condition.as_ref().unwrap();
        match expected["answer"]["type"].as_str() {
            Some("Accept") => assert!(gate.is_optional_effect_performed()),
            Some("Decline") => assert!(gate.is_not_optional_effect_performed()),
            _ => panic!("missing expected answer"),
        }
        assert!(child.sub_ability.is_none());
        assert!(matches!(
            (&child.effect, expected["instruction"]["type"].as_str()),
            (Effect::Draw { .. }, Some("Draw"))
                | (Effect::GainLife { .. }, Some("GainLife"))
                | (Effect::SetTapState { .. }, Some("UntapSource"))
                | (Effect::Transform { .. }, Some("TransformSource"))
                | (Effect::Token { .. }, Some("CreateToken"))
        ));
    }
    assert!(frame(r).trigger_event.is_some() && !text.trim().is_empty());
    let before = checkpoint(state);
    let v = choice(r, viewer);
    assert_eq!(v, choice(r, viewer));
    assert_eq!(before, checkpoint(state));
    let payer = if viewer == p {
        json!({"type":"You"})
    } else {
        json!({"type":"Player","id":p})
    };
    if expected.is_null() {
        assert_eq!(
            v["question"].get("consequence"),
            Some(&Value::Null),
            "expected price only"
        );
    }
    assert_eq!(
        v["question"],
        json!({"type":"PayResolutionMana","cost":price(cost),"description":text,"payer":payer,"consequence":expected})
    );
    let question: engine::game::derived_views::ChoiceQuestion =
        serde_json::from_value(v["question"].clone()).unwrap();
    assert_eq!(json!(question), v["question"]);
    assert_eq!(v.get("default_answer"), Some(&Value::Null));
    steps(&v, None, None);
    assert_eq!(v["outcomes"],json!(["Accept","Decline"].map(|a|json!({
        "answer":{"type":a},"tone":"neutral","label":{"type":"ResolutionPayment","answer":{"type":a}},
        "remembered_label":may_trigger_key.as_ref().map(|_|json!({"type":format!("Always{a}")}))
    }))));
    let mut plain = state.clone();
    plain
        .active_optional_effect_frame_mut()
        .unwrap()
        .ability
        .optional = false;
    let legacy = wire(&plain, Some(viewer))["derived"]["choice_presentation"].clone();
    assert_eq!(legacy["source"], v["source"]);
    assert_eq!(legacy["trigger_events"], v["trigger_events"]);
    assert_eq!(
        legacy["question"],
        json!({"type":"Generic","description":text})
    );
    v
}
fn replay(r: &mut GameRunner, p: PlayerId, accept: bool) {
    let mut saved = restore(checkpoint(r.state()));
    assert_eq!(choice(r, p), choice(&saved, p));
    assert_eq!(frame(r).trigger_event, frame(&saved).trigger_event);
    assert_eq!(
        legal_actions_full(r.state()),
        legal_actions_full(saved.state())
    );
    let start = trace_len(r);
    for run in [&mut *r, &mut saved] {
        decide(run, accept);
        finish_draw(run);
    }
    compare_replay(r, &saved, start);
}

fn trace_len(r: &GameRunner) -> usize {
    engine::game::play_trace_view(r.state()).map_or(0, |trace| trace.entries.len())
}

fn compare_replay(r: &GameRunner, saved: &GameRunner, start: usize) {
    // The trace is live only. Compare the suffix after the checkpoint, ignoring
    // local node indices that refer to plays made before the save.
    let suffix = |run: &GameRunner, skip| {
        use engine::game::EntryKind;
        let mut entries = engine::game::play_trace_view(run.state())
            .unwrap()
            .entries
            .split_off(skip);
        assert!(!entries.is_empty());
        let mut nodes = std::collections::HashMap::new();
        let mut normalize = |node: &mut usize| {
            let next = nodes.len();
            *node = *nodes.entry(*node).or_insert(next);
        };
        for entry in &mut entries {
            match &mut entry.kind {
                EntryKind::Answer { asked_by, .. } | EntryKind::Remembered { asked_by } => {
                    asked_by.iter_mut().for_each(&mut normalize);
                }
                EntryKind::Play { node, .. } | EntryKind::Resolution { node } => normalize(node),
            }
        }
        entries
    };
    assert_eq!(suffix(r, start), suffix(saved, 0));
    // Restoring records a settlement boundary at the pause. Compare all
    // journal entries and payments independently of those boundary offsets.
    let projection = |state: &GameState| {
        let mut value = rules_projection(state).unwrap();
        value["resolved_rules_journal"]
            .as_object_mut()
            .unwrap()
            .remove("settles");
        value
    };
    assert_eq!(projection(r.state()), projection(saved.state()));
}
#[test]
fn dawn_and_tithe_draw_spend_and_failed_acceptance() {
    for (name, p, n) in [
        (DAWN, P0, 2),
        (TITHE, P0, 2),
        (TITHE, P1, 2),
        (TITHE, P1, 3),
        (TITHE, P2, 3),
    ] {
        for (spare, accept, late) in [
            (0, false, false),
            (2, true, false),
            (2, false, false),
            (2, true, true),
            (4, true, false),
        ] {
            let Board {
                mut r,
                source,
                lands,
                library,
            } = board(name, p, n, spare);
            let owner = if name == TITHE && p == P0 { P1 } else { P0 };
            let base = if name == DAWN { 2 } else { 1 };
            assert_eq!(tapped(&r, &lands), base);
            assert!(r.state().players[p.0 as usize].hand.contains(&library[0]));
            assert_eq!(r.state().library_of(p)[0], library[1]);
            assert_eq!(r.life(p), if name == DAWN { 23 } else { 20 });
            if spare > 0 {
                let v = payment(
                    &r,
                    p,
                    p,
                    source,
                    "{2}",
                    if name == DAWN {
                        draw()
                    } else {
                        treasure(other(owner))
                    },
                );
                assert!(v.get("interaction_id").is_none());
                assert!(r.state().stack.is_empty());
                assert!(treasures(&r, owner).is_empty());
                if name == DAWN {
                    assert!(matches!(
                        frame(&r).trigger_event,
                        Some(GameEvent::LifeChanged {
                            player_id: P0,
                            amount: 3,
                            ..
                        })
                    ));
                } else {
                    assert!(
                        matches!(frame(&r).trigger_event,Some(GameEvent::CardDrawn{player_id,..}|GameEvent::CardsDrawn{player_id,..}) if player_id==p)
                    );
                    assert_eq!(v["question"]["description"],"Whenever an opponent draws a card, that player may pay {2}. If the player doesn't, you create a Treasure token.");
                }
                if late {
                    let old = frame(&r).clone();
                    for id in &lands {
                        r.state_mut().objects.get_mut(id).unwrap().tapped = true;
                    }
                    assert_eq!(frame(&r), &old);
                    assert_eq!(tapped(&r, &lands), lands.len());
                    decide(&mut r, true);
                } else {
                    replay(&mut r, p, accept);
                }
            }
            finish_draw(&mut r);
            let paid = accept && !late;
            assert_eq!(
                r.state().players[p.0 as usize].hand.contains(&library[1]),
                name == DAWN && paid
            );
            assert_eq!(tapped(&r, &lands), base + if paid || late { 2 } else { 0 });
            assert_eq!(r.state().players[p.0 as usize].mana_pool.total(), 0);
            assert_eq!(
                treasures(&r, owner).len(),
                usize::from(name == TITHE && !paid)
            );
            assert_eq!(
                r.state().players[p.0 as usize].hand.len(),
                1 + usize::from(name == DAWN && paid)
            );
            assert_eq!(
                r.state().library_of(p)[0],
                library[if name == DAWN && paid { 2 } else { 1 }]
            );
            for other in r.state().players.iter().filter(|seat| seat.id != p) {
                assert!(other.hand.is_empty());
                assert!(!r
                    .state()
                    .objects
                    .values()
                    .any(|o| o.controller == other.id && o.tapped));
            }
        }
    }
}

#[test]
fn upkeep_and_end_step_payments() {
    for (name, cost, word) in [
        (VAULT, "{4}", "untap"),
        ("Eye of Vecna", "{2}", "lose 2 life"),
        ("Markov Purifier", "{2}", "gained life"),
        ("Rohgahh of Kher Keep", "{R}{R}{R}", "pay"),
    ] {
        for pay in [false, true] {
            let funds = match name {
                VAULT => 4,
                "Rohgahh of Kher Keep" => 3,
                _ => 2,
            };
            let Board {
                mut r,
                source,
                lands,
                library,
            } = board(name, P0, 2, funds);
            let v = payment(
                &r,
                P0,
                P0,
                source,
                cost,
                match name {
                    VAULT => on_accept(json!({"type":"UntapSource"})),
                    "Markov Purifier" => draw(),
                    _ => Value::Null,
                },
            );
            assert!(v["question"]["description"]
                .as_str()
                .unwrap()
                .contains(word));
            let base = usize::from(name == "Markov Purifier");
            assert_eq!(tapped(&r, &lands), 2 * base);
            let phase = if base == 1 { Phase::End } else { Phase::Upkeep };
            assert_eq!(r.state().phase, phase);
            // Rohgahh's decline gives it to an opponent, which isn't supported yet.
            if name == "Rohgahh of Kher Keep" && !pay {
                continue;
            }
            if name == VAULT {
                assert!(r.state().objects[&source].tapped);
            }
            let life = r.life(P0);
            replay(&mut r, P0, pay);
            assert_eq!(r.state().phase, phase);
            assert_eq!(tapped(&r, &lands), base * 2 + if pay { funds } else { 0 });
            assert_eq!(
                r.life(P0),
                life - if name == "Eye of Vecna" && pay { 2 } else { 0 }
            );
            if name == VAULT {
                assert_eq!(r.state().objects[&source].tapped, !pay);
            }
            assert_eq!(
                r.state().library_of(P0)[0],
                library
                    [base + usize::from(pay && matches!(name, "Eye of Vecna" | "Markov Purifier"))]
            );
        }
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain);
    card(&mut s, P0, "Markov Purifier", Zone::Battlefield);
    let lands = [(); 2].map(|_| card(&mut s, P0, "Plains", Zone::Battlefield));
    let mut r = build(s);
    r.advance_to_end_step();
    assert_eq!(r.state().phase, Phase::End);
    assert_eq!(tapped(&r, &lands), 0);
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().active_optional_effect_frame().is_none());
}

fn theory(name: &str, owner: PlayerId) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island"]);
    cast_memnite(s, name, owner)
}

fn cast_memnite(
    mut s: GameScenario,
    name: &str,
    owner: PlayerId,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let source = card(&mut s, owner, name, Zone::Battlefield);
    let spell = card(&mut s, P0, "Memnite", Zone::Hand);
    let lands = (0..if name == "Unifying Theory" { 2 } else { 1 })
        .map(|_| card(&mut s, P0, "Plains", Zone::Battlefield))
        .collect();
    let mut r = build(s);
    r.cast(spell).commit();
    assert!(r.state().stack.iter().any(|entry| entry.source_id == spell));
    resolve_trigger(&mut r, source);
    (r, source, spell, lands)
}

#[test]
fn compound_draws_keep_the_price() {
    let (depot, source, _, _) = theory("Customs Depot", P0);
    payment(&depot, P0, P0, source, "{1}", Value::Null);
    let Board { r, source, .. } = board("Oloro, Ageless Ascetic", P0, 2, 1);
    payment(&r, P0, P0, source, "{1}", Value::Null);
}

// CR 707.2 + CR 707.10f + CR 708.2: the copy enters as a nameless token.
#[test]
fn nameless_spell_copy_keeps_its_arrival_in_the_payment_offer() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ambusher = card(&mut s, P0, "Culvert Ambusher", Zone::Hand);
    let double = card(&mut s, P1, "See Double", Zone::Hand);
    let mentor = card(&mut s, P1, "Mentor of the Meek", Zone::Battlefield);
    card(&mut s, P1, "Plains", Zone::Battlefield);
    card(&mut s, P1, "Island", Zone::Library);
    mana(&mut s, ManaType::Green, 3);
    s.with_mana_pool(
        P1,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut r = build(s);
    r.act(GameAction::PlayFaceDown {
        object_id: ambusher,
        card_id: r.state().objects[&ambusher].card_id,
    })
    .unwrap();
    pass(&mut r);
    r.cast(double).modes(&[0]).target_object(ambusher).commit();
    pass(&mut r);
    pass(&mut r);
    let copy = r.state().stack.back().unwrap().id;
    assert_ne!(copy, ambusher);
    resolve_trigger(&mut r, mentor);
    let token = &r.state().objects[&copy];
    assert_eq!(token.zone, Zone::Battlefield);
    assert!(token.is_token && !token.face_down && token.name.is_empty());
    let view = payment(&r, P1, P1, mentor, "{1}", draw());
    assert_eq!(
        view["trigger_events"],
        json!([{
            "event": arrival(json!({"type":"Unknown"})),
            "object_id":copy, "player":P1
        }])
    );
    decide(&mut r, false);
    assert!(r.state().active_optional_effect_frame().is_none());
    assert_eq!(r.state().stack.back().unwrap().id, ambusher);
}

#[test]
fn entry_and_triggering_caster() {
    for (name, owner) in [
        ("Mentor of the Meek", P0),
        ("Unifying Theory", P0),
        ("Unifying Theory", P1),
    ] {
        for pay in [false, true] {
            let (mut r, source, spell, lands) = theory(name, owner);
            let v = payment(
                &r,
                P0,
                P0,
                source,
                if lands.len() == 1 { "{1}" } else { "{2}" },
                draw(),
            );
            if lands.len() == 1 {
                assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
            } else {
                assert_eq!(r.state().stack.back().unwrap().source_id, spell);
                let cast = |player: PlayerId| {
                    json!({
                        "event":{"type":"SpellCast","data":{"spell":"Memnite"}},
                        "object_id":spell,"player":player
                    })
                };
                assert_eq!(v["trigger_events"], json!([cast(P0)]));
                let mut changed = r.state().clone();
                let f = changed.active_optional_effect_frame_mut().unwrap();
                let event = f.trigger_event.clone().unwrap();
                let mut second = event.clone();
                let GameEvent::SpellCast { controller, .. } = &mut second else {
                    panic!("expected cast");
                };
                *controller = P1;
                f.trigger_events = vec![event, second.clone()];
                let mut ambient = r.state().clone();
                ambient.current_trigger_event = Some(second);
                assert_eq!(
                    choice(&GameRunner::from_state(ambient), P0)["question"],
                    v["question"]
                );
                let mut inherited = r.state().clone();
                child(&mut inherited).targets.push(TargetRef::Player(P1));
                assert_eq!(
                    choice(&GameRunner::from_state(inherited), P0)["question"],
                    v["question"]
                );
                let both = wire(&changed, Some(P0));
                assert_eq!(
                    both["derived"]["choice_presentation"]["question"],
                    v["question"]
                );
                let events = &both["derived"]["choice_presentation"]["trigger_events"];
                assert_eq!(events.as_array().unwrap().len(), 2);
                assert_eq!(events[0], v["trigger_events"][0]);
                assert_eq!(events[1]["player"], json!(P1));
                assert_eq!(events[1], cast(P1));
                // P1's draw disappears. P0's survives filtering but has no display.
                for (player_id, visible_count) in [(P1, 1), (P0, 2)] {
                    let f = changed.active_optional_effect_frame_mut().unwrap();
                    f.trigger_events[1] = GameEvent::CardDrawn {
                        player_id,
                        object_id: r.state().library_of(P0)[0],
                        nth_in_turn: 1,
                        nth_in_step: 1,
                    };
                    let batch = &changed
                        .active_optional_effect_frame()
                        .unwrap()
                        .trigger_events;
                    let visible =
                        engine::game::visibility::filter_events_for_viewer(batch, &changed, P0);
                    assert_eq!(visible.len(), visible_count);
                    assert_eq!(
                        wire(&changed, Some(P0))["derived"]["choice_presentation"]
                            ["trigger_events"],
                        json!([])
                    );
                }
            }
            let top = r.state().library_of(P0)[0];
            assert_eq!(tapped(&r, &lands), 0);
            decide(&mut r, pay);
            assert_eq!(r.state().players[0].hand.contains(&top), pay);
            assert_eq!(tapped(&r, &lands), if pay { lands.len() } else { 0 });
            assert!(r.state().players[1].hand.is_empty());
            finish_draw(&mut r);
            assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
        }
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mentor = card(&mut s, P0, "Mentor of the Meek", Zone::Hand);
    mana(&mut s, ManaType::White, 4);
    let mut r = build(s);
    r.cast(mentor).resolve();
    finish_draw(&mut r);
    assert_eq!(r.state().objects[&mentor].zone, Zone::Battlefield);
}

fn life_offer(name: &str, spell: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    life_offer_with(name, spell, None)
}

fn life_offer_with(
    name: &str,
    spell: &str,
    extra: Option<(PlayerId, &str)>,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = card(&mut s, P0, name, Zone::Battlefield);
    let land = card(&mut s, P0, "Plains", Zone::Battlefield);
    if let Some((player, permanent)) = extra {
        card(&mut s, player, permanent, Zone::Battlefield);
    }
    let caster = if name == INITIATE { P1 } else { P0 };
    let id = card(&mut s, caster, spell, Zone::Hand);
    if spell == "Revitalize" || spell == "Reach Through Mists" {
        if spell == "Revitalize" {
            for _ in 0..2 {
                card(&mut s, caster, "Plains", Zone::Battlefield);
            }
        } else {
            card(&mut s, caster, "Island", Zone::Battlefield);
        }
        s.with_library_top(caster, &["Forest"]);
    }
    let mut r = build(s);
    if caster == P1 {
        pass(&mut r);
    }
    r.cast(id).commit();
    if name != INITIATE || spell == "Revitalize" {
        resolve_trigger(&mut r, source);
    }
    (r, source, id, land)
}

#[test]
fn life_before_spell_resolution() {
    for (name, spell, amount) in [(INITIATE, "Revitalize", 1), ("Lifesmith", "Memnite", 3)] {
        let (r, source, id, land) = life_offer(name, spell);
        payment(&r, P0, P0, source, "{1}", gain(amount));
        assert_eq!(r.life(P0), 20);
        assert!(!r.state().objects[&land].tapped);
        for pay in [false, true] {
            let mut run = restore(checkpoint(r.state()));
            decide(&mut run, pay);
            assert_eq!(run.state().stack.back().unwrap().source_id, id);
            assert_eq!(run.state().objects[&land].tapped, pay);
            assert_eq!(run.life(P0), 20 + if pay { amount } else { 0 });
            assert_eq!(run.life(P1), 20);
        }
    }
    let (mut r, _, id, _) = life_offer(INITIATE, "Reach Through Mists");
    finish_draw(&mut r);
    assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    assert_eq!(r.life(P0), 20);
}

fn first_main(
    name: &str,
    owner: PlayerId,
    before_copy: Option<fn(&mut GameRunner, ObjectId)>,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::Draw)
        .with_library_top(P0, &["Forest", "Plains"]);
    let source = card(
        &mut s,
        owner,
        if name == DOUN { BRIGID } else { name },
        Zone::Battlefield,
    );
    let land = card(
        &mut s,
        owner,
        match name {
            DOUN => "Plains",
            ASHLING => "Island",
            _ => "Forest",
        },
        Zone::Battlefield,
    );
    if name == DOUN {
        card(&mut s, owner, "Forest", Zone::Battlefield);
        s.with_library_top(P1, &["Forest", "Plains"]);
    }
    let resonator = before_copy.map(|setup| {
        for _ in 0..3 {
            card(&mut s, owner, "Forest", Zone::Battlefield);
        }
        (
            card(&mut s, owner, "Strionic Resonator", Zone::Battlefield),
            setup,
        )
    });
    let mut r = build(s);
    let names = r
        .state()
        .objects
        .values()
        .flat_map(|o| {
            std::iter::once(o.name.clone()).chain(o.back_face.iter().map(|face| face.name.clone()))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let reverse = if name == ASHLING {
        "Ashling, Rimebound"
    } else {
        DOUN
    };
    let db = shared_card_db().unwrap();
    let subset =
        engine::database::card_db::CardDatabase::from_json_str(&db.export_subset_json(&names))
            .unwrap();
    assert!(subset.get_face_by_name(reverse).is_some());
    engine::game::install_card_db(r.state_mut(), std::sync::Arc::new(subset));
    if name == DOUN {
        let state = r.state_mut();
        state.active_player = owner;
        state.priority_player = owner;
        state.waiting_for = WaitingFor::Priority { player: owner };
        r.advance_to_phase(Phase::PreCombatMain);
        resolve_trigger(&mut r, source);
        payment(
            &r,
            owner,
            owner,
            source,
            "{G}",
            on_accept(json!({"type":"TransformSource"})),
        );
        decide(&mut r, true);
        finish_draw(&mut r);
        let turn = r.state().turn_number;
        // Pass out of the current main phase without re-entering it and
        // firing the reverse face's trigger in the same turn.
        for _ in 0..80 {
            if r.state().turn_number > turn
                && r.state().active_player == P0
                && r.state().phase == Phase::PreCombatMain
            {
                break;
            }
            if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
                r.declare_attackers(&[]).unwrap();
            } else {
                pass(&mut r);
            }
        }
        assert!(r.state().turn_number > turn);
        assert_eq!(r.state().active_player, P0);
        assert_eq!(r.state().phase, Phase::PreCombatMain);
    } else {
        r.advance_to_phase(Phase::PreCombatMain);
    }
    assert_eq!(r.state().objects[&source].name, name);
    if let Some((id, setup)) = resonator {
        let original = r.state().stack.back().unwrap().id;
        setup(&mut r, source);
        r.act(GameAction::ActivateAbility {
            source_id: id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        r.pass_both_players();
        assert_eq!(r.state().stack.len(), 2);
        assert_ne!(r.state().stack.back().unwrap().id, original);
    }
    if owner == P0 {
        resolve_trigger(&mut r, source);
    }
    (r, source, land)
}

#[test]
fn first_main_transformations() {
    for (name, cost, reverse) in [
        (BRIGID, "{G}", DOUN),
        (DOUN, "{W}", BRIGID),
        (ASHLING, "{U}", "Ashling, Rimebound"),
    ] {
        let (r, source, land) = first_main(name, P0, None);
        payment(
            &r,
            P0,
            P0,
            source,
            cost,
            on_accept(json!({"type":"TransformSource"})),
        );
        let before = &r.state().objects[&source];
        for pay in [false, true] {
            let mut run = GameRunner::from_state(r.state().clone());
            decide(&mut run, pay);
            let after = &run.state().objects[&source];
            assert_eq!(after.name, if pay { reverse } else { name });
            assert_eq!(after.transformed, before.transformed ^ pay);
            assert_eq!(after.incarnation, before.incarnation);
            assert_eq!(
                after.transformation_count,
                before.transformation_count + if pay { 1 } else { 0 }
            );
            assert_eq!(run.state().objects[&land].tapped, pay);
            let kithkin = pay && name == DOUN;
            if pay && name == ASHLING {
                // The reverse face has its own mana trigger and color decision.
                assert_eq!(run.state().stack.back().unwrap().source_id, source);
                assert!(run.state().active_optional_effect_frame().is_none());
                continue;
            }
            assert_eq!(run.state().stack.len(), usize::from(kithkin));
            if kithkin {
                assert_eq!(run.state().stack.back().unwrap().source_id, source);
            }
            finish_draw(&mut run);
            assert_eq!(
                run.state()
                    .objects
                    .values()
                    .filter(|o| o.is_token && o.name == "Kithkin Token")
                    .count(),
                usize::from(kithkin)
            );
        }
        let (opponent, _, _) = first_main(name, P1, None);
        assert!(opponent.state().stack.is_empty());
        assert!(matches!(
            opponent.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn copied_transform_payment() {
    let (mut r, source, _) = first_main(BRIGID, P0, Some(|_, _| {}));
    // CR 707.10 + CR 701.27g: both payments are independent, but the
    // original cannot transform the permanent again after the copy does.
    let forests: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| r.state().objects[id].name == "Forest")
        .collect();
    assert_eq!(forests.len(), 4);
    assert_eq!(tapped(&r, &forests), 2);
    let generation = r.state().objects[&source].transformation_count;
    for (expected, spent) in [
        (on_accept(json!({"type":"TransformSource"})), 3),
        (Value::Null, 4),
    ] {
        if spent == 4 {
            resolve_trigger(&mut r, source);
        }
        assert_eq!(
            frame(&r)
                .ability
                .sub_ability
                .as_deref()
                .unwrap()
                .context
                .source_transformation_count,
            Some(generation)
        );
        payment(&r, P0, P0, source, "{G}", expected);
        decide(&mut r, true);
        assert_eq!(tapped(&r, &forests), spent);
        assert_eq!(
            r.state().objects[&source].transformation_count,
            generation + 1
        );
        assert_eq!(r.state().objects[&source].name, DOUN);
    }
    finish_draw(&mut r);
}

#[test]
fn copied_transform_same_face_generation_guard() {
    // Projection control for CR 701.27g. Change only the generation so a
    // copied stack stamp cannot pass by matching the face or object ID.
    let (mut r, source, _) = first_main(
        BRIGID,
        P0,
        Some(|r, source| {
            r.state_mut()
                .objects
                .get_mut(&source)
                .unwrap()
                .transformation_count += 2;
        }),
    );
    assert_eq!(
        frame(&r)
            .ability
            .sub_ability
            .as_deref()
            .unwrap()
            .context
            .source_transformation_count,
        Some(r.state().objects[&source].transformation_count)
    );
    payment(
        &r,
        P0,
        P0,
        source,
        "{G}",
        on_accept(json!({"type":"TransformSource"})),
    );
    decide(&mut r, false);
    resolve_trigger(&mut r, source);
    assert_eq!(r.state().objects[&source].name, BRIGID);
    payment(&r, P0, P0, source, "{G}", Value::Null);
    decide(&mut r, false);
    finish_draw(&mut r);
}

fn definition(a: &mut ResolvedAbility) -> &mut TriggerDefinition {
    let occurrence = &a.trigger_definition_ref.as_ref().unwrap().occurrence;
    &mut a
        .trigger_source
        .as_mut()
        .unwrap()
        .trigger_entries
        .iter_mut()
        .find(|e| e.occurrence == *occurrence)
        .unwrap()
        .definition
}
fn printed(name: &str) -> engine::types::ability::AbilityDefinition {
    *shared_card_db()
        .unwrap()
        .get_face_by_name(name)
        .unwrap()
        .triggers[0]
        .execute
        .clone()
        .unwrap()
}
#[track_caller]
fn reject(r: &GameRunner, p: PlayerId, edit: impl FnOnce(&mut OptionalEffectFrame)) {
    let mut state = r.state().clone();
    let baseline = choice(r, p);
    assert_eq!(baseline["question"]["type"], "PayResolutionMana");
    assert!(baseline["question"]["consequence"].is_object());
    let f = state.active_optional_effect_frame_mut().unwrap();
    edit(f);
    assert_ne!(f, frame(r));
    let changed = f.clone();
    for _ in 0..2 {
        let view = wire(&state, Some(p));
        let v = &view["derived"]["choice_presentation"];
        assert_eq!(v["question"]["type"], "Generic");
        assert!(v["question"].get("consequence").is_none());
        assert_eq!(
            v["question"]["description"],
            baseline["question"]["description"]
        );
        assert_eq!(v["outcomes"][0]["label"]["type"], "Accept");
        assert_eq!(v["outcomes"][1]["label"]["type"], "Decline");
        assert_eq!(state.active_optional_effect_frame(), Some(&changed));
    }
    *state.active_optional_effect_frame_mut().unwrap() = frame(r).clone();
    assert_eq!(
        wire(&state, Some(p))["derived"]["choice_presentation"],
        baseline
    );
}
fn child(state: &mut GameState) -> &mut ResolvedAbility {
    state
        .active_optional_effect_frame_mut()
        .unwrap()
        .ability
        .sub_ability
        .as_deref_mut()
        .unwrap()
}

#[track_caller]
fn price_only(r: &GameRunner, edit: impl FnOnce(&mut GameState)) {
    let WaitingFor::OptionalEffectChoice { player, .. } = r.state().waiting_for else {
        panic!()
    };
    let before = choice(r, player);
    assert!(before["question"]["consequence"].is_object());
    let mut state = r.state().clone();
    edit(&mut state);
    assert!(state
        .active_optional_effect_frame()
        .unwrap()
        .prompt_owner
        .is_frame());
    assert_eq!(state.waiting_for, r.state().waiting_for);
    let changed = choice(&GameRunner::from_state(state), player);
    let mut expected = before["question"].clone();
    expected["consequence"] = Value::Null;
    assert_eq!(
        changed["question"].get("consequence"),
        Some(&Value::Null),
        "expected price only"
    );
    assert_eq!(changed["question"], expected);
    assert_eq!(choice(r, player), before);
}

#[test]
fn terminal_payment_child() {
    // Dawn of Hope is the base for the frame and gate edits. Eye of Vecna
    // has a real tail. No printed card splices in a foreign source or frame.
    use engine::types::ability::{EffectOutcomeSignal, SubAbilityLink};
    use engine::types::game_state::PendingContinuation;
    let Board { r, .. } = board(DAWN, P0, 2, 2);
    let edits: &[fn(&mut ResolvedAbility)] = &[
        |a| a.sub_link = SubAbilityLink::ContinuationStep,
        |a| a.optional = true,
        |a| a.optional_player = Some(TargetFilter::Controller),
        |a| a.sub_ability = Some(Box::new(a.clone())),
        |a| a.controller = P1,
        |a| a.source_id = ObjectId(999),
        |a| {
            a.effect = Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 1 },
                target: None,
            }
        },
    ];
    price_only(&r, |s| {
        s.active_optional_effect_frame_mut()
            .unwrap()
            .ability
            .sub_ability = None
    });
    for edit in edits {
        price_only(&r, |s| edit(child(s)));
    }
    price_only(&r, |s| {
        let offer = s.take_active_optional_effect_frame().unwrap().unwrap();
        let pending = PendingContinuation::new(offer.ability.sub_ability.clone().unwrap(), s);
        s.park_ability_continuation(pending);
        s.push_optional_effect_frame(offer);
    });
    let performed = AbilityCondition::EffectOutcome {
        signal: EffectOutcomeSignal::OptionalEffectPerformed,
    };
    let negative = AbilityCondition::Not {
        condition: Box::new(performed.clone()),
    };
    for condition in [
        None,
        Some(negative.clone()),
        Some(AbilityCondition::Not {
            condition: Box::new(negative.clone()),
        }),
        Some(AbilityCondition::EffectOutcome {
            signal: EffectOutcomeSignal::CurrentScopeSucceeded,
        }),
        Some(AbilityCondition::WhenYouDo),
        Some(AbilityCondition::And {
            conditions: vec![performed.clone(), performed.clone()],
        }),
        Some(AbilityCondition::Or {
            conditions: vec![performed.clone(), performed.clone()],
        }),
    ] {
        price_only(&r, |s| child(s).condition = condition);
    }
    // Invert the printed gate on Apothecary Initiate, Mana Vault, Brigid
    // and Smothering Tithe independently.
    for run in [
        life_offer(INITIATE, "Revitalize").0,
        board(VAULT, P0, 2, 4).r,
        first_main(BRIGID, P0, None).0,
    ] {
        price_only(&run, |s| child(s).condition = Some(negative.clone()));
    }
    let tithe = board(TITHE, P0, 2, 2).r;
    price_only(&tithe, |s| child(s).condition = Some(performed));
}

#[test]
fn payment_operands() {
    // Nearest offers by row are Dawn of Hope, Unifying Theory, Apothecary
    // Initiate and Smothering Tithe. No printed offer has a negative count.
    use engine::types::ability::{PlayerScope, QuantityRef};
    for (r, wrong) in [
        (board(DAWN, P0, 2, 2).r, TargetFilter::TriggeringPlayer),
        (theory("Unifying Theory", P0).0, TargetFilter::Controller),
        (
            life_offer(INITIATE, "Revitalize").0,
            TargetFilter::TriggeringPlayer,
        ),
        (board(TITHE, P0, 2, 2).r, TargetFilter::TriggeringPlayer),
    ] {
        for filter in [
            wrong,
            TargetFilter::ParentTarget,
            TargetFilter::ScopedPlayer,
            TargetFilter::SpecificPlayer { id: P0 },
            TargetFilter::Opponent,
        ] {
            price_only(&r, |s| match &mut child(s).effect {
                Effect::Draw { target, .. }
                | Effect::GainLife { player: target, .. }
                | Effect::Token { owner: target, .. } => *target = filter,
                _ => panic!(),
            });
        }
        let set = |s: &mut GameState, q| match &mut child(s).effect {
            Effect::Draw { count, .. }
            | Effect::GainLife { amount: count, .. }
            | Effect::Token { count, .. } => *count = q,
            _ => panic!(),
        };
        for q in [
            QuantityExpr::Fixed { value: 0 },
            QuantityExpr::Fixed { value: -1 },
            QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
            QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::Controller,
                },
            },
        ] {
            price_only(&r, |s| set(s, q));
        }
        for value in [2, i32::MAX] {
            let mut state = r.state().clone();
            set(&mut state, QuantityExpr::Fixed { value });
            let key = match &child(&mut state).effect {
                // CR 121.4: no library holds this many cards, so the draw is
                // not named. No printed offer outdraws the library by its own
                // count; `last_library_card_is_not_promised` plays the real
                // empty library.
                Effect::Draw { .. } if value == i32::MAX => {
                    price_only(&r, |s| set(s, QuantityExpr::Fixed { value }));
                    continue;
                }
                Effect::GainLife { .. } => "amount",
                _ => "count",
            };
            assert_eq!(
                choice(&GameRunner::from_state(state), P0)["question"]["consequence"]
                    ["instruction"][key],
                value
            );
        }
    }
}

#[test]
fn plain_treasure_only() {
    // Smothering Tithe supplies the plain Treasure. No printed Tithe offer
    // independently varies these attributes or adds a second member.
    use engine::types::ability::{
        NamedDefenderScope, PlayerFilter, PtValue, TokenAttackDestination, TokenCreationMember,
    };
    use engine::types::card_type::Supertype;
    use engine::types::counter::CounterType;
    use engine::types::keywords::Keyword;
    use engine::types::mana::ManaColor;
    let Board { r, .. } = board(TITHE, P0, 2, 2);
    macro_rules! change {
        ($field:ident, $edit:expr) => {
            price_only(&r, |s| {
                let Effect::Token { $field, .. } = &mut child(s).effect else {
                    panic!()
                };
                $edit;
            });
        };
    }
    change!(name, *name = "Gold".into());
    change!(types, types[0] = "Creature".into());
    change!(types, types[1] = "Gold".into());
    change!(types, types.push("Clue".into()));
    change!(types, *types = vec!["Creature".into()]);
    change!(power, *power = PtValue::Fixed(1));
    change!(toughness, *toughness = PtValue::Fixed(1));
    change!(colors, colors.push(ManaColor::Red));
    change!(keywords, keywords.push(Keyword::Flying));
    change!(tapped, *tapped = true);
    change!(attach_to, *attach_to = Some(TargetFilter::SelfRef));
    change!(enters_attacking, *enters_attacking = true);
    change!(
        attack_destination,
        *attack_destination = TokenAttackDestination::EachPlayer {
            filter: PlayerFilter::Opponent,
            scope: NamedDefenderScope::Player,
        }
    );
    change!(
        enters_blocking,
        *enters_blocking = Some(TargetFilter::ParentTarget)
    );
    change!(supertypes, supertypes.push(Supertype::Legendary));
    change!(
        static_abilities,
        static_abilities.push(StaticDefinition::new(StaticMode::Other(
            "CantTransform".into()
        )))
    );
    change!(
        enter_with_counters,
        enter_with_counters.push((CounterType::Stun, QuantityExpr::Fixed { value: 1 }))
    );
    let token = frame(&r)
        .ability
        .sub_ability
        .as_ref()
        .unwrap()
        .effect
        .clone();
    change!(
        additional_members,
        additional_members.push(TokenCreationMember::new(token).unwrap())
    );
}

#[test]
fn ordinary_firing_and_instruction() {
    use engine::types::resolution::{OptionalEffectPromptOwner, ParkedOpponentMayPoll};
    let Board { r, source, .. } = board(DAWN, P0, 2, 2);
    reject(&r, P0, |f| f.ability.source_id = ObjectId(999));
    reject(&r, P0, |f| {
        f.parked_poll = Some(Box::new(ParkedOpponentMayPoll {
            next: P1,
            remaining: vec![],
            decision_subject_id: None,
            source_id: source,
            source_display_name: Default::default(),
            description: None,
        }))
    });
    reject(&r, P0, |f| {
        f.prompt_owner = OptionalEffectPromptOwner::ManaAbility
    });
    reject(&r, P0, |f| {
        f.replacement_action = Some(engine::types::game_state::ReplacementActionScope {
            amount: Some(2),
            damage_offered: None,
        })
    });
    reject(&r, P0, |f| f.ability.optional = false);
    reject(&r, P0, |f| f.ability.trigger_source = None);
    reject(&r, P0, |f| f.trigger_event = None);
    reject(&r, P0, |f| f.ability.scoped_player = Some(P1));
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let beck = card(&mut s, P0, "Beck", Zone::Hand);
    let creature = card(&mut s, P0, "Memnite", Zone::Hand);
    mana(&mut s, ManaType::Green, 1);
    mana(&mut s, ManaType::Blue, 1);
    let mut delayed = build(s);
    delayed.cast(beck).resolve();
    delayed.cast(creature).commit();
    delayed.advance_until_stack_empty();
    let origin = frame(&delayed).ability.delayed_origin.clone().unwrap();
    price_only(&r, |s| child(s).delayed_origin = Some(origin.clone()));
    reject(&r, P0, |f| f.ability.delayed_origin = Some(origin));
}

#[test]
fn price_and_child() {
    let Board { r, .. } = board(DAWN, P0, 2, 2);
    let one = QuantityExpr::Fixed { value: 1 };
    let life = AbilityCost::PayLife {
        amount: one.clone(),
    };
    let mana = AbilityCost::Mana { cost: price("{2}") };
    // Isolate rejected operands on an otherwise eligible head. Ripples of Undeath
    // (mana and life), Reckless Detective (choice) and Well of Lost Dreams (X)
    // have separate real-play tests below with different continuations or waits.
    // Evermind has no mana cost. Pendrell Flux and Soul Tithe use unless
    // payments, and Dream Devourer reduces a foretell cost, outside this offer.
    for cost in [
        AbilityCost::Composite {
            costs: vec![mana.clone(), life.clone()],
        },
        AbilityCost::OneOf {
            costs: vec![mana, life],
        },
        AbilityCost::ManaDynamic {
            quantity: one,
            printed: None,
        },
    ]
    .into_iter()
    .chain(
        [
            price("{2}{X}"),
            ManaCost::NoCost,
            ManaCost::SelfManaCost,
            ManaCost::SelfManaValue,
            ManaCost::SelfManaCostReduced { reduction: 1 },
        ]
        .map(|cost| AbilityCost::Mana { cost }),
    ) {
        reject(&r, P0, |f| {
            if let Effect::PayCost { cost: c, .. } = &mut f.ability.effect {
                *c = cost
            }
        });
    }
    // Tranquil Frillback repeats a payment instead of scaling this head.
    reject(&r, P0, |f| {
        if let Effect::PayCost { scale, .. } = &mut f.ability.effect {
            *scale = Some(QuantityExpr::Fixed { value: 2 })
        }
    });
    // Intrepid Adversary exercises the unsupported continuation in play below.
    let (mentor, _, _, _) = theory("Mentor of the Meek", P0);
    reject(&mentor, P0, |f| {
        f.ability.sub_ability.as_mut().unwrap().effect =
            Effect::unimplemented("unsupported continuation", "")
    });
    // Mirrored Lotus offers {0} as it enters, outside ordinary trigger resolution.
    // Sparktongue Dragon and Blind Obedience exercise mixed and hybrid prices below.
    let mut state = r.state().clone();
    let Effect::PayCost { cost, .. } = &mut state
        .active_optional_effect_frame_mut()
        .unwrap()
        .ability
        .effect
    else {
        panic!("expected a payment");
    };
    *cost = AbilityCost::Mana { cost: price("{0}") };
    let view = wire(&state, Some(P0));
    assert_eq!(
        view["derived"]["choice_presentation"]["question"]["cost"],
        json!(price("{0}"))
    );
}

#[test]
fn arrogant_poet_life_payment_stays_generic() {
    for pay in [false, true] {
        let (mut r, poet, _, _) = attack("Arrogant Poet");
        assert_eq!(frame(&r).ability.source_id, poet);
        generic(&r, P0);
        decide(&mut r, pay);
        finish_draw(&mut r);
        assert_eq!(r.life(P0), if pay { 18 } else { 20 });
    }
}

#[test]
fn vile_redeemer_cast_offers_colorless_payment() {
    for pay in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let redeemer = card(&mut s, P0, "Vile Redeemer", Zone::Hand);
        let wastes = card(&mut s, P0, "Wastes", Zone::Battlefield);
        mana(&mut s, ManaType::Green, 3);
        let mut r = build(s);
        r.cast(redeemer).commit();
        resolve_trigger(&mut r, redeemer);
        payment(&r, P0, P0, redeemer, "{C}", Value::Null);
        assert_eq!(r.state().stack.back().unwrap().source_id, redeemer);
        assert!(!r.state().objects[&wastes].tapped);
        decide(&mut r, pay);
        finish_draw(&mut r);
        assert_eq!(r.state().objects[&wastes].tapped, pay);
        assert_eq!(r.state().objects[&redeemer].zone, Zone::Battlefield);
    }
}

#[test]
fn springheart_landfall_conditional_payment_stays_generic() {
    use engine::types::actions::AlternativeCastDecision;
    use engine::types::game_state::CastingVariant;

    for pay in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let nantuko = card(&mut s, P0, "Springheart Nantuko", Zone::Hand);
        let forest = card(&mut s, P0, "Forest", Zone::Hand);
        mana(&mut s, ManaType::Green, 4);
        let mut r = build(s);
        r.cast(nantuko)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Bestow)
            .target_object(bears)
            .resolve();
        assert_eq!(r.state().objects[&nantuko].attached_to, Some(bears.into()));
        assert_eq!(r.state().players[0].mana_pool.total(), 2);
        r.act(GameAction::PlayLand {
            object_id: forest,
            card_id: r.state().objects[&forest].card_id,
        })
        .unwrap();
        resolve_trigger(&mut r, nantuko);
        let head = &frame(&r).ability;
        assert_eq!(head.source_id, nantuko);
        assert_eq!(
            head.condition,
            Some(AbilityCondition::SourceAttachedToCreature)
        );
        assert_eq!(
            head.effect,
            Effect::PayCost {
                payer: TargetFilter::Controller,
                cost: AbilityCost::Mana {
                    cost: price("{1}{G}")
                },
                scale: None,
            }
        );
        generic(&r, P0);
        assert_eq!(choice(&r, P0)["question"]["description"], "Whenever a land you control enters, you may pay {1}{G} if ~ is attached to a creature you control. If you do, create a token that's a copy of that creature. If you didn't create a token this way, create a 1/1 green Insect creature token.");
        decide(&mut r, pay);
        finish_draw(&mut r);
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            if pay { 0 } else { 2 }
        );
        assert!(!r.state().objects[&forest].tapped);
        let tokens: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .map(|id| &r.state().objects[id])
            .filter(|o| o.is_token)
            .map(|o| (o.controller, o.name.as_str()))
            .collect();
        assert_eq!(
            tokens,
            [(P0, if pay { "Grizzly Bears" } else { "Insect Token" })]
        );
    }
}

#[test]
fn direct_execution() {
    use engine::types::ability::{
        ChosenGroupId, DetachedRemainder, InstructionResultDeclaration, InstructionResultRead,
        ModalChoice, OpponentMayScope, PlayerFilter, RepeatContinuation, ResolvedCoinBranches,
        ReturnResultId, TriggerConstraint, TriggerLimitSpend, UnlessPayModifier,
    };
    let Board { r, .. } = board(DAWN, P0, 2, 2);
    let changes: &[fn(&mut ResolvedAbility)] = &[
        |a| a.repeat_for = Some(QuantityExpr::Fixed { value: 2 }),
        |a| a.repeat_until = Some(RepeatContinuation::ControllerChoice),
        |a| a.player_scope = Some(PlayerFilter::Opponent),
        |a| a.optional_for = Some(OpponentMayScope::AnyPlayer),
        |a| {
            a.unless_pay = Some(UnlessPayModifier {
                cost: AbilityCost::Mana { cost: price("{1}") },
                payer: TargetFilter::Controller,
                kind: Default::default(),
            })
        },
        |a| a.else_ability = Some(Box::new(a.clone())),
        |a| {
            a.coin_branches = Some(Box::new(ResolvedCoinBranches {
                won: Some(a.clone()),
                lost: None,
            }))
        },
        |a| {
            a.modal = Some(ModalChoice {
                max_choices: 1,
                mode_count: 2,
                ..Default::default()
            })
        },
        |a| a.mode_abilities.push(printed(DAWN)),
        |a| a.selected_mode_labels.push("Draw".into()),
        |a| a.modal_instruction_ordinal = Some(0),
        |a| a.detached_remainder = DetachedRemainder::HoldsPublisher,
        |a| a.declares_chosen_group = Some(ChosenGroupId(1)),
        |a| a.reads_chosen_group = Some(ChosenGroupId(1)),
        |a| {
            a.declares_return_result = Some(InstructionResultDeclaration::Amount(ReturnResultId(1)))
        },
        |a| a.reads_return_result = Some((ReturnResultId(1), InstructionResultRead::Amount)),
        |a| {
            definition(a).constraint = Some(TriggerConstraint::OncePerTurn {
                spent_by: TriggerLimitSpend::IndicatedAction,
            })
        },
    ];
    for change in changes {
        reject(&r, P0, |f| change(&mut f.ability));
        price_only(&r, |s| change(child(s)));
    }
}

#[test]
fn source_instructions() {
    // Each edit starts from Mana Vault or Brigid, Clachan's Heart. No printed
    // card rewrites a suspended source stamp or its phase binding.
    use engine::game::game_object::{PhaseOutCause, PhaseStatus};
    use engine::game::zones::move_to_zone;
    use engine::types::ability::{EffectScope, TapStateChange};
    use engine::types::game_state::DayNight;
    use engine::types::keywords::Keyword;
    let vault = board(VAULT, P0, 2, 4);
    let (brigid, id, _) = first_main(BRIGID, P0, None);
    for (r, source) in [(&vault.r, vault.source), (&brigid, id)] {
        price_only(r, |s| match &mut child(s).effect {
            Effect::SetTapState { target, .. } | Effect::Transform { target, .. } => {
                *target = TargetFilter::ParentTarget
            }
            _ => panic!(),
        });
        price_only(r, |s| match &mut child(s).effect {
            Effect::SetTapState { scope, .. } | Effect::Transform { scope, .. } => {
                *scope = EffectScope::All
            }
            _ => panic!(),
        });
        price_only(r, |s| {
            child(s)
                .trigger_source
                .as_mut()
                .unwrap()
                .identity
                .reference
                .incarnation += 1
        });
        price_only(r, |s| {
            s.objects.get_mut(&source).unwrap().phase_status = PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Directly,
            }
        });
        let mut controlled = GameRunner::from_state(r.state().clone());
        controlled
            .state_mut()
            .objects
            .get_mut(&source)
            .unwrap()
            .controller = P1;
        price_only(&controlled, |s| {
            let o = s.objects.get_mut(&source).unwrap();
            o.back_face = Some(engine::game::printed_cards::snapshot_object_face(o));
            engine::game::morph::apply_face_down_creature_characteristics(
                o,
                &engine::types::ability::FaceDownProfile::vanilla_2_2(),
            );
        });
        price_only(r, |s| {
            s.objects
                .get_mut(&source)
                .unwrap()
                .name
                .push_str(" changed")
        });
        for zone in [Zone::Graveyard, Zone::Library, Zone::Battlefield] {
            price_only(r, |s| {
                move_to_zone(s, source, Zone::Exile, &mut vec![]);
                move_to_zone(s, source, zone, &mut vec![]);
                if zone == Zone::Battlefield {
                    s.objects.get_mut(&source).unwrap().tapped = true;
                }
            });
        }
        let baseline = choice(r, P0);
        assert_eq!(choice(&controlled, P0)["question"], baseline["question"]);
        let mut state = r.state().clone();
        child(&mut state).targets.push(TargetRef::Player(P1));
        assert_eq!(
            choice(&GameRunner::from_state(state), P0)["question"],
            baseline["question"]
        );
    }
    price_only(&vault.r, |s| {
        let Effect::SetTapState { state, .. } = &mut child(s).effect else {
            panic!()
        };
        *state = TapStateChange::Tap;
    });
    price_only(&vault.r, |s| {
        let a = child(s);
        assert_eq!(a.scoped_player, Some(P0));
        assert_eq!(a.context.trigger_bound_player.take(), Some(P0));
    });
    price_only(&vault.r, |s| {
        s.objects.get_mut(&vault.source).unwrap().tapped = false
    });
    price_only(&brigid, |s| {
        child(s).context.source_transformation_count = None
    });
    price_only(&brigid, |s| {
        s.objects.get_mut(&id).unwrap().transformation_count += 2
    });
    price_only(&brigid, |s| {
        s.objects.get_mut(&id).unwrap().back_face = None
    });
    for keyword in [Keyword::Daybound, Keyword::Nightbound] {
        price_only(&brigid, |s| {
            s.objects.get_mut(&id).unwrap().keywords.push(keyword)
        });
    }
    price_only(&brigid, |s| {
        let definition = StaticDefinition::new(StaticMode::Other("CantTransform".into()))
            .affected(TargetFilter::SelfRef);
        let object = s.objects.get_mut(&id).unwrap();
        std::sync::Arc::make_mut(&mut object.base_static_definitions).push(definition);
        s.layers_dirty.mark_full();
        engine::game::layers::flush_layers(s);
    });
    for (designation, keyword) in [
        (DayNight::Day, Keyword::Daybound),
        (DayNight::Night, Keyword::Nightbound),
    ] {
        let mut run = GameRunner::from_state(brigid.state().clone());
        run.state_mut().day_night = Some(designation);
        price_only(&run, |s| {
            s.objects.get_mut(&id).unwrap().keywords.push(keyword)
        });
        assert_eq!(run.state().day_night, Some(designation));
    }
    let mut token = brigid.state().clone();
    token.objects.get_mut(&id).unwrap().is_token = true;
    assert_eq!(
        choice(&GameRunner::from_state(token), P0)["question"],
        choice(&brigid, P0)["question"]
    );
}

#[test]
fn draw_limits_after_revitalize() {
    for extra in [
        None,
        Some("Spirit of the Labyrinth"),
        Some("Narset, Parter of Veils"),
    ] {
        let Board {
            mut r,
            source,
            library,
            lands,
        } = boards::board_with(
            shared_card_db().unwrap(),
            DAWN,
            P0,
            2,
            2,
            extra.map(|name| (P1, name)),
        );
        // CR 121.2b: Revitalize has already used the first draw this turn.
        assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
        assert!(r.state().players[0].hand.contains(&library[0]));
        payment(
            &r,
            P0,
            P0,
            source,
            "{2}",
            if extra.is_none() { draw() } else { Value::Null },
        );
        decide(&mut r, true);
        finish_draw(&mut r);
        assert_eq!(tapped(&r, &lands), 4);
        assert_eq!(
            r.state().players[0].hand.contains(&library[1]),
            extra.is_none()
        );
        assert_eq!(
            r.state().players[0].cards_drawn_this_turn,
            if extra.is_none() { 2 } else { 1 }
        );
    }
}

#[test]
fn last_library_card_is_not_promised() {
    for left in [1, 0] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = card(&mut s, P0, DAWN, Zone::Battlefield);
        let lands: Vec<_> = (0..4)
            .map(|_| card(&mut s, P0, "Plains", Zone::Battlefield))
            .collect();
        let spell = card(&mut s, P0, "Revitalize", Zone::Hand);
        let library: Vec<_> = (0..=left)
            .map(|_| card(&mut s, P0, "Forest", Zone::Library))
            .collect();
        let mut r = build(s);
        r.cast(spell).commit();
        resolve_trigger(&mut r, source);
        // Revitalize has drawn, leaving `left` cards for Dawn of Hope's draw.
        assert_eq!(r.state().library_of(P0).len(), left);
        payment(
            &r,
            P0,
            P0,
            source,
            "{2}",
            if left == 1 { draw() } else { Value::Null },
        );
        decide(&mut r, true);
        assert_eq!(tapped(&r, &lands), 4);
        let hand = &r.state().players[0].hand;
        assert_eq!(
            library.iter().filter(|id| hand.contains(id)).count(),
            library.len()
        );
        // CR 121.4 + CR 704.5b: the attempted draw from the empty library
        // loses the game the next time state-based actions are checked.
        assert_eq!(
            matches!(r.state().waiting_for, WaitingFor::GameOver { .. }),
            left == 0,
            "{:?}",
            r.state().waiting_for
        );
    }
}

#[test]
fn draw_replacements_on_cast() {
    use engine::types::game_state::ReplacementChoiceKind;
    // CR 121.2a: Quantum Riddler modifies the entire instruction. Notion
    // Thief and dredge replace an individual draw (CR 614.11). The caster pays
    // and draws, so the lookup follows the payer, not Unifying Theory's
    // controller: an opponent's Notion Thief applies whoever controls the
    // Theory, and the payer's own never does.
    for (owner, extra, named, ours, theirs) in [
        (P0, None, true, 1, 0),
        (
            P0,
            Some((P0, "Quantum Riddler", Zone::Battlefield)),
            false,
            2,
            0,
        ),
        (
            P0,
            Some((P1, "Notion Thief", Zone::Battlefield)),
            false,
            0,
            1,
        ),
        (
            P1,
            Some((P1, "Notion Thief", Zone::Battlefield)),
            false,
            0,
            1,
        ),
        (
            P0,
            Some((P0, "Notion Thief", Zone::Battlefield)),
            true,
            1,
            0,
        ),
        (P0, Some((P0, "Golgari Thug", Zone::Graveyard)), false, 0, 0),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest", "Plains", "Mountain"])
            .with_library_top(P1, &["Swamp"]);
        let modifier = extra.map(|(p, name, zone)| card(&mut s, p, name, zone));
        let (mut r, source, _, lands) = cast_memnite(s, "Unifying Theory", owner);
        payment(
            &r,
            P0,
            P0,
            source,
            "{2}",
            if named { draw() } else { Value::Null },
        );
        decide(&mut r, true);
        if let Some((_, _, Zone::Graveyard)) = extra {
            // CR 702.52a: Dredge 4 mills four and returns the dredger instead.
            let WaitingFor::ReplacementChoice {
                player: P0,
                kind: ReplacementChoiceKind::OptionalBranch,
                candidates,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            assert_eq!(Some(candidates[0].source_id), modifier);
            assert_eq!(candidates[1].description, "Decline");
            r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
            assert!(r.state().players[0].hand.contains(&modifier.unwrap()));
            assert_eq!(r.state().graveyard_of(P0).len(), 4);
        }
        finish_draw(&mut r);
        assert_eq!(tapped(&r, &lands), 2);
        assert_eq!(r.state().players[0].cards_drawn_this_turn, ours);
        assert_eq!(r.state().players[1].cards_drawn_this_turn, theirs);
    }
}

#[test]
fn life_gain_prohibitions_and_replacements() {
    // CR 119.7: A prohibited gain cannot be replaced. CR 614.6: The
    // replacement's loss or doubled gain occurs in place of the original.
    for (extra, life) in [
        (None, 21),
        (Some((P1, "Leyline of Punishment")), 20),
        (Some((P1, "Tainted Remedy")), 19),
        (Some((P0, "Boon Reflection")), 22),
    ] {
        let (mut r, source, spell, land) = life_offer_with(INITIATE, "Revitalize", extra);
        payment(
            &r,
            P0,
            P0,
            source,
            "{1}",
            if extra.is_none() {
                gain(1)
            } else {
                Value::Null
            },
        );
        decide(&mut r, true);
        assert!(r.state().objects[&land].tapped);
        assert_eq!(r.state().stack.back().unwrap().source_id, spell);
        assert_eq!(r.life(P0), life);
        finish_draw(&mut r);
        assert_eq!(r.life(P0), life);
    }
}

#[test]
fn tithe_creation_replacements() {
    // CR 701.7a + CR 614.6: Create the tokens specified by the modified event.
    for (extra, expected) in [
        (None, vec!["Treasure Token"]),
        (
            Some("Academy Manufactor"),
            vec!["Clue Token", "Food Token", "Treasure Token"],
        ),
        (Some("Doubling Season"), vec!["Treasure Token"; 2]),
        (Some("Parallel Lives"), vec!["Treasure Token"; 2]),
        (Some("Xorn"), vec!["Treasure Token"; 2]),
    ] {
        let Board {
            mut r,
            source,
            lands,
            ..
        } = boards::board_with(
            shared_card_db().unwrap(),
            TITHE,
            P0,
            2,
            2,
            extra.map(|name| (P1, name)),
        );
        payment(
            &r,
            P0,
            P0,
            source,
            "{2}",
            if extra.is_none() {
                treasure(other(P1))
            } else {
                Value::Null
            },
        );
        decide(&mut r, false);
        finish_draw(&mut r);
        assert_eq!(tapped(&r, &lands), 1);
        let mut tokens: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .map(|id| &r.state().objects[id])
            .filter(|o| o.is_token)
            .map(|o| {
                assert_eq!((o.owner, o.controller), (P1, P1));
                o.name.as_str()
            })
            .collect();
        tokens.sort_unstable();
        assert_eq!(tokens, expected);
    }
}

fn upkeep_after_interference(name: &str, spell: &str) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = card(&mut s, P0, name, Zone::Battlefield);
    let lands = (0..if name == VAULT { 4 } else { 1 })
        .map(|_| card(&mut s, P0, "Plains", Zone::Battlefield))
        .collect();
    for _ in 0..6 {
        card(&mut s, P1, "Island", Zone::Battlefield);
    }
    let icy = spell == "Icy Manipulator";
    let id = card(
        &mut s,
        P1,
        spell,
        if icy { Zone::Battlefield } else { Zone::Hand },
    );
    let mut r = build(s);
    let st = r.state_mut();
    st.active_player = P1;
    st.priority_player = P1;
    st.waiting_for = WaitingFor::Priority { player: P1 };
    if name == VAULT {
        pass(&mut r);
        boards::activate_vault(&mut r, source);
        pass(&mut r);
    }
    if icy {
        r.activate(id, 0).target_object(source).resolve();
    } else {
        r.cast(id).target_object(source).resolve();
    }
    finish_draw(&mut r);
    assert!(r.state().objects[&source].tapped);
    advance_to_end_without_attacks(&mut r);
    resolve_trigger(&mut r, source);
    (r, source, lands)
}

#[test]
fn brass_man_untap_replacement() {
    for spell in ["Icy Manipulator", "Blossombind"] {
        let (mut r, source, lands) = upkeep_after_interference("Brass Man", spell);
        let prevented = spell == "Blossombind";
        payment(
            &r,
            P0,
            P0,
            source,
            "{1}",
            if prevented {
                Value::Null
            } else {
                on_accept(json!({"type":"UntapSource"}))
            },
        );
        decide(&mut r, true);
        finish_draw(&mut r);
        // CR 101.2: Blossombind's prohibition takes precedence over the untap.
        assert_eq!(tapped(&r, &lands), 1);
        assert_eq!(r.state().objects[&source].tapped, prevented);
    }
}

#[test]
fn vault_replacements_and_mana() {
    use engine::types::counter::CounterType;
    let normal = board(VAULT, P0, 2, 4);
    payment(
        &normal.r,
        P0,
        P0,
        normal.source,
        "{4}",
        on_accept(json!({"type":"UntapSource"})),
    );
    // No printed optional untap replacement applies at upkeep. Use the
    // nearest prohibition (Blossombind) with an optional mode on Mana Vault
    // to distinguish all replacements from mandatory prevention alone.
    let optional = |s: &mut GameState, id| {
        use engine::types::ability::{ReplacementDefinition, ReplacementMode};
        use engine::types::replacements::ReplacementEvent;
        let mut def =
            ReplacementDefinition::new(ReplacementEvent::Untap).valid_card(TargetFilter::SelfRef);
        def.mode = ReplacementMode::Optional { decline: None };
        s.objects
            .get_mut(&id)
            .unwrap()
            .replacement_definitions
            .push(def);
        s.replacement_index.dirty = true;
    };
    price_only(&normal.r, |s| optional(s, normal.source));
    let mut unrelated = GameRunner::from_state(normal.r.state().clone());
    optional(unrelated.state_mut(), normal.lands[0]);
    assert_eq!(choice(&unrelated, P0), choice(&normal.r, P0));
    let (mut r, source, lands) = upkeep_after_interference(VAULT, "Ice Flan");
    assert_eq!(
        r.state().objects[&source]
            .counters(Reader::Outside)
            .get(&CounterType::Stun),
        Some(&1)
    );
    let before = payment(&r, P0, P0, source, "{4}", Value::Null);
    let tap = offered(&r, lands[0]);
    r.act(tap.clone()).unwrap();
    assert_eq!(choice(&r, P0)["question"], before["question"]);
    r.act(GameAction::UntapLandForMana {
        object_id: lands[0],
    })
    .unwrap();
    assert_eq!(choice(&r, P0), before);
    r.act(tap).unwrap();
    assert_eq!(
        choice(&restore(checkpoint(r.state())), P0)["question"],
        before["question"]
    );
    let answer = r
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    // CR 122.1d: Remove one stun counter instead of untapping.
    assert!(!r.state().objects[&source]
        .counters(Reader::Outside)
        .contains_key(&CounterType::Stun));
    assert!(!answer
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })));
    assert!(answer.events.iter().any(|e| matches!(e, GameEvent::CounterRemoved { object_id, counter_type: CounterType::Stun, count: 1, .. } if *object_id == source)));
    assert!(r.state().objects[&source].tapped);
    assert_eq!(tapped(&r, &lands), 4);
    finish_draw(&mut r);
}

#[test]
fn conceded_treasure_creator() {
    let Board { mut r, source, .. } = board(TITHE, P0, 3, 2);
    payment(&r, P0, P0, source, "{2}", treasure(other(P1)));
    apply(r.state_mut(), P1, GameAction::Concede { player_id: P1 }).unwrap();
    assert!(r.state().players[1].is_eliminated);
    // CR 800.4b: even declining cannot create a token for the former controller.
    assert_eq!(
        choice(&r, P0)["question"].get("consequence"),
        Some(&Value::Null),
        "expected price only"
    );
    payment(&r, P0, P0, source, "{2}", Value::Null);
    decide(&mut r, false);
    finish_draw(&mut r);
    assert!(treasures(&r, P1).is_empty());
}

#[test]
fn independent_of_departed_source() {
    // CR 113.7a + CR 117.2e: remove the source while its trigger is on
    // the stack, before the resolving ability asks for payment.
    for (name, spell, removal, cost, expected) in [
        (DAWN, "Revitalize", "Naturalize", "{2}", draw()),
        (INITIATE, "Revitalize", "Murder", "{1}", gain(1)),
        (
            TITHE,
            "Reach Through Mists",
            "Naturalize",
            "{2}",
            treasure(other(P1)),
        ),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Forest", "Island", "Mountain"]);
        let owner = if name == TITHE { P1 } else { P0 };
        let source = card(&mut s, owner, name, Zone::Battlefield);
        if name == DAWN {
            card(&mut s, P1, DAWN, Zone::Battlefield);
        }
        let spell = card(&mut s, P0, spell, Zone::Hand);
        let response = card(&mut s, P1, removal, Zone::Hand);
        for _ in 0..3 {
            card(
                &mut s,
                P1,
                if name == INITIATE { "Swamp" } else { "Forest" },
                Zone::Battlefield,
            );
        }
        mana(
            &mut s,
            if name == TITHE {
                ManaType::Blue
            } else {
                ManaType::White
            },
            4,
        );
        let mut r = build(s);
        r.cast(spell).commit();
        if name != INITIATE {
            r.pass_both_players();
        }
        assert_eq!(r.state().stack.back().unwrap().source_id, source);
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }) {
            pass(&mut r);
        }
        r.cast(response).target_object(source).commit();
        r.pass_both_players();
        assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
        assert_eq!(r.state().stack.back().unwrap().source_id, source);
        resolve_trigger(&mut r, source);
        let view = payment(&r, P0, P0, source, cost, expected);
        assert!(view["source"]["object_id"].is_null());
        let top = *r.state().library_of(P0).front().unwrap();
        let life = r.life(P0);
        let pool = r.state().players[0].mana_pool.total();
        for pay in [false, true] {
            let mut run = restore(checkpoint(r.state()));
            decide(&mut run, pay);
            assert_eq!(
                run.state().players[0].mana_pool.total(),
                pool - if !pay {
                    0
                } else if name == INITIATE {
                    1
                } else {
                    2
                }
            );
            assert_eq!(
                run.state().players[0].hand.contains(&top),
                name == DAWN && pay
            );
            assert_eq!(run.life(P0), life + i32::from(name == INITIATE && pay));
            assert_eq!(
                treasures(&run, P1).len(),
                usize::from(name == TITHE && !pay)
            );
            finish_draw(&mut run);
            assert_eq!(run.state().objects[&spell].zone, Zone::Graveyard);
        }
    }
}

#[test]
fn captured_phase_occurrence() {
    let Board { mut r, source, .. } = board(VAULT, P0, 2, 4);
    for event in [
        GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        },
        GameEvent::PhaseChangedFor {
            phase: Phase::Upkeep,
            player: P0,
        },
    ] {
        r.state_mut()
            .active_optional_effect_frame_mut()
            .unwrap()
            .trigger_event = Some(event);
        reject(&r, P0, |f| f.ability.trigger_definition_ref = None);
        reject(&r, P0, |f| {
            f.ability
                .trigger_definition_ref
                .as_mut()
                .unwrap()
                .source
                .incarnation += 1
        });
        reject(&r, P0, |f| {
            f.ability
                .trigger_definition_ref
                .as_mut()
                .unwrap()
                .occurrence = f
                .ability
                .trigger_source
                .as_ref()
                .unwrap()
                .trigger_entries
                .iter()
                .find(|e| e.definition.phase == Some(Phase::Draw))
                .unwrap()
                .occurrence
                .clone()
        });
        reject(&r, P0, |f| {
            definition(&mut f.ability).mode = TriggerMode::SpellCast
        });
        reject(&r, P0, |f| definition(&mut f.ability).constraint = None);
        reject(&r, P0, |f| {
            definition(&mut f.ability)
                .execute
                .as_mut()
                .unwrap()
                .optional = false
        });
        reject(&r, P0, |f| {
            definition(&mut f.ability).execute.as_mut().unwrap().effect = printed(DAWN).effect
        });
        reject(&r, P0, |f| {
            let root = definition(&mut f.ability).execute.as_mut().unwrap();
            root.sub_ability = Some(root.clone());
        });
    }
    r.state_mut().objects.get_mut(&source).unwrap().incarnation += 1;
    let v = payment(&r, P0, P0, source, "{4}", Value::Null);
    assert_eq!(v["source"], json!({"name":VAULT,"object_id":null}));
}

#[test]
fn payer_is_from_the_suspended_event() {
    use engine::game::targeting::resolve_effect_player_ref;
    let dawn = board(DAWN, P0, 2, 2).r;
    reject(&dawn, P0, |f| {
        if let Effect::PayCost { payer, .. } = &mut f.ability.effect {
            *payer = TargetFilter::SpecificPlayer { id: P0 }
        }
    });
    let Board {
        mut r,
        source,
        lands,
        ..
    } = board(TITHE, P1, 3, 2);
    reject(&r, P1, |f| match f.trigger_event.as_mut().unwrap() {
        GameEvent::CardDrawn { player_id, .. } | GameEvent::CardsDrawn { player_id, .. } => {
            *player_id = P2
        }
        _ => panic!(),
    });
    // Isolate the payer check from departure cleanup. For the four
    // positive instructions the controller is also the payer.
    for (offer, payer) in [
        (&r, P1),
        (&dawn, P0),
        (&life_offer(INITIATE, "Revitalize").0, P0),
        (&board(VAULT, P0, 2, 4).r, P0),
        (&first_main(BRIGID, P0, None).0, P0),
    ] {
        let filtered = filter_state_for_viewer(offer.state(), payer);
        let project = |state| super::buyback::project(state, &filtered, payer);
        assert!(project(offer.state())["question"]["consequence"].is_object());
        let mut dead = offer.state().clone();
        dead.players[payer.0 as usize].is_eliminated = true;
        assert_eq!(project(&dead)["question"]["type"], "Generic");
    }
    let v = payment(&r, P1, P1, source, "{2}", treasure(other(P0)));
    r.state_mut().current_trigger_event = frame(&dawn).trigger_event.clone();
    for stamp in [
        None,
        Some(TargetFilter::TriggeringPlayer),
        Some(TargetFilter::Controller),
    ] {
        r.state_mut()
            .active_optional_effect_frame_mut()
            .unwrap()
            .ability
            .optional_player = stamp;
        assert_eq!(choice(&r, P1), v);
    }
    r.state_mut().current_trigger_event = frame(&r).trigger_event.clone();
    assert_eq!(
        resolve_effect_player_ref(
            r.state(),
            &frame(&r).ability,
            &TargetFilter::TriggeringPlayer
        ),
        Some(P1)
    );
    r.state_mut().current_trigger_event = None;
    decide(&mut r, true);
    finish_draw(&mut r);
    assert!(treasures(&r, P0).is_empty());
    assert_eq!(tapped(&r, &lands), 3);
}

#[test]
fn filtered_wait_agreement() {
    use super::buyback::project;
    for name in [DAWN, VAULT] {
        let Board { r, .. } = board(name, P0, 2, 4);
        let mut filtered = filter_state_for_viewer(r.state(), P0);
        let baseline = choice(&r, P0);
        let original = filtered.waiting_for.clone();
        let WaitingFor::OptionalEffectChoice {
            source_id,
            description,
            source_display_name,
            ..
        } = &original
        else {
            panic!()
        };
        let poll = WaitingFor::OpponentMayChoice {
            player: P0,
            source_id: *source_id,
            decision_subject_id: None,
            source_display_name: source_display_name.clone(),
            description: description.clone(),
            remaining: vec![P1],
        };
        let mut state = r.state().clone();
        state.waiting_for = poll.clone();
        assert_eq!(
            project(&state, &filtered, P0)["question"]["type"],
            "Generic"
        );
        filtered.waiting_for = poll;
        assert_eq!(
            project(&state, &filtered, P0)["question"]["type"],
            "Generic"
        );
        assert_eq!(
            project(r.state(), &filtered, P0)["question"]["type"],
            "Generic"
        );
        filtered.waiting_for = original.clone();
        for seat in [P0, P1] {
            state.waiting_for = r.state().waiting_for.clone();
            if let WaitingFor::OptionalEffectChoice {
                source_id, player, ..
            } = &mut state.waiting_for
            {
                if seat == P0 {
                    *source_id = ObjectId(999);
                } else {
                    *player = P1;
                }
            }
            assert_eq!(
                project(&state, &filtered, seat)["question"]["type"],
                "Generic"
            );
        }
        for blank in [None, Some("  ".to_string())] {
            if let WaitingFor::OptionalEffectChoice { description, .. } = &mut filtered.waiting_for
            {
                *description = blank.clone();
            }
            assert_eq!(
                project(r.state(), &filtered, P0)["question"],
                json!({"type":"Generic","description":blank})
            );
        }
        filtered.waiting_for = original;
        assert_eq!(project(r.state(), &filtered, P0), baseline);
        if let WaitingFor::OptionalEffectChoice {
            same_card_may_trigger_choice_available,
            ..
        } = &mut filtered.waiting_for
        {
            *same_card_may_trigger_choice_available = false;
        }
        assert_eq!(project(r.state(), &filtered, P0), baseline);
        if let WaitingFor::OptionalEffectChoice {
            may_trigger_key, ..
        } = &mut filtered.waiting_for
        {
            *may_trigger_key = None;
        }
        let v = project(r.state(), &filtered, P0);
        assert_eq!(v["question"], baseline["question"]);
        for row in v["outcomes"].as_array().unwrap() {
            assert_eq!(row.get("remembered_label"), Some(&Value::Null));
        }
    }
}

#[test]
fn amounts_are_chosen_after_acceptance() {
    for pay in [true, false] {
        let Board {
            mut r,
            library,
            lands,
            ..
        } = board(WELL, P0, 2, 4);
        generic(&r, P0);
        decide(&mut r, pay);
        if pay {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::PayAmountChoice {
                    max: 3,
                    resource: PayableResource::Mana {
                        composition: ManaAmountComposition::ConcretizeX,
                        ..
                    },
                    ..
                }
            ));
            r.act(GameAction::SubmitPayAmount { amount: 2 }).unwrap();
        }
        finish_draw(&mut r);
        assert_eq!(tapped(&r, &lands), if pay { 4 } else { 2 });
        assert_eq!(
            r.state().library_of(P0)[0],
            library[if pay { 3 } else { 1 }]
        );
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let tyrant = card(&mut s, P0, "Leyline Tyrant", Zone::Battlefield);
        let spell = card(&mut s, P0, "Vendetta", Zone::Hand);
        mana(&mut s, ManaType::Black, 1);
        mana(&mut s, ManaType::Red, 3);
        let mut r = build(s);
        r.cast(spell).target_object(tyrant).commit();
        resolve_trigger(&mut r, tyrant);
        generic(&r, P0);
        decide(&mut r, pay);
        if pay {
            assert!(
                matches!(&r.state().waiting_for,WaitingFor::PayAmountChoice{min:0,max:3,resource:PayableResource::Mana{base_cost,composition:ManaAmountComposition::PerUnit,..},..} if *base_cost==price("{R}"))
            );
            r.act(GameAction::SubmitPayAmount { amount: 2 }).unwrap();
            let target = TargetRef::Player(P1);
            match &r.state().waiting_for {
                WaitingFor::TriggerTargetSelection { target_slots, .. }
                | WaitingFor::TargetSelection { target_slots, .. } => {
                    assert!(target_slots[0].legal_targets.contains(&target))
                }
                other => panic!("{other:?}"),
            }
            r.act(GameAction::SelectTargets {
                targets: vec![target],
            })
            .unwrap();
        }
        finish_draw(&mut r);
        assert_eq!(r.life(P1), if pay { 18 } else { 20 });
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Red),
            if pay { 1 } else { 3 }
        );
    }
}

fn attack(name: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Mountain"]);
    let source = card(&mut s, P0, name, Zone::Battlefield);
    let attacker = if name == "Ancestral Katana" {
        s.add_creature(P0, "Warrior", 2, 2)
            .with_subtypes(vec!["Warrior"])
            .id()
    } else {
        source
    };
    let artifact = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let hand = card(&mut s, P0, "Island", Zone::Hand);
    for _ in 0..2 {
        card(&mut s, P0, "Plains", Zone::Battlefield);
    }
    card(&mut s, P1, "Island", Zone::Battlefield);
    let mut r = build(s);
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    resolve_trigger(&mut r, source);
    (r, source, artifact, hand)
}
#[test]
fn conjunction_and_reflexive_or_delayed_children() {
    use engine::types::ability::SubAbilityLink;
    let mut s = GameScenario::new();
    s.at_phase(Phase::Draw)
        .with_library_top(P0, &["Forest", "Island", "Plains", "Mountain"]);
    let ripples = card(&mut s, P0, "Ripples of Undeath", Zone::Battlefield);
    let land = card(&mut s, P0, "Plains", Zone::Battlefield);
    let mut r = build(s);
    let ids: Vec<_> = r.state().library_of(P0).iter().take(3).copied().collect();
    resolve_trigger(&mut r, ripples);
    generic(&r, P0);
    assert_eq!(ids.len(), 3);
    for id in &ids {
        assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
    }
    decide(&mut r, false);
    finish_draw(&mut r);
    for id in &ids {
        assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
    }
    assert_eq!(r.life(P0), 20);
    assert!(!r.state().objects[&land].tapped);
    for name in [
        "Banon, the Returners' Leader",
        "Ancestral Katana",
        "Najal, the Storm Runner",
        "Mtenda Lion",
    ] {
        let (mut r, source, _, hand) = attack(name);
        if name == "Mtenda Lion" {
            generic(&r, P1);
            continue;
        }
        let child = frame(&r).ability.sub_ability.as_ref().unwrap();
        match name {
            "Ancestral Katana" => {
                assert_eq!(child.condition, Some(AbilityCondition::WhenYouDo));
                payment(&r, P0, P0, source, "{1}", Value::Null);
            }
            "Najal, the Storm Runner" => {
                assert!(matches!(child.effect, Effect::CreateDelayedTrigger { .. }));
                payment(&r, P0, P0, source, "{2}", Value::Null);
            }
            _ => {
                generic(&r, P0);
                assert!(child.condition.is_none());
                assert_eq!(child.sub_link, SubAbilityLink::ContinuationStep);
                let mut changed = r.state().clone();
                changed
                    .active_optional_effect_frame_mut()
                    .unwrap()
                    .ability
                    .sub_ability
                    .as_mut()
                    .unwrap()
                    .sub_link = SubAbilityLink::SequentialSibling;
                let plain = GameRunner::from_state(changed);
                payment(&plain, P0, P0, source, "{1}", Value::Null);
            }
        }
        decide(&mut r, false);
        assert!(r.state().objects[&source].attached_to.is_none());
        assert!(r.state().delayed_triggers.is_empty());
        assert!(r.state().players[0].hand.contains(&hand));
        assert!(!r
            .state()
            .objects
            .values()
            .any(|o| o.name == "Plains" && o.tapped));
    }
    for pay in [false, true] {
        sparktongue_damage(pay);
        hylda_mode(pay);
        duplicator_copy(pay);
        horn_payment(pay);
    }
}

// CR 603.12: the payment creates a separate trigger that needs its own target.
fn sparktongue_damage(pay: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let dragon = card(&mut s, P0, "Sparktongue Dragon", Zone::Hand);
    mana(&mut s, ManaType::Red, 8);
    let mut r = build(s);
    r.cast(dragon).commit();
    pass(&mut r);
    pass(&mut r);
    resolve_trigger(&mut r, dragon);
    payment(&r, P0, P0, dragon, "{2}{R}", Value::Null);
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
    decide(&mut r, pay);
    if pay {
        r.act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .unwrap();
        assert_eq!(r.state().stack.back().unwrap().source_id, dragon);
    }
    assert_eq!(r.life(P1), 20);
    finish_draw(&mut r);
    assert_eq!(r.life(P1), if pay { 17 } else { 20 });
    assert_eq!(
        r.state().players[0].mana_pool.total(),
        if pay { 0 } else { 3 }
    );
}

// CR 603.12: only a paid trigger offers the choice of modes.
fn hylda_mode(pay: bool) {
    use engine::types::mana::ManaColor;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let hylda = card(&mut s, P0, "Hylda of the Icy Crown", Zone::Battlefield);
    let icy = card(&mut s, P0, "Icy Manipulator", Zone::Battlefield);
    let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    mana(&mut s, ManaType::White, 2);
    let mut r = build(s);
    r.act(GameAction::ActivateAbility {
        source_id: icy,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(bear)],
    })
    .unwrap();
    resolve_trigger(&mut r, hylda);
    assert!(r.state().objects[&bear].tapped);
    payment(&r, P0, P0, hylda, "{1}", Value::Null);
    decide(&mut r, pay);
    if pay {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ));
        r.act(GameAction::SelectModes { indices: vec![0] }).unwrap();
    }
    finish_draw(&mut r);
    assert_eq!(r.state().players[0].mana_pool.total(), usize::from(!pay));
    let tokens: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .map(|id| &r.state().objects[id])
        .filter(|o| o.is_token && o.controller == P0 && o.name == "Elemental Token")
        .collect();
    assert_eq!(tokens.len(), usize::from(pay));
    for token in tokens {
        assert_eq!(token.power(Reader::Outside), Some(4));
        assert_eq!(token.toughness(Reader::Outside), Some(4));
        let colors = token.effective_colors();
        assert_eq!(colors.len(), 2);
        assert!(colors.contains(&ManaColor::White) && colors.contains(&ManaColor::Blue));
    }
}

// CR 603.7a: payment installs the copy trigger before the next end step.
fn duplicator_copy(pay: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain)
        .with_library_top(P0, &["Forest", "Island"]);
    let name = "Esoteric Duplicator";
    let source = card(&mut s, P0, name, Zone::Battlefield);
    let lands = [(); 4].map(|_| card(&mut s, P0, "Island", Zone::Battlefield));
    let mut r = build(s);
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
    resolve_trigger(&mut r, source);
    payment(&r, P0, P0, source, "{2}", Value::Null);
    decide(&mut r, pay);
    finish_draw(&mut r);
    assert_eq!(tapped(&r, &lands), if pay { 4 } else { 2 });
    assert_eq!(r.state().delayed_triggers.len(), usize::from(pay));
    let copies = |r: &GameRunner| {
        r.state()
            .battlefield
            .iter()
            .map(|id| &r.state().objects[id])
            .filter(|o| o.is_token && o.name == name && o.controller == P0)
            .count()
    };
    assert_eq!(copies(&r), 0);
    r.advance_to_end_step();
    assert_eq!(r.state().phase, Phase::End);
    finish_draw(&mut r);
    assert_eq!(copies(&r), usize::from(pay));
}

fn horn_payment(pay: bool) {
    let Board {
        mut r,
        source,
        lands,
        ..
    } = board("Horn of Plenty", P0, 2, 1);
    assert_eq!(r.state().objects[&source].controller, P1);
    payment(&r, P0, P0, source, "{1}", Value::Null);
    decide(&mut r, pay);
    finish_draw(&mut r);
    assert_eq!(tapped(&r, &lands), usize::from(pay));
    assert_eq!(r.state().delayed_triggers.len(), usize::from(pay));
    assert!(r.state().players.iter().all(|p| p.hand.is_empty()));
}

#[test]
fn payment_inside_a_delayed_firing_stays_generic() {
    use engine::types::ability::DelayedTriggerCondition;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain);
    let koya = card(&mut s, P0, "Koya, Death from Above", Zone::Hand);
    let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    mana(&mut s, ManaType::White, 3);
    let lands = [(); 4].map(|_| card(&mut s, P0, "Swamp", Zone::Battlefield));
    let mut r = build(s);
    r.cast(koya).commit();
    pass(&mut r);
    pass(&mut r);
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(bear)],
    })
    .unwrap();
    finish_draw(&mut r);
    let expected = Effect::PayCost {
        payer: TargetFilter::Controller,
        cost: AbilityCost::Mana {
            cost: price("{3}{B}"),
        },
        scale: None,
    };
    let child = printed("Koya, Death from Above").sub_ability.unwrap();
    let Effect::CreateDelayedTrigger {
        condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        effect,
        ..
    } = *child.effect
    else {
        panic!("missing end-step trigger");
    };
    assert!(effect.optional);
    assert_eq!(*effect.effect, expected);
    assert_eq!(tapped(&r, &lands), 0);
    r.advance_to_end_step();
    assert_eq!(r.state().phase, Phase::End);
    resolve_trigger(&mut r, koya);
    generic(&r, P0);
    assert!(frame(&r).ability.delayed_origin.is_some());
    assert_eq!(frame(&r).ability.effect, expected);
    assert_eq!(frame(&r).ability.source_id, koya);
    decide(&mut r, true);
    finish_draw(&mut r);
    assert_eq!(tapped(&r, &lands), 4);
}

#[test]
fn disjunctive_payment_owns_its_branch_indices() {
    use engine::types::actions::ResolutionOptionalPaymentChoice as Branch;
    for pay in [false, true] {
        let (mut r, source, artifact, hand) = attack("Reckless Detective");
        let WaitingFor::ResolutionOptionalPaymentChoice {
            costs, source_id, ..
        } = &r.state().waiting_for
        else {
            panic!()
        };
        assert_eq!(*source_id, source);
        assert_eq!(costs.iter().map(|o| o.index).collect::<Vec<_>>(), [0, 1]);
        assert!(matches!(
            &costs[0].cost,
            AbilityCost::Sacrifice(cost) if cost.requirement.fixed_count() == Some(1)
        ));
        assert!(matches!(
            costs[1].cost,
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: engine::types::ability::CardSelectionMode::Chosen,
                self_scope: engine::types::ability::DiscardSelfScope::FromHand,
            }
        ));
        super::buyback::withheld(r.state());
        let action = |choice| GameAction::ChooseResolutionOptionalPaymentBranch { choice };
        let before = checkpoint(r.state());
        assert!(r.act(action(Branch::Pay { index: 9 })).is_err());
        assert_eq!(before, checkpoint(r.state()));
        r.act(action(if pay {
            Branch::Pay { index: 0 }
        } else {
            Branch::Decline
        }))
        .unwrap();
        if pay {
            assert!(
                matches!(&r.state().waiting_for,WaitingFor::PayCost{choices,..} if choices.contains(&artifact))
            );
        } else {
            assert_eq!(r.state().players[0].hand.len(), 1);
            assert!(r.state().players[0].hand.contains(&hand));
            assert_eq!(r.state().objects[&source].power(Reader::Outside), Some(0));
        }
    }
}
#[test]
fn repeated_and_unsupported_entry_payments() {
    for pay in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = card(&mut s, P0, "Tranquil Frillback", Zone::Hand);
        card(&mut s, P1, "Island", Zone::Graveyard);
        mana(&mut s, ManaType::Green, 5);
        let mut r = build(s);
        r.cast(spell).commit();
        pass(&mut r);
        pass(&mut r);
        resolve_trigger(&mut r, spell);
        assert!(r.state().active_repeated_optional_payment_frame().is_some());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                may_trigger_key: None,
                ..
            }
        ));
        generic(&r, P0);
        if pay {
            decide(&mut r, true);
            assert_eq!(
                r.state().players[0].mana_pool.count_color(ManaType::Green),
                1
            );
            generic(&r, P0);
        }
        decide(&mut r, false);
        if pay {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::AbilityModeChoice { .. }
            ));
            r.act(GameAction::SelectModes { indices: vec![2] }).unwrap();
        }
        finish_draw(&mut r);
        assert_eq!(r.life(P0), if pay { 24 } else { 20 });
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Intrepid Adversary", Zone::Hand);
    mana(&mut s, ManaType::White, 6);
    let mut r = build(s);
    r.cast(spell).commit();
    pass(&mut r);
    pass(&mut r);
    assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
    resolve_trigger(&mut r, spell);
    generic(&r, P0);
}

#[test]
fn poll_chain_and_nonmana_draw() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let circle = card(&mut s, P0, "Rhystic Circle", Zone::Battlefield);
    mana(&mut s, ManaType::White, 2);
    card(&mut s, P1, "Plains", Zone::Battlefield);
    let mut r = build(s);
    r.act(GameAction::ActivateAbility {
        source_id: circle,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    resolve_trigger(&mut r, circle);
    for p in [P0, P1] {
        assert!(
            matches!(r.state().waiting_for,WaitingFor::OpponentMayChoice{player,..} if player==p)
        );
        generic(&r, p);
        decide(&mut r, false);
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let target = card(&mut s, P1, "Leyline Tyrant", Zone::Battlefield);
    let chain = card(&mut s, P0, "Chain Lightning", Zone::Hand);
    mana(&mut s, ManaType::Red, 1);
    for _ in 0..2 {
        card(&mut s, P1, "Mountain", Zone::Battlefield);
    }
    let mut r = build(s);
    r.cast(chain).target_object(target).commit();
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&target].damage_marked(Reader::Outside), 3);
    generic(&r, P1);
    assert!(matches!(
        frame(&r).ability.effect,
        Effect::PayCost {
            payer: TargetFilter::ParentTargetController,
            ..
        }
    ));
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Mountain"]);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    let land = card(&mut s, P0, "Plains", Zone::Battlefield);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let mut r = build(s);
    assert!(matches!(
        offered(&r, land),
        GameAction::TapLandForMana { .. }
    ));
    attack_until_bident_triggers(&mut r, bear);
    r.advance_until_stack_empty();
    assert_eq!(choice(&r, P0)["question"]["type"], "DrawCards");
    assert!(!legal_actions_full(r.state())
        .2
        .values()
        .flatten()
        .any(|a| matches!(a, GameAction::TapLandForMana { .. })));
}

#[test]
fn taxes_keep_unless_payment() {
    for (name, n) in [
        ("Rhystic Study", 1),
        ("Mystic Remora", 4),
        ("Esper Sentinel", 1),
    ] {
        for pay in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain)
                .with_library_top(P1, &["Forest", "Mountain"])
                .with_library_top(P0, &["Forest", "Island"]);
            let source = card(&mut s, P1, name, Zone::Battlefield);
            let spell = card(
                &mut s,
                P0,
                if name == "Rhystic Study" {
                    "Memnite"
                } else {
                    "Reach Through Mists"
                },
                Zone::Hand,
            );
            mana(
                &mut s,
                ManaType::Blue,
                n + usize::from(name != "Rhystic Study"),
            );
            let mut r = build(s);
            r.cast(spell).commit();
            assert_eq!(r.state().stack.len(), 2);
            resolve_trigger(&mut r, source);
            let mut draws = 0;
            for stage in 0..2 {
                if matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                ) {
                    assert!(stage == 0 || !pay);
                    generic(&r, P1);
                    draws += 1;
                    decide(&mut r, true);
                }
                if stage == 0 {
                    assert!(
                        matches!(&r.state().waiting_for,WaitingFor::UnlessPayment{player:P0,cost:AbilityCost::Mana{cost},..} if *cost==price(&format!("{{{n}}}")))
                    );
                    super::buyback::withheld(r.state());
                    r.act(GameAction::PayUnlessCost { pay }).unwrap();
                }
            }
            if name == "Esper Sentinel" {
                assert_eq!(draws, 0);
            } else if !pay {
                assert_eq!(draws, 1);
            }
            assert_eq!(r.state().stack.back().unwrap().source_id, spell);
            assert_eq!(r.state().players[1].hand.len(), usize::from(!pay));
            finish_draw(&mut r);
        }
    }
}
#[test]
fn unproven_phase_prices() {
    use engine::types::counter::parse_counter_type;
    for (name, active) in [
        ("Rogue Skycaptain", P0),
        ("Fraying Line", P0),
        ("Fraying Line", P1),
        ("Emberwilde Djinn", P0),
        ("Emberwilde Djinn", P1),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::End);
        let source = card(&mut s, P0, name, Zone::Battlefield);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        s.with_counter(bear, parse_counter_type("rope"), 1);
        if name == "Rogue Skycaptain" {
            s.with_counter(source, parse_counter_type("wage"), 1);
        }
        for p in [P0, P1] {
            for _ in 0..4 {
                card(&mut s, p, "Mountain", Zone::Battlefield);
            }
        }
        let mut r = build(s);
        if active == P0 {
            let st = r.state_mut();
            st.active_player = P1;
            st.priority_player = P1;
            st.waiting_for = WaitingFor::Priority { player: P1 };
        }
        resolve_trigger(&mut r, source);
        assert_eq!(r.state().active_player, active);
        if name == "Rogue Skycaptain" {
            assert_eq!(
                r.state().objects[&source]
                    .counters(Reader::Outside)
                    .get(&parse_counter_type("wage")),
                Some(&2)
            );
        }
        match &r.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                if name == "Emberwilde Djinn" {
                    assert!(!matches!(
                        *printed(name).effect,
                        Effect::PayCost {
                            cost: AbilityCost::OneOf { .. },
                            ..
                        }
                    ));
                }
                generic(&r, *player);
            }
            WaitingFor::ResolutionOptionalPaymentChoice {
                player,
                source_id,
                costs,
            } if name == "Emberwilde Djinn" => {
                assert_eq!((*player, *source_id), (active, source));
                assert_eq!(costs.len(), 2);
                assert_eq!((costs[0].index, costs[1].index), (0, 1));
                assert_eq!(
                    costs[0].cost,
                    AbilityCost::Mana {
                        cost: price("{R}{R}")
                    }
                );
                assert_eq!(
                    costs[1].cost,
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 2 }
                    }
                );
                super::buyback::withheld(r.state());
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let aura = card(&mut s, P0, "Overencumbered", Zone::Battlefield);
    for _ in 0..2 {
        card(&mut s, P1, "Memnite", Zone::Battlefield);
        card(&mut s, P1, "Plains", Zone::Battlefield);
    }
    let mut r = build(s);
    r.state_mut().objects.get_mut(&aura).unwrap().attached_to =
        Some(engine::game::game_object::AttachTarget::Player(P1));
    let st = r.state_mut();
    st.active_player = P1;
    st.priority_player = P1;
    st.waiting_for = WaitingFor::Priority { player: P1 };
    resolve_trigger(&mut r, aura);
    let WaitingFor::OptionalEffectChoice { player, .. } = r.state().waiting_for else {
        panic!()
    };
    generic(&r, player);
}

fn offered(r: &GameRunner, id: ObjectId) -> GameAction {
    legal_actions_full(r.state()).2[&id]
        .iter()
        .find(|a| {
            matches!(
                a,
                GameAction::TapLandForMana { .. } | GameAction::ActivateAbility { .. }
            )
        })
        .unwrap()
        .clone()
}
fn growth(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let bear = card(s, P0, "Grizzly Bears", Zone::Battlefield);
    let growth = card(s, P0, "Giant Growth", Zone::Hand);
    (bear, growth)
}
#[test]
fn extort_manual_auto_and_undo() {
    for (manual, pay) in [(true, true), (true, false), (false, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = card(&mut s, P0, "Blind Obedience", Zone::Battlefield);
        let [forest, a, b] =
            ["Forest", "Plains", "Plains"].map(|n| card(&mut s, P0, n, Zone::Battlefield));
        let (bear, spell) = growth(&mut s);
        let mut r = build(s);
        boards::record_plays(&mut r);
        r.cast(spell).target_object(bear).commit();
        resolve_trigger(&mut r, source);
        let v = payment(&r, P0, P0, source, "{W/B}", Value::Null);
        assert!(r.state().objects[&forest].tapped);
        assert_eq!(tapped(&r, &[a, b]), 0);
        assert!(matches!(offered(&r, a), GameAction::TapLandForMana { .. }));
        assert!(!flat_priority_actions(r.state())
            .iter()
            .any(|a| matches!(a, GameAction::TapLandForMana { .. })));
        if manual {
            let tap = offered(&r, b);
            r.act(tap.clone()).unwrap();
            assert_eq!(
                r.state().players[0].mana_pool.count_color(ManaType::White),
                1
            );
            r.act(GameAction::UntapLandForMana { object_id: b })
                .unwrap();
            assert_eq!(r.state().players[0].mana_pool.total(), 0);
            assert_eq!(tapped(&r, &[a, b]), 0);
            r.act(tap).unwrap();
            assert_eq!(choice(&r, P0), v);
        }
        let pips = |r: &GameRunner| {
            r.state().players[0]
                .mana_pool
                .units()
                .map(|u| u.pip_id)
                .collect::<Vec<_>>()
        };
        let before = pips(&r);
        replay(&mut r, P0, pay);
        assert_eq!(tapped(&r, &[a, b]), 1);
        if manual {
            assert!(r.state().objects[&b].tapped);
        }
        if pay {
            assert!(pips(&r).is_empty());
        } else {
            assert_eq!(pips(&r), before);
        }
        assert_eq!(
            (r.life(P0), r.life(P1)),
            if pay { (21, 19) } else { (20, 20) }
        );
        assert_eq!(r.state().objects[&bear].power(Reader::Outside), Some(5));
    }
}
fn birds_offer(name: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = card(&mut s, P0, name, Zone::Battlefield);
    let birds = card(&mut s, P0, "Birds of Paradise", Zone::Battlefield);
    mana(&mut s, ManaType::Green, 1);
    let (bear, spell) = growth(&mut s);
    let cyber = (name == "Thrull Parasite").then(|| {
        for _ in 0..2 {
            card(&mut s, P1, "Island", Zone::Battlefield);
        }
        card(&mut s, P1, "Cyber Conversion", Zone::Hand)
    });
    let mut r = build(s);
    boards::record_plays(&mut r);
    r.cast(spell).target_object(bear).commit();
    if let Some(id) = cyber {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }) {
            pass(&mut r);
        }
        r.cast(id).target_object(source).commit();
        pass(&mut r);
        pass(&mut r);
        assert!(r.state().objects[&source].face_down);
    }
    resolve_trigger(&mut r, source);
    (r, source, birds, bear)
}

#[test]
fn parked_mana_ability_and_face_down_source() {
    for (name, color) in [
        ("Blind Obedience", ManaType::White),
        ("Blind Obedience", ManaType::Green),
        ("Thrull Parasite", ManaType::White),
    ] {
        let (mut r, source, birds, bear) = birds_offer(name);
        let check = |r: &GameRunner| {
            let hidden = wire(r.state(), Some(P1));
            assert!(hidden["derived"].get("choice_presentation").is_none());
            if name == "Thrull Parasite" {
                assert!(!hidden["state"]["waiting_for"].to_string().contains(name));
            }
        };
        check(&r);
        let view = payment(&r, P0, P0, source, "{W/B}", Value::Null);
        assert_eq!(view["source"]["name"], name);
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        r.act(offered(&r, birds)).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ));
        check(&r);
        assert!(wire(r.state(), Some(P0))["derived"]
            .get("choice_presentation")
            .is_none());
        let mut restored = restore(checkpoint(r.state()));
        assert_eq!(r.state().waiting_for, restored.state().waiting_for);
        assert_eq!(
            legal_actions_full(r.state()),
            legal_actions_full(restored.state())
        );
        let start = trace_len(&r);
        for run in [&mut r, &mut restored] {
            run.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            })
            .unwrap();
            check(run);
            assert_eq!(choice(run, P0), view);
            assert!(run.state().objects[&birds].tapped);
            assert_eq!(run.state().players[0].mana_pool.count_color(color), 1);
        }
        assert_eq!(frame(&r).trigger_event, frame(&restored).trigger_event);
        assert_eq!(
            legal_actions_full(r.state()),
            legal_actions_full(restored.state())
        );
        for run in [&mut r, &mut restored] {
            decide(run, true);
            finish_draw(run);
            assert_eq!(
                (run.life(P0), run.life(P1)),
                if color == ManaType::White {
                    (21, 19)
                } else {
                    (20, 20)
                }
            );
            assert_eq!(
                run.state().players[0].mana_pool.total(),
                usize::from(color == ManaType::Green)
            );
            assert_eq!(run.state().objects[&bear].power(Reader::Outside), Some(5));
        }
        compare_replay(&r, &restored, start);
    }
}

#[test]
fn failed_payment_is_not_a_pause() {
    for funded in [true, false] {
        let Board {
            mut r,
            lands,
            source,
            ..
        } = board(TITHE, P1, 2, 2);
        payment(&r, P1, P1, source, "{2}", treasure(other(P0)));
        assert!(treasures(&r, P0).is_empty());
        if !funded {
            for id in &lands {
                r.state_mut().objects.get_mut(id).unwrap().tapped = true;
            }
        }
        let mut probe = r.state().clone();
        probe.current_trigger_event = frame(&r).trigger_event.clone();
        assert!(!probe.cost_payment_failed_flag);
        engine::game::effects::pay::resolve(&mut probe, &frame(&r).ability, &mut vec![]).unwrap();
        assert_eq!(probe.cost_payment_failed_flag, !funded);
        // CR 608.2d: an impossible payment cannot be chosen. The engine treats this unfunded
        // Accept submission as a decline.
        decide(&mut r, true);
        finish_draw(&mut r);
        assert_eq!(treasures(&r, P0).len(), usize::from(!funded));
    }
}

fn remember(pay: bool, scope: MayTriggerAutoChoiceScope) -> GameAction {
    GameAction::DecideOptionalEffectAndRemember {
        choice: if pay {
            AutoMayChoice::Accept
        } else {
            AutoMayChoice::Decline
        },
        scope,
    }
}
#[test]
fn memorized_answer_replays_after_restore() {
    use MayTriggerAutoChoiceScope::{ExactInstance, SameCard};
    for scope in [ExactInstance, SameCard] {
        for (pay, budget) in [(true, 8), (false, 8), (true, 6)] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain)
                .with_library_top(P0, &["Plains", "Island", "Swamp", "Mountain", "Forest"]);
            let source = card(&mut s, P0, DAWN, Zone::Battlefield);
            let [a, b] = [0, 1].map(|_| card(&mut s, P0, "Revitalize", Zone::Hand));
            let lands: Vec<_> = (0..budget)
                .map(|_| card(&mut s, P0, "Plains", Zone::Battlefield))
                .collect();
            let mut r = build(s);
            boards::record_plays(&mut r);
            r.cast(a).commit();
            resolve_trigger(&mut r, source);
            payment(&r, P0, P0, source, "{2}", draw());
            let WaitingFor::OptionalEffectChoice {
                may_trigger_key: Some(key),
                same_card_may_trigger_choice_available: true,
                ..
            } = &r.state().waiting_for
            else {
                panic!()
            };
            let key = key.clone();
            for no_key in [false, true] {
                let mut bad = r.state().clone();
                if let WaitingFor::OptionalEffectChoice {
                    may_trigger_key,
                    same_card_may_trigger_choice_available,
                    ..
                } = &mut bad.waiting_for
                {
                    if no_key {
                        *may_trigger_key = None;
                    } else {
                        *same_card_may_trigger_choice_available = false;
                    }
                }
                let before = checkpoint(&bad);
                assert!(apply(&mut bad, P0, remember(pay, SameCard)).is_err());
                assert_eq!(before, checkpoint(&bad));
            }
            r.act(remember(pay, scope)).unwrap();
            finish_draw(&mut r);
            assert_eq!(
                r.state().may_trigger_auto_choice_for_live_prompt(&key),
                Some(if pay {
                    AutoMayChoice::Accept
                } else {
                    AutoMayChoice::Decline
                })
            );
            let mut restored = restore(checkpoint(r.state()));
            if budget == 8 {
                let mut cleared = restore(checkpoint(r.state()));
                cleared.state_mut().clear_may_trigger_auto_choices(P0);
                cleared.cast(b).commit();
                resolve_trigger(&mut cleared, source);
                payment(&cleared, P0, P0, source, "{2}", draw());
            }
            let start = trace_len(&r);
            for run in [&mut r, &mut restored] {
                run.cast(b).commit();
                resolve_trigger(run, source);
                finish_draw(run);
                assert_eq!(run.life(P0), 26);
                let extra = if !pay {
                    0
                } else if budget == 8 {
                    2
                } else {
                    1
                };
                assert_eq!(run.state().players[0].hand.len(), 2 + extra);
                assert_eq!(tapped(run, &lands), 4 + 2 * extra);
                if budget == 8 {
                    let trace = engine::game::play_trace_view(run.state()).unwrap();
                    assert_eq!(
                        trace
                            .entries
                            .iter()
                            .filter(|e| matches!(
                                e.kind,
                                engine::game::EntryKind::Remembered { .. }
                            ))
                            .count(),
                        1
                    );
                }
            }
            assert_eq!(r.state().players[0].hand, restored.state().players[0].hand);
            compare_replay(&r, &restored, start);
        }
    }
}

fn delegated(name: &str, commander: Option<&str>) -> Board {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mind = card(&mut s, P0, "Mindslaver", Zone::Battlefield);
    for _ in 0..4 {
        card(&mut s, P0, "Swamp", Zone::Battlefield);
    }
    let source = card(
        &mut s,
        if name == DAWN { P1 } else { P0 },
        name,
        Zone::Battlefield,
    );
    let spell = card(
        &mut s,
        P1,
        if name == DAWN {
            "Revitalize"
        } else {
            "Reach Through Mists"
        },
        Zone::Hand,
    );
    let lands = if name == DAWN {
        vec!["Plains"; 4]
    } else {
        vec!["Island", "Plains", "Plains"]
    }
    .into_iter()
    .map(|n| card(&mut s, P1, n, Zone::Battlefield))
    .collect::<Vec<_>>();
    for p in [P0, P1] {
        for n in ["Island", "Forest", "Grizzly Bears", "Mountain"] {
            card(&mut s, p, n, Zone::Library);
        }
    }
    if let Some(display_name) = commander {
        // Loaded local games derive the seat name from its commander.
        let id = s.add_creature(P1, display_name, 2, 2).id();
        s.with_commander(id);
    }
    let mut r = build(s);
    let library = r.state().library_of(P1).iter().copied().collect::<Vec<_>>();
    r.act(GameAction::ActivateAbility {
        source_id: mind,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .unwrap();
    }
    let mut first = None;
    for _ in 0..80 {
        if r.state().active_player == P1
            && r.state().phase == Phase::PreCombatMain
            && r.state().stack.is_empty()
        {
            break;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => pass(&mut r),
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).unwrap();
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                assert_eq!(r.state().phase, Phase::Draw);
                assert!(first.is_none());
                assert!(r.state().players[1].hand.contains(&library[0]));
                payment(&r, P0, P1, source, "{2}", treasure(json!({"type":"You"})));
                first = frame(&r).trigger_event.clone();
                apply(
                    r.state_mut(),
                    P0,
                    GameAction::DecideOptionalEffect { accept: false },
                )
                .unwrap();
            }
            ref other => panic!("{other:?}"),
        }
    }
    assert_eq!(r.state().phase, Phase::PreCombatMain);
    assert_eq!(r.state().turn_decision_controller, Some(P0));
    assert_eq!(treasures(&r, P0).len(), usize::from(name == TITHE));
    assert_eq!(tapped(&r, &lands), 0);
    let card_id = r.state().objects[&spell].card_id;
    apply(
        r.state_mut(),
        P0,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    resolve_trigger(&mut r, source);
    assert_ne!(frame(&r).trigger_event, first);
    assert!(r.state().players[1].hand.contains(&library[1]));
    Board {
        r,
        source,
        lands,
        library,
    }
}
#[test]
fn mindslaver_uses_only_the_controlled_players_resources() {
    for name in [DAWN, TITHE] {
        for accept in [false, true] {
            let Board {
                mut r,
                source,
                lands,
                library,
            } = delegated(name, None);
            payment(
                &r,
                P0,
                P1,
                source,
                "{2}",
                if name == DAWN {
                    on_accept(json!({"type":"Draw","player":other(P1),"count":1}))
                } else {
                    treasure(json!({"type":"You"}))
                },
            );
            let projected = choice(&r, P0);
            r.state_mut().current_trigger_event = Some(GameEvent::CardDrawn {
                player_id: P0,
                object_id: library[0],
                nth_in_turn: 1,
                nth_in_step: 1,
            });
            assert_eq!(choice(&r, P0), projected);
            let tokens = treasures(&r, P0);
            let action = GameAction::DecideOptionalEffect { accept };
            let before = checkpoint(r.state());
            assert!(apply(r.state_mut(), P1, action.clone()).is_err());
            assert_eq!(before, checkpoint(r.state()));
            apply(r.state_mut(), P0, action).unwrap();
            finish_draw(&mut r);
            assert_eq!(tapped(&r, &lands), lands.len() - if accept { 0 } else { 2 });
            let after = treasures(&r, P0);
            assert_eq!(
                after.len(),
                tokens.len() + usize::from(!accept && name == TITHE)
            );
            assert!(tokens.iter().all(|id| after.contains(id)));
            assert_eq!(
                r.state().players[1].hand.contains(&library[2]),
                accept && name == DAWN
            );
        }
    }
}

#[test]
fn successive_tithe_firings_retire_checked_answers() {
    use super::repeatable::transport::exact_choice;
    use engine::game::interaction::submit_interaction;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island", "Swamp"]);
    let source = card(&mut s, P1, TITHE, Zone::Battlefield);
    // CR 121.2: one instruction produces two individual draws.
    let spell = card(&mut s, P0, "Divination", Zone::Hand);
    mana(&mut s, ManaType::Blue, 7);
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("tithe".into())).unwrap();
    let mut previous: Option<engine::types::interaction::InteractionSubmission> = None;
    r.cast(spell).commit();
    r.pass_both_players();
    assert_eq!(r.state().players[0].hand.len(), 2);
    if let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for {
        assert_eq!(triggers.len(), 2);
        r.act(GameAction::OrderTriggers { order: vec![1, 0] })
            .unwrap();
    }
    assert_eq!(r.state().stack.len(), 2);
    for accept in [true, false] {
        resolve_trigger(&mut r, source);
        let v = payment(&r, P0, P0, source, "{2}", treasure(other(P1)));
        let answer = GameAction::DecideOptionalEffect { accept };
        let input = exact_choice(r.state(), P0, &answer);
        assert_eq!(v["interaction_id"], json!(input.interaction_id));
        let before = checkpoint(r.state());
        if let Some(stale) = previous {
            assert_ne!(input.interaction_id, stale.interaction_id);
            assert!(submit_interaction(r.state_mut(), P0, stale).is_err());
        }
        assert!(submit_interaction(r.state_mut(), P1, input.clone()).is_err());
        assert_eq!(checkpoint(r.state()), before);
        let mut direct = r.state().clone();
        apply(&mut direct, P0, answer).unwrap();
        submit_interaction(r.state_mut(), P0, input.clone()).unwrap();
        assert_eq!(r.state().players[0].mana_pool, direct.players[0].mana_pool);
        assert_eq!(r.state().battlefield, direct.battlefield);
        previous = Some(input);
        assert_eq!(r.state().players[0].mana_pool.total(), 2);
        assert_eq!(treasures(&r, P1).len(), usize::from(!accept));
    }
    finish_draw(&mut r);
}

#[test]
fn remembered_selector_respects_blinked_instance() {
    use MayTriggerAutoChoiceScope::{ExactInstance, SameCard};
    for scope in [ExactInstance, SameCard] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Forest", "Island", "Plains", "Swamp", "Mountain"]);
        let source = card(&mut s, P0, DAWN, Zone::Battlefield);
        let [first, second] = [0, 1].map(|_| card(&mut s, P0, "Revitalize", Zone::Hand));
        let blink = card(&mut s, P0, "Flicker of Fate", Zone::Hand);
        mana(&mut s, ManaType::White, 10);
        let mut r = build(s);
        r.cast(first).commit();
        resolve_trigger(&mut r, source);
        payment(&r, P0, P0, source, "{2}", draw());
        r.act(remember(true, scope)).unwrap();
        finish_draw(&mut r);
        assert_eq!(r.state().players[0].hand.len(), 4);
        let before = r.state().objects[&source].incarnation;
        r.cast(blink).target_object(source).resolve();
        finish_draw(&mut r);
        // CR 400.7: the returned Dawn is a new object despite reusing the ID.
        assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
        assert_ne!(r.state().objects[&source].incarnation, before);
        r.cast(second).commit();
        resolve_trigger(&mut r, source);
        if scope == ExactInstance {
            payment(&r, P0, P0, source, "{2}", draw());
            decide(&mut r, false);
        }
        finish_draw(&mut r);
        assert_eq!(
            r.state().players[0].hand.len(),
            if scope == SameCard { 4 } else { 3 }
        );
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            if scope == SameCard { 0 } else { 2 }
        );
    }
}

#[test]
fn remembered_selector_respects_payer() {
    use MayTriggerAutoChoiceScope::ExactInstance;
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let source = card(&mut s, P0, TITHE, Zone::Battlefield);
    let spells = [P1, P2].map(|p| {
        for land in ["Island", "Plains", "Plains"] {
            card(&mut s, p, land, Zone::Battlefield);
        }
        s.with_library_top(p, &["Forest", "Island"]);
        card(&mut s, p, "Reach Through Mists", Zone::Hand)
    });
    let mut r = build(s);
    for (p, id) in [P1, P2].into_iter().zip(spells) {
        for _ in 0..3 {
            if matches!(r.state().waiting_for,WaitingFor::Priority{player} if player==p) {
                break;
            }
            pass(&mut r);
        }
        r.cast(id).commit();
        resolve_trigger(&mut r, source);
        payment(&r, p, p, source, "{2}", treasure(other(P0)));
        r.act(remember(true, ExactInstance)).unwrap();
        finish_draw(&mut r);
    }
}

#[test]
fn payment_captures() {
    use engine::types::game_state::TrustedGameStateEnvelope;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client");
    let refresh = std::env::var_os("REFRESH_RESOLUTION_PAYMENTS").is_some();
    let mut captures = json!({});
    let mut record = |key: &str, mut r: GameRunner, p: PlayerId| {
        let initial = choice(&r, p);
        let expected = match key {
            "Dawn" | "Purifier" | "Theory" => draw(),
            "Guest" => on_accept(json!({"type":"Draw","player":other(P0),"count":1})),
            "Delegated" => on_accept(json!({"type":"Draw","player":other(P1),"count":1})),
            "Initiate" => gain(1),
            "Brigid" => on_accept(json!({"type":"TransformSource"})),
            "Vault" => on_accept(json!({"type":"UntapSource"})),
            "Tithe" => treasure(other(P0)),
            "TitheLocal" => treasure(other(P1)),
            "DelegatedTithe" => treasure(json!({"type":"You"})),
            "Extort" | "Parasite" => Value::Null,
            _ => panic!("missing capture expectation for {key}"),
        };
        assert_eq!(
            initial["question"].get("consequence"),
            Some(&expected),
            "{key}"
        );
        if matches!(key, "Dawn" | "Vault" | "TitheLocal" | "Delegated") {
            let path = root.join(format!("e2e/resolution-{key}.state.json"));
            if refresh {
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
                let mut loaded = save.into_game_state();
                hydrate(&mut loaded);
                assert_eq!(choice(&GameRunner::from_state(loaded), p), choice(&r, p));
            }
        }
        bind_interaction_authority(r.state_mut(), InteractionSessionId("payment".into())).unwrap();
        let view = choice(&r, p);
        assert_eq!(view["question"]["type"], "PayResolutionMana");
        assert_eq!(view["question"], initial["question"]);
        assert_eq!(
            view["interaction_id"],
            json!(r.state().active_interaction_slots[0].interaction_id)
        );
        let wait = wire(r.state(), Some(p))["state"]["waiting_for"].clone();
        let viewers = [P0, P1].map(|seat| {
            if seat == p {
                json!({"choice_presentation":view})
            } else {
                json!({})
            }
        });
        captures[key] = json!({"wait":wait,"chooser":p,"viewers":viewers});
    };
    for (key, name, p, funds) in [
        ("Dawn", DAWN, P0, 2),
        ("Vault", VAULT, P0, 4),
        ("Tithe", TITHE, P1, 2),
        ("TitheLocal", TITHE, P0, 2),
        ("Purifier", "Markov Purifier", P0, 2),
    ] {
        record(key, board(name, p, 2, funds).r, p);
    }
    record("Initiate", life_offer(INITIATE, "Revitalize").0, P0);
    record("Brigid", first_main(BRIGID, P0, None).0, P0);
    record("DelegatedTithe", delegated(TITHE, None).r, P0);
    record("Theory", theory("Unifying Theory", P1).0, P0);
    let mut guest = board(DAWN, P0, 2, 2).r;
    control_turn(&mut guest);
    record("Guest", guest, P1);
    record("Delegated", delegated(DAWN, Some("Alex\u{202e}")).r, P0);
    record("Extort", birds_offer("Blind Obedience").0, P0);
    record("Parasite", birds_offer("Thrull Parasite").0, P0);
    let path = root.join("src/adapter/__tests__/resolution-payments.json");
    if refresh {
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&captures).unwrap()),
        )
        .unwrap();
    } else {
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved, captures);
    }
}
