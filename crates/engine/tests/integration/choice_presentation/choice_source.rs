use super::*;
use engine::game::derived_views::{derive_filtered_views, ChoiceSourceView};
use engine::types::counter::CounterType;
use kicker::{board, pool};

fn named(name: &str, id: ObjectId) -> Option<ChoiceSourceView> {
    Some(ChoiceSourceView {
        name: name.into(),
        object_id: Some(id),
    })
}

fn picker(r: &GameRunner, prompt: &str, seat: PlayerId, expected: Option<ChoiceSourceView>) {
    let s = r.state();
    assert_eq!(s.waiting_for.variant_name(), prompt, "{:?}", s.waiting_for);
    assert_eq!(authorized_submitters(s), vec![seat]);
    let filtered = filter_state_for_viewer(s, seat);
    assert_eq!(
        derive_filtered_views(s, &filtered, Some(seat)).choice_source,
        expected
    );
    for viewer in std::iter::once(None).chain(s.players.iter().map(|p| Some(p.id))) {
        let payload = wire(s, viewer);
        let wanted = expected
            .as_ref()
            .filter(|_| viewer == Some(seat))
            .map(|v| json!(v));
        assert_eq!(
            payload["derived"].get("choice_source"),
            wanted.as_ref(),
            "{viewer:?}"
        );
    }
}

fn pick(r: &mut GameRunner, cards: &[ObjectId]) {
    r.act(GameAction::SelectCards {
        cards: cards.to_vec(),
    })
    .unwrap();
}

fn finished(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(wire(r.state(), Some(P0))["derived"]
        .get("choice_source")
        .is_none());
}

fn saved_pick(r: &mut GameRunner, prompt: &str, name: &str, id: ObjectId, pick_id: ObjectId) {
    let mut loaded = restore(checkpoint(r.state()));
    for game in [r, &mut loaded] {
        picker(game, prompt, P0, named(name, id));
        pick(game, &[pick_id]);
        finished(game);
        assert_eq!(
            game.state().objects[&pick_id].zone,
            if prompt == "SearchChoice" {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
    }
}

#[test]
fn chapters() {
    for (name, owner, prompt) in [
        ("Fable of the Mirror-Breaker", P0, "DiscardChoice"),
        ("Elspeth's Nightmare", P1, "RevealChoice"),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::Draw)
            .with_library_top(P0, &["Forest", "Island"]);
        let saga = card(&mut s, P0, name, Zone::Battlefield);
        let discard = card(&mut s, owner, "Shock", Zone::Hand);
        card(&mut s, owner, "Lightning Bolt", Zone::Hand);
        let mut r = build(s);
        r.pass_both_players();
        r.resolve_top();
        if owner == P0 {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            decide(&mut r, true);
            saved_pick(&mut r, prompt, name, saga, discard);
        } else {
            picker(&r, prompt, P0, named(name, saga));
            pick(&mut r, &[discard]);
            finished(&r);
            assert_eq!(r.state().objects[&discard].zone, Zone::Graveyard);
        }
    }
}

#[test]
fn search_and_cleanup() {
    let name = "Rampant Growth";
    let (mut s, spell) = board(name, "CG");
    let land = card(&mut s, P0, "Island", Zone::Library);
    let hand: Vec<_> = (0..8)
        .map(|_| card(&mut s, P0, "Forest", Zone::Hand))
        .collect();
    let mut r = build(s);
    r.cast(spell).resolve();
    saved_pick(&mut r, "SearchChoice", name, spell, land);
    advance_to_end_without_attacks(&mut r);
    r.pass_both_players();
    picker(&r, "DiscardToHandSize", P0, None);
    pick(&mut r, &hand[..1]);
    finished(&r);
    assert_eq!(r.state().objects[&hand[0]].zone, Zone::Graveyard);
}

#[test]
fn opposing_chooser() {
    for (name, budget, prompt) in [
        ("Path to Exile", "W", "SearchChoice"),
        ("Diabolic Edict", "CB", "EffectZoneChoice"),
    ] {
        let (mut s, spell) = board(name, budget);
        let victim = card(&mut s, P1, "Memnite", Zone::Battlefield);
        let other = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let land = card(&mut s, P1, "Island", Zone::Library);
        let mut r = build(s);
        let (chosen, zone) = if prompt == "SearchChoice" {
            r.cast(spell)
                .target_object(victim)
                .accept_optional()
                .resolve();
            (land, Zone::Battlefield)
        } else {
            r.cast(spell).target_player(P1).resolve();
            (other, Zone::Graveyard)
        };
        picker(&r, prompt, P1, named(name, spell));
        pick(&mut r, &[chosen]);
        finished(&r);
        assert_eq!(r.state().objects[&chosen].zone, zone);
    }
}

#[test]
fn concession_returns_search() {
    let agent = PlayerId(2);
    let name = "Rampant Growth";
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, agent, "Opposition Agent", Zone::Battlefield);
    let spell = card(&mut s, P0, name, Zone::Hand);
    let land = card(&mut s, P0, "Forest", Zone::Library);
    pool(&mut s, P0, "CG");
    let mut r = build(s);
    r.cast(spell).resolve();
    picker(&r, "SearchChoice", agent, named(name, spell));
    r.act(GameAction::Concede { player_id: agent }).unwrap();
    picker(&r, "SearchChoice", P0, named(name, spell));
    pick(&mut r, &[land]);
    finished(&r);
    assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
}

#[test]
fn successive_pickers() {
    for (name, budget) in [("Infernal Tutor", "CB"), ("Cultivate", "CCG")] {
        let (mut s, spell) = board(name, budget);
        let show = card(&mut s, P0, "Island", Zone::Hand);
        card(&mut s, P0, "Shock", Zone::Hand);
        let first = card(&mut s, P0, "Island", Zone::Library);
        let second = card(&mut s, P0, "Forest", Zone::Library);
        let mut r = build(s);
        r.cast(spell).resolve();
        if name == "Infernal Tutor" {
            picker(&r, "ChooseFromZoneChoice", P0, named(name, spell));
            pick(&mut r, &[show]);
            picker(&r, "SearchChoice", P0, named(name, spell));
        } else {
            picker(&r, "SearchChoice", P0, named(name, spell));
            pick(&mut r, &[first, second]);
            picker(&r, "SearchPartitionChoice", P0, None);
        }
        pick(&mut r, &[first]);
        finished(&r);
        assert_eq!(
            r.state().objects[&first].zone,
            if name == "Infernal Tutor" {
                Zone::Hand
            } else {
                Zone::Battlefield
            }
        );
    }
}

#[test]
fn replacement_search() {
    let name = "Cleansing Wildfire";
    let (mut s, spell) = board(name, "CR");
    let destroy = card(&mut s, P0, "Forest", Zone::Battlefield);
    let land = card(&mut s, P0, "Island", Zone::Library);
    let find = card(&mut s, P0, "Shock", Zone::Library);
    let ascension = card(&mut s, P0, "Archmage Ascension", Zone::Battlefield);
    s.with_counter(ascension, CounterType::Generic("quest".into()), 6);
    let mut r = build(s);
    r.cast(spell)
        .target_object(destroy)
        .accept_optional()
        .resolve();
    picker(&r, "SearchChoice", P0, named(name, spell));
    pick(&mut r, &[land]);
    assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert_eq!(r.state().resolving_stack_entry.as_ref().unwrap().id, spell);
    picker(&r, "SearchChoice", P0, None);
    pick(&mut r, &[find]);
    finished(&r);
    assert_eq!(r.state().objects[&find].zone, Zone::Hand);
}

#[test]
fn departed_trigger() {
    let name = "Solemn Simulacrum";
    let (mut s, source) = board(name, "CCCCR");
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    let land = card(&mut s, P0, "Island", Zone::Library);
    let mut r = build(s);
    r.cast(source).commit();
    r.pass_both_players();
    assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
    assert_eq!(r.state().stack.len(), 1);
    r.cast(bolt).target_object(source).commit();
    r.pass_both_players();
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
    for accept in [false, true] {
        r.pass_both_players();
        assert_eq!(choice(&r, P0)["source"]["name"], name);
        decide(&mut r, accept);
    }
    picker(
        &r,
        "SearchChoice",
        P0,
        Some(ChoiceSourceView {
            name: name.into(),
            object_id: None,
        }),
    );
    pick(&mut r, &[land]);
    finished(&r);
    assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
}

fn activate(r: &mut GameRunner, source_id: ObjectId) {
    r.act(GameAction::ActivateAbility {
        source_id,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
}

#[test]
fn granted_activation() {
    for face_down in [true, false] {
        let (mut s, aura) = board("Hard Cover", "CCCU");
        let creature = if face_down {
            card(&mut s, P0, "Willbender", Zone::Hand)
        } else {
            card(&mut s, P0, "Grizzly Bears", Zone::Battlefield)
        };
        let discard = card(&mut s, P0, "Shock", Zone::Hand);
        card(&mut s, P0, "Island", Zone::Library);
        let mut r = build(s);
        if face_down {
            r.act(GameAction::PlayFaceDown {
                object_id: creature,
                card_id: r.state().objects[&creature].card_id,
            })
            .unwrap();
            r.resolve_top();
        }
        r.cast(aura).target_object(creature).resolve();
        advance_to_next_p0_turn(&mut r);
        activate(&mut r, creature);
        r.resolve_top();
        let expected = if face_down {
            None
        } else {
            named("Grizzly Bears", creature)
        };
        picker(&r, "DiscardChoice", P0, expected);
        pick(&mut r, &[discard]);
        finished(&r);
        assert_eq!(r.state().objects[&discard].zone, Zone::Graveyard);
    }
}

#[test]
fn scoped_search() {
    let name = "Scheming Symmetry";
    let (mut s, spell) = board(name, "B");
    let picks = [P0, P1].map(|seat| (seat, card(&mut s, seat, "Island", Zone::Library)));
    let mut r = build(s);
    r.cast(spell).target_players(&[P1, P0]).resolve();
    for (seat, chosen) in picks {
        picker(&r, "SearchChoice", seat, named(name, spell));
        pick(&mut r, &[chosen]);
    }
    finished(&r);
    assert!(r.state().pending_scoped_library_search.is_none());
    for (seat, chosen) in picks {
        assert_eq!(r.state().library_of(seat).front(), Some(&chosen));
    }
}

#[test]
fn sacrificed_activation() {
    for copy in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let elder = card(&mut s, P0, "Sakura-Tribe Elder", Zone::Battlefield);
        let clone = card(&mut s, P0, "Clone", Zone::Hand);
        let land = card(&mut s, P0, "Forest", Zone::Library);
        pool(&mut s, P0, "CCCU");
        let mut r = build(s);
        let source = if copy {
            r.cast(clone).commit();
            r.resolve_top();
            choose_clone_donor(&mut r, elder);
            clone
        } else {
            elder
        };
        assert_eq!(r.state().objects[&source].name, "Sakura-Tribe Elder");
        activate(&mut r, source);
        r.resolve_top();
        assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
        if copy {
            assert_eq!(r.state().objects[&source].name, "Clone");
        }
        picker(&r, "SearchChoice", P0, None);
        pick(&mut r, &[land]);
        finished(&r);
        assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
    }
}

fn attack(r: &mut GameRunner, attacker: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(r.state().stack.back().unwrap().source_id, attacker);
}

#[test]
fn look_at_cards() {
    for (name, zone) in [
        ("Impulse", Zone::Hand),
        ("Harper Recruiter", Zone::Battlefield),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = card(&mut s, P0, name, zone);
        let wizard = card(&mut s, P0, "Willbender", Zone::Library);
        card(&mut s, P0, "Forest", Zone::Library);
        pool(&mut s, P0, "CU");
        let mut r = build(s);
        if zone == Zone::Hand {
            r.cast(source).resolve();
        } else {
            attack(&mut r, source);
            r.resolve_top();
        }
        picker(&r, "DigChoice", P0, named(name, source));
        pick(&mut r, &[wizard]);
        finished(&r);
        assert_eq!(r.state().objects[&wizard].zone, Zone::Hand);
    }
}

#[test]
fn nameless_attacker() {
    for response in [None, Some("turn up"), Some("destroy")] {
        let (mut s, aura) = board("Eldrazi Conscription", "CCCCCCCCCCC");
        let attacker = card(&mut s, P0, "Willbender", Zone::Hand);
        let murder = card(&mut s, P0, "Murder", Zone::Hand);
        for land in ["Island", "Swamp", "Swamp"] {
            card(&mut s, P0, land, Zone::Battlefield);
        }
        let lands: Vec<_> = (0..3)
            .map(|_| card(&mut s, P1, "Forest", Zone::Battlefield))
            .collect();
        let mut r = build(s);
        r.act(GameAction::PlayFaceDown {
            object_id: attacker,
            card_id: r.state().objects[&attacker].card_id,
        })
        .unwrap();
        r.resolve_top();
        r.cast(aura).target_object(attacker).resolve();
        advance_to_next_p0_turn(&mut r);
        attack(&mut r, attacker);
        assert!(r.state().objects[&attacker].name.is_empty());
        if let Some(action) = response {
            if action == "destroy" {
                r.cast(murder).target_object(attacker).commit();
                r.resolve_top();
                assert_eq!(r.state().objects[&attacker].zone, Zone::Graveyard);
            } else {
                r.act(GameAction::TurnFaceUp {
                    object_id: attacker,
                    x: Some(0),
                })
                .unwrap();
            }
            assert_eq!(r.state().objects[&attacker].name, "Willbender");
        }
        r.advance_until_stack_empty();
        picker(&r, "EffectZoneChoice", P1, None);
        pick(&mut r, &lands[1..]);
        finished(&r);
        assert_eq!(r.state().objects[&lands[1]].zone, Zone::Graveyard);
    }
}

#[test]
fn entry_reveal_and_replacement() {
    let (mut s, spell) = board("Reanimate", "B");
    let mare = card(&mut s, P0, "Diamond Mare", Zone::Graveyard);
    let mut r = build(s);
    r.cast(spell).target_object(mare).resolve();
    picker(&r, "NamedChoice", P0, None);
    r.act(GameAction::ChooseOption {
        choice: "Blue".into(),
    })
    .unwrap();
    finished(&r);
    assert_eq!(r.state().objects[&mare].zone, Zone::Battlefield);

    let (mut s, artifact) = board("Memnite", "");
    let worker = card(&mut s, P0, "Metalworker", Zone::Battlefield);
    let mut r = build(s);
    activate(&mut r, worker);
    picker(&r, "RevealChoice", P0, None);
    pick(&mut r, &[artifact]);
    finished(&r);
    assert!(r.state().objects[&worker].tapped);

    let (mut s, walker) = board("Merfolk Branchwalker", "CG");
    card(&mut s, P0, "Twists and Turns", Zone::Battlefield);
    let mut r = build(s);
    r.cast(walker).commit();
    r.advance_until_stack_empty();
    picker(&r, "ScryChoice", P0, None);
    let WaitingFor::ScryChoice { cards, .. } = &r.state().waiting_for else {
        unreachable!()
    };
    let land = cards[0];
    pick(&mut r, &[land]);
    finished(&r);
    assert_eq!(r.state().objects[&land].zone, Zone::Hand);
}
