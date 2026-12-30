use super::kicker::{board, pool};
use super::repeatable::transport::returns::{activate, cast, hit, next_main, resolve, setup};
use super::*;
use engine::game::derived_views::derive_filtered_views;
use engine::types::ability::{QuantityExpr, ResolvedAbility, TypeFilter};

const SOLEMN: &str = "Solemn Simulacrum";
const PATH: &str = "Path to Exile";
const BEARS: &str = "Grizzly Bears";

fn offer(r: &GameRunner, asked: PlayerId, viewer: PlayerId, basic: bool) -> Value {
    let WaitingFor::OptionalEffectChoice {
        player,
        description: Some(text),
        decision_subject_id: None,
        may_trigger_key,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(*player, asked);
    assert!(!text.trim().is_empty());
    assert_eq!(authorized_submitters(r.state()), [viewer]);
    let v = choice(r, viewer);
    let library = if asked == viewer {
        json!({"type":"You"})
    } else {
        json!({"type":"Player","id":asked})
    };
    let find = basic.then(|| json!({"type":"BasicLand"}));
    assert_eq!(
        v["question"],
        json!({"type":"SearchLibrary","library":library,"find":find})
    );
    assert_eq!(v.get("default_answer"), Some(&Value::Null));
    steps(&v, None, None);
    assert_eq!(
        v["outcomes"],
        json!([
            {"answer":{"type":"Accept"},"label":{"type":"SearchLibrary","library":library},
             "tone":"neutral","remembered_label":may_trigger_key.as_ref().map(|_| json!({"type":"AlwaysAccept"}))},
            {"answer":{"type":"Decline"},"label":{"type":"DontSearch"},
             "tone":"neutral","remembered_label":may_trigger_key.as_ref().map(|_| json!({"type":"AlwaysDecline"}))}
        ])
    );
    v
}

fn head(state: &mut GameState) -> &mut ResolvedAbility {
    &mut state.active_optional_effect_frame_mut().unwrap().ability
}

fn generic_search(r: &GameRunner, asked: PlayerId) {
    let a = &r.state().active_optional_effect_frame().unwrap().ability;
    assert!(matches!(a.effect, Effect::SearchLibrary { .. }));
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {player, source_id, ..}
        if player == asked && source_id == a.source_id)
    );
    generic(r, asked);
}

fn searched(r: &GameRunner, who: PlayerId) -> bool {
    r.state()
        .players_who_searched_library_this_turn
        .contains(&who)
}

fn select(r: &mut GameRunner, who: PlayerId, cards: Vec<ObjectId>) {
    assert!(matches!(&r.state().waiting_for, WaitingFor::SearchChoice {
        player, library_owner: Some(owner), cards: legal, ..
    } if *player == who && *owner == who && cards.iter().all(|id| legal.contains(id))));
    let actors = authorized_submitters(r.state());
    assert_eq!(actors.len(), 1);
    apply(r.state_mut(), actors[0], GameAction::SelectCards { cards }).unwrap();
}

// Branch from the same public offer. Only fixtures with a match expect a picker.
fn check_answers(r: &GameRunner, who: PlayerId, found: Option<ObjectId>) {
    for accept in [false, true] {
        let mut branch = GameRunner::from_state(r.state().clone());
        decide(&mut branch, accept);
        assert_eq!(searched(&branch, who), accept);
        if let Some(id) = found.filter(|_| accept) {
            select(&mut branch, who, vec![id]);
        }
        finish_draw(&mut branch);
    }
}

fn solemn(library: &[&str], opponent: Option<&str>) -> GameRunner {
    let mut s = setup(2, Phase::PreCombatMain);
    let spell = card(&mut s, P0, SOLEMN, Zone::Hand);
    for name in library {
        card(&mut s, P0, name, Zone::Library);
    }
    if let Some(name) = opponent {
        card(&mut s, P1, name, Zone::Battlefield);
    }
    mana(&mut s, ManaType::Colorless, 4);
    let mut r = build(s);
    r.cast(spell).commit();
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
    r
}

#[test]
fn search_question_does_not_predict_results() {
    let mut reference = None;
    for (library, opponent) in [
        (&["Forest"][..], None),
        (&["Shock"], None),
        (&[], None),
        (&["Forest"], Some("Opposition Agent")),
    ] {
        let r = solemn(library, opponent);
        let view = offer(&r, P0, P0, true);
        let filtered = wire(r.state(), Some(P0));
        let wait = &filtered["state"]["waiting_for"]["data"];
        let description = wait["description"].as_str().unwrap();
        for clause in ["basic land", "battlefield tapped", "shuffle"] {
            assert!(description.contains(clause), "{description}");
        }
        assert_eq!(view, *reference.get_or_insert_with(|| view.clone()));
        let found = library
            .contains(&"Forest")
            .then(|| r.state().library_of(P0)[0]);
        check_answers(&r, P0, found);
    }
}

#[test]
fn sacrificed_harvest() {
    let mut s = setup(2, Phase::PreCombatMain);
    let food = card(&mut s, P0, "Heaped Harvest", Zone::Battlefield);
    mana(&mut s, ManaType::Colorless, 2);
    let mut r = build(s);
    r.activate(food, 0).stop_at_optional().resolve();
    assert_eq!(r.state().objects[&food].zone, Zone::Graveyard);
    let view = offer(&r, P0, P0, true);
    assert_eq!(
        view["source"],
        json!({"name":"Heaped Harvest","object_id":null})
    );
    check_answers(&r, P0, None);
}

#[test]
fn combat_search_keeps_the_trigger_controllers_library() {
    let mut s = setup(2, Phase::PreCombatMain);
    let hawk = card(&mut s, P0, "Tempest Hawk", Zone::Battlefield);
    let other = card(&mut s, P0, "Tempest Hawk", Zone::Library);
    let mut r = build(s);
    hit(&mut r, hawk, P1);
    r.advance_until_stack_empty();
    assert_eq!(head(r.state_mut()).scoped_player, Some(P1));
    offer(&r, P0, P0, false);
    check_answers(&r, P0, Some(other));
}

fn path(who: PlayerId, restriction: Option<(PlayerId, &str)>, remove: bool) -> GameRunner {
    let (mut s, spell) = board(PATH, "WR");
    let target = card(&mut s, P0, BEARS, Zone::Battlefield);
    if let Some((owner, name)) = restriction {
        card(&mut s, owner, name, Zone::Battlefield);
    }
    let bolt = remove.then(|| card(&mut s, P0, "Lightning Bolt", Zone::Hand));
    let mut r = build(s);
    let creature = r.state_mut().objects.get_mut(&target).unwrap();
    creature.controller = who;
    creature.base_controller = Some(who);
    r.cast(spell).target_object(target).commit();
    if let Some(bolt) = bolt {
        r.cast(bolt).target_object(target).commit();
        resolve(&mut r, bolt);
    }
    resolve(&mut r, spell);
    assert_eq!(r.state().objects[&target].owner, P0);
    assert_eq!(
        r.state().objects[&target].zone,
        if remove { Zone::Graveyard } else { Zone::Exile }
    );
    r
}

#[test]
fn path_controller_and_prohibitions() {
    for (who, restriction, gone, allowed) in [
        (P1, None, false, true),
        (P1, None, true, false),
        (P0, None, false, true),
        (P0, Some((P1, "Ashiok, Dream Render")), false, false),
        (P1, Some((P1, "Ashiok, Dream Render")), false, true),
        (P1, Some((P0, "Stranglehold")), false, false),
        (P0, Some((P1, "Mindlock Orb")), false, false),
        (P1, Some((P1, "Mindlock Orb")), false, false),
    ] {
        let r = path(who, restriction, gone);
        if allowed {
            offer(&r, who, who, true);
            check_answers(&r, who, Some(r.state().library_of(who)[0]));
        } else {
            assert!(r.state().players_who_searched_library_this_turn.is_empty());
            assert!(r.state().stack.is_empty());
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        }
    }
}

#[test]
fn demolition_field_keeps_the_second_offer() {
    for first in [false, true] {
        let mut s = setup(2, Phase::PreCombatMain);
        let field = card(&mut s, P0, "Demolition Field", Zone::Battlefield);
        let target = card(&mut s, P1, "City of Brass", Zone::Battlefield);
        mana(&mut s, ManaType::Colorless, 2);
        let mut r = build(s);
        activate(&mut r, field, 1, TargetRef::Object(target));
        resolve(&mut r, field);
        offer(&r, P1, P1, true);
        decide(&mut r, first);
        assert_eq!(searched(&r, P1), first);
        generic_search(&r, P0);
        check_answers(&r, P0, None);
    }
}

#[test]
fn partner_target_must_be_the_asked_player() {
    for target in [P0, P1] {
        let (s, pir) = board("Pir, Imaginative Rascal", "GGG");
        let mut r = build(s);
        r.cast(pir).commit();
        r.advance_until_stack_empty();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ));
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        })
        .unwrap();
        r.advance_until_stack_empty();
        if target == P0 {
            offer(&r, P0, P0, false);
            let mut missing = GameRunner::from_state(r.state().clone());
            // Isolate the owner fallback from the stack’s empty-slot check.
            missing.state_mut().resolving_stack_entry = None;
            offer(&missing, P0, P0, false);
            head(missing.state_mut()).targets.clear();
            generic_search(&missing, P0);
        } else {
            // The current engine asks the controller even when another player searches.
            generic_search(&r, P0);
        }
        check_answers(&r, target, None);
    }
}

#[test]
fn embedded_emblem_search_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let maker = card(&mut s, P0, "Garruk, Unleashed", Zone::Battlefield);
    s.with_counter(maker, engine::types::counter::CounterType::Loyalty, 7);
    let creature = card(&mut s, P0, BEARS, Zone::Library);
    let mut r = build(s);
    r.activate(maker, 2).resolve();
    advance_to_end_without_attacks(&mut r);
    r.advance_until_stack_empty();
    let source = head(r.state_mut()).source_id;
    assert!(r.state().objects[&source].is_emblem);
    generic_search(&r, P0);
    check_answers(&r, P0, Some(creature));
}

#[test]
fn excluded_searches_keep_the_original_decision() {
    for (name, budget) in [
        ("Boonweaver Giant", "WWWWWWW"),
        (SOLEMN, "CCCC"),
        ("Wave of Vitriol", "GGGGGGG"),
    ] {
        let mut s = if name == SOLEMN {
            GameScenario::new_with_format(engine::types::format::FormatConfig::dandan(), 2, 42)
        } else {
            GameScenario::new()
        };
        s.at_phase(Phase::PreCombatMain);
        let spell = card(&mut s, P0, name, Zone::Hand);
        if name == "Wave of Vitriol" {
            card(&mut s, P0, "City of Brass", Zone::Battlefield);
        }
        pool(&mut s, P0, budget);
        let mut r = build(s);
        r.cast(spell).commit();
        r.advance_until_stack_empty();
        generic_search(&r, P0);
        if name == "Boonweaver Giant" {
            let mut declined = GameRunner::from_state(r.state().clone());
            decide(&mut declined, false);
            finish_draw(&mut declined);
            assert!(!searched(&declined, P0));
            // CR 608.2d: accepting first asks which zones to search.
            decide(&mut r, true);
            let WaitingFor::ChooseOneOfBranch {
                player: P0,
                branches,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            assert!(!searched(&r, P0));
            let libraries: Vec<bool> = (0..branches.len())
                .map(|index| {
                    let mut branch = GameRunner::from_state(r.state().clone());
                    branch.act(GameAction::ChooseBranch { index }).unwrap();
                    finish_draw(&mut branch);
                    searched(&branch, P0)
                })
                .collect();
            assert!(libraries.contains(&true) && libraries.contains(&false));
        } else {
            check_answers(&r, P0, None);
        }
    }
}

/// Claim Jumper: "Then if an opponent controls more lands than you, repeat this process once."
#[test]
fn repeated_search_stays_generic_at_both_offers() {
    for answers in [[false, false], [false, true], [true, false], [true, true]] {
        let (mut s, jumper) = board("Claim Jumper", "WWW");
        let plains = [0, 1].map(|_| card(&mut s, P0, "Plains", Zone::Library));
        for _ in 0..2 {
            card(&mut s, P1, "Forest", Zone::Battlefield);
        }
        let mut r = build(s);
        r.cast(jumper).commit();
        r.advance_until_stack_empty();
        for (accept, plains) in answers.into_iter().zip(plains) {
            // CR 603.5: each pass of the process offers its own choice. The parked
            // pass no longer carries the repeat, only the printed trigger does.
            let ability = head(r.state_mut());
            assert!(ability.repeat_until.is_none());
            let printed = ability.triggered_definition().unwrap();
            assert!(printed.execute.as_ref().unwrap().repeat_until.is_some());
            generic_search(&r, P0);
            decide(&mut r, accept);
            if accept {
                select(&mut r, P0, vec![plains]);
            }
        }
        finish_draw(&mut r);
        for (accept, plains) in answers.into_iter().zip(plains) {
            let zone = r.state().objects[&plains].zone;
            assert_eq!(zone == Zone::Battlefield, accept);
        }
        assert_eq!(searched(&r, P0), answers.contains(&true));
    }
}

/// Old-Growth Dryads: "each opponent may search their library for a basic land card".
#[test]
fn search_offered_to_each_opponent_stays_generic() {
    let (mut s, dryads) = board("Old-Growth Dryads", "G");
    let plains = card(&mut s, P1, "Plains", Zone::Library);
    let mut r = build(s);
    r.cast(dryads).commit();
    r.advance_until_stack_empty();
    generic_search(&r, P1);
    check_answers(&r, P1, Some(plains));
}

/// Fierce Empath: "a creature card with mana value 6 or greater".
#[test]
fn trigger_search_for_a_creature_asks_the_general_question() {
    let (mut s, empath) = board("Fierce Empath", "GGG");
    let dragon = card(&mut s, P0, "Shivan Dragon", Zone::Library);
    let mut r = build(s);
    r.cast(empath).commit();
    r.advance_until_stack_empty();
    offer(&r, P0, P0, false);
    check_answers(&r, P0, Some(dragon));
}

/// Hiveheart Shaman: "a basic land card that doesn't share a land type with a land you control".
#[test]
fn restricted_basic_land_search_asks_the_general_question() {
    let mut s = setup(2, Phase::PreCombatMain);
    let shaman = card(&mut s, P0, "Hiveheart Shaman", Zone::Battlefield);
    card(&mut s, P0, "Forest", Zone::Battlefield);
    let forest = card(&mut s, P0, "Forest", Zone::Library);
    let island = card(&mut s, P0, "Island", Zone::Library);
    let mut r = build(s);
    r.advance_to_combat();
    r.declare_attackers(&[(shaman, AttackTarget::Player(P1))])
        .unwrap();
    r.advance_until_stack_empty();
    offer(&r, P0, P0, false);
    for accept in [false, true] {
        let mut branch = GameRunner::from_state(r.state().clone());
        decide(&mut branch, accept);
        assert_eq!(searched(&branch, P0), accept);
        if accept {
            // CR 701.23a: only a card that matches the description can be found.
            let WaitingFor::SearchChoice { cards, .. } = &branch.state().waiting_for else {
                panic!("{:?}", branch.state().waiting_for)
            };
            assert_eq!(*cards, [island]);
            select(&mut branch, P0, vec![island]);
        }
        finish_draw(&mut branch);
        let zone = |id| branch.state().objects[&id].zone;
        assert_eq!(zone(island) == Zone::Battlefield, accept);
        assert_eq!(zone(forest), Zone::Library);
    }
}

/// Nissa, Vastwood Seer: "a basic Forest card".
#[test]
fn typed_basic_land_search_asks_the_general_question() {
    let (mut s, nissa) = board("Nissa, Vastwood Seer", "GCC");
    card(&mut s, P0, "Island", Zone::Library);
    let mut r = build(s);
    r.cast(nissa).commit();
    r.advance_until_stack_empty();
    offer(&r, P0, P0, false);
    let forest = |id: &ObjectId| r.state().objects[id].name == "Forest";
    let forest = r.state().library_of(P0).iter().copied().find(forest);
    assert!(forest.is_some());
    check_answers(&r, P0, forest);
}

/// Boseiju, Who Endures finds "a land card with a basic land type". Dire-Strain Rampage finds
/// "up to two basic land cards" after destroying a land.
#[test]
fn printed_controller_searches_do_not_claim_one_basic_land() {
    const BOSEIJU: &str = "Boseiju, Who Endures";
    // CR 205.4c: Underground Sea has basic land types and is not a basic land.
    for (name, library) in [
        (BOSEIJU, &["Underground Sea"][..]),
        ("Dire-Strain Rampage", &["Plains", "Island"]),
    ] {
        for accept in [false, true] {
            let (mut s, source) = board(name, "RGG");
            let target = card(&mut s, P1, "City of Brass", Zone::Battlefield);
            let found: Vec<_> = library
                .iter()
                .map(|name| card(&mut s, P1, name, Zone::Library))
                .collect();
            let mut r = build(s);
            if name == BOSEIJU {
                activate(&mut r, source, 1, TargetRef::Object(target));
            } else {
                r.cast(source).target_object(target).commit();
            }
            resolve(&mut r, source);
            assert_eq!(r.state().objects[&target].zone, Zone::Graveyard);
            offer(&r, P1, P1, false);
            decide(&mut r, accept);
            if accept {
                select(&mut r, P1, found.clone());
            }
            finish_draw(&mut r);
            assert_eq!(searched(&r, P1), accept);
            for id in found {
                let zone = r.state().objects[&id].zone;
                assert_eq!(zone == Zone::Battlefield, accept);
            }
        }
    }
}

#[test]
fn delegated_search_uses_the_asked_players_library() {
    for accept in [false, true] {
        for name in [SOLEMN, PATH] {
            let (asked, viewer) = (P1, P0);
            let mut s = setup(2, Phase::PreCombatMain);
            let mind = card(&mut s, viewer, "Mindslaver", Zone::Battlefield);
            mana(&mut s, ManaType::Colorless, 4);
            let spell = card(&mut s, asked, name, Zone::Hand);
            let target = card(&mut s, asked, BEARS, Zone::Battlefield);
            for _ in 0..4 {
                card(&mut s, asked, "Plains", Zone::Battlefield);
            }
            card(&mut s, asked, "Island", Zone::Library);
            card(&mut s, asked, "Forest", Zone::Library);
            let mut r = build(s);
            activate(&mut r, mind, 0, TargetRef::Player(asked));
            resolve(&mut r, mind);
            next_main(&mut r);
            if name == PATH {
                r.cast(spell).target_object(target).commit();
            } else {
                cast(&mut r, spell);
            }
            r.advance_until_stack_empty();
            offer(&r, asked, viewer, true);
            let answer = GameAction::DecideOptionalEffect { accept };
            assert!(apply(&mut r.state().clone(), asked, answer.clone()).is_err());
            apply(r.state_mut(), viewer, answer).unwrap();
            assert_eq!(searched(&r, asked), accept);
            if accept {
                let land = r.state().library_of(asked)[0];
                assert_eq!(authorized_submitters(r.state()), [viewer]);
                select(&mut r, asked, vec![land]);
            }
            finish_draw(&mut r);
        }
    }
}

#[test]
fn remembered_search_answers_the_next_copy() {
    for answer in [AutoMayChoice::Accept, AutoMayChoice::Decline] {
        let mut s = setup(2, Phase::PreCombatMain);
        let copies = [0, 1].map(|_| card(&mut s, P0, SOLEMN, Zone::Hand));
        let land = card(&mut s, P0, "Forest", Zone::Library);
        mana(&mut s, ManaType::Colorless, 8);
        let mut r = build(s);
        r.cast(copies[0]).commit();
        r.advance_until_stack_empty();
        let v = offer(&r, P0, P0, true);
        assert_eq!(v["outcomes"][0]["remembered_label"]["type"], "AlwaysAccept");
        r.act(GameAction::DecideOptionalEffectAndRemember {
            choice: answer,
            scope: MayTriggerAutoChoiceScope::SameCard,
        })
        .unwrap();
        assert_eq!(searched(&r, P0), answer == AutoMayChoice::Accept);
        if answer == AutoMayChoice::Accept {
            select(&mut r, P0, vec![]);
        }
        finish_draw(&mut r);
        r.cast(copies[1]).commit();
        resolve(&mut r, copies[1]);
        let events = resolve(&mut r, copies[1]);
        let replayed = events.iter().any(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::SearchedLibrary,
                    player_id: P0,
                    ..
                }
            )
        });
        assert_eq!(replayed, answer == AutoMayChoice::Accept);
        if answer == AutoMayChoice::Accept {
            select(&mut r, P0, vec![land]);
        }
        finish_draw(&mut r);
    }
}

#[test]
fn saved_searches_resume_at_the_offer() {
    for (r, who) in [(solemn(&["Forest"], None), P0), (path(P1, None, false), P1)] {
        let before = offer(&r, who, who, true);
        let mut save = checkpoint(r.state());
        for legacy in [false, true] {
            if legacy {
                // Historical wait shape only, inside a current envelope.
                let wait = save["state"]["waiting_for"]["data"]
                    .as_object_mut()
                    .unwrap();
                wait.remove("source_display_name").unwrap();
            }
            let restored = restore(save.clone());
            let view = offer(&restored, who, who, true);
            assert_eq!(view["question"], before["question"]);
            check_answers(&restored, who, Some(restored.state().library_of(who)[0]));
        }
    }
}

#[test]
fn controller_search_on_an_expanded_seat_stays_generic() {
    let (mut s, spell) = board(PATH, "W");
    let target = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = build(s);
    r.cast(spell).target_object(target).commit();
    let root = r
        .state_mut()
        .stack
        .back_mut()
        .unwrap()
        .ability_mut()
        .unwrap();
    root.sub_ability.as_mut().unwrap().player_scope =
        Some(engine::types::ability::PlayerFilter::Opponent);
    r.advance_until_stack_empty();
    let head = head(r.state_mut());
    assert!(head.player_scope.is_none());
    assert_eq!((head.controller, head.scoped_player), (P1, Some(P1)));
    generic_search(&r, P1);
    check_answers(&r, P1, Some(r.state().library_of(P1)[0]));
}

#[test]
fn trigger_requires_authoritative_wait_and_matching_root() {
    let r = solemn(&["Forest"], None);
    offer(&r, P0, P0, true);
    let filtered = filter_state_for_viewer(r.state(), P0);
    let mut raw = r.state().clone();
    let WaitingFor::OptionalEffectChoice { description, .. } = &mut raw.waiting_for else {
        unreachable!()
    };
    *description = None;
    let projected = derive_filtered_views(&raw, &filtered, Some(P0));
    assert_eq!(
        json!(projected.choice_presentation)["question"]["type"],
        "Generic"
    );

    let mut changed = r.state().clone();
    let Effect::SearchLibrary { reveal, .. } = &mut head(&mut changed).effect else {
        unreachable!()
    };
    *reveal = !*reveal;
    generic_search(&GameRunner::from_state(changed), P0);
    check_answers(&r, P0, Some(r.state().library_of(P0)[0]));
}

#[test]
fn prohibited_parked_search_is_generic() {
    let (mut s, source) = board(SOLEMN, "CCCC");
    let lock = card(&mut s, P0, "Stranglehold", Zone::Battlefield);
    let mut blocked = build(s);
    blocked.cast(source).commit();
    blocked.advance_until_stack_empty();
    offer(&blocked, P0, P0, true);
    let mut copy = blocked.state().clone();
    copy.objects.get_mut(&lock).unwrap().controller = P1;
    generic_search(&GameRunner::from_state(copy), P0);
    check_answers(&blocked, P0, Some(blocked.state().library_of(P0)[0]));
}

#[test]
fn controller_search_requires_exact_operands() {
    let r = path(P0, None, false);
    offer(&r, P0, P0, true);
    for field in 0..9 {
        let mut copy = r.state().clone();
        let head = head(&mut copy);
        let Effect::SearchLibrary {
            filter: TargetFilter::Typed(t),
            count,
            target_player,
            source_zones,
            ..
        } = &mut head.effect
        else {
            unreachable!()
        };
        match field {
            0 => *count = QuantityExpr::Fixed { value: 2 },
            1 => *count = QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
            2 => t.type_filters = vec![TypeFilter::Creature],
            3 => t.properties.clear(),
            4 => source_zones.push(Zone::Hand),
            5 => *target_player = None,
            6 => head.optional_player = None,
            7 => head.repeat_for = Some(QuantityExpr::Fixed { value: 2 }),
            _ => {
                head.targets.clear();
                head.effect_context_object = None;
            }
        }
        let changed = GameRunner::from_state(copy);
        if field < 4 {
            offer(&changed, P0, P0, false);
        } else {
            generic_search(&changed, P0);
        }
    }
    check_answers(&r, P0, Some(r.state().library_of(P0)[0]));
}
