use crate::support::{left_the_game, restore, save, shared_card_db};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, shared_card_db().expect("printed cards"))
}

fn setup(s: &mut GameScenario) -> ObjectId {
    s.at_phase(Phase::PreCombatMain);
    let spell = card(s, P0, "Chaos Mutation", Zone::Hand);
    let mana = [
        ManaType::Blue,
        ManaType::Red,
        ManaType::White,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| (0..5).map(move |_| ManaUnit::new(color, spell, false, vec![])))
    .collect();
    s.with_mana_pool(P0, mana);
    spell
}

fn targets(s: &mut GameScenario) -> [ObjectId; 2] {
    [
        card(s, P1, "Grizzly Bears", Zone::Battlefield),
        card(s, P0, "Memnite", Zone::Battlefield),
    ]
}

fn library(r: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    r.state().library_of(player).iter().copied().collect()
}

fn pass_pair(r: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = r.act(GameAction::PassPriority).unwrap().events;
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    events
}

fn reveals(events: &[GameEvent]) -> Vec<(PlayerId, Vec<ObjectId>)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.clone())),
            _ => None,
        })
        .collect()
}

fn shuffles(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn done(r: &GameRunner, spell: ObjectId) {
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
}

// CR 608.2e + CR 608.2f: both reveals precede either entry. A newly
// entering Priest cannot replace its co-entrant's arrival.
#[test]
fn distinct_controllers_reveal_in_turn_order_and_enter_together() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let mut piles = Vec::new();
    for (seat, creature) in [(P0, "Containment Priest"), (P1, "Savannah Lions")] {
        piles.push(
            ["Plains", "Island", creature, "Mountain", "Forest"]
                .map(|name| card(&mut s, seat, name, Zone::Library)),
        );
    }
    let mut r = s.build();
    r.cast(spell).target_objects(&victims).commit();
    let events = pass_pair(&mut r);
    done(&r, spell);
    assert_eq!(
        reveals(&events),
        [(P0, piles[0][..3].to_vec()), (P1, piles[1][..3].to_vec())]
    );
    assert!(shuffles(&events).is_empty());
    let last_reveal = events
        .iter()
        .rposition(|e| matches!(e, GameEvent::CardsRevealed { .. }))
        .unwrap();
    let first_entry = events
        .iter()
        .position(|e| {
            matches!(
                e,
                GameEvent::ZoneChanged {
                    from: Some(Zone::Library),
                    to: Zone::Battlefield,
                    ..
                }
            )
        })
        .unwrap();
    assert!(last_reveal < first_entry);
    for victim in victims {
        assert_eq!(r.state().objects[&victim].zone, Zone::Exile);
    }
    for (seat, [a, b, hit, c, d]) in [P0, P1].into_iter().zip(piles) {
        let obj = &r.state().objects[&hit];
        assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, seat));
        let rest = library(&r, seat);
        assert_eq!(&rest[..2], &[c, d]);
        assert!(rest[2..] == [a, b] || rest[2..] == [b, a]);
    }
}

// CR 603.6a: each newcomer observes the other exactly once.
#[test]
fn both_wardens_see_the_other_enter() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let wardens = [P0, P1].map(|seat| card(&mut s, seat, "Soul Warden", Zone::Library));
    let mut r = s.build();
    let before = [P0, P1].map(|seat| r.life(seat));
    r.cast(spell).target_objects(&victims).resolve();
    done(&r, spell);
    for ((seat, warden), life) in [P0, P1].into_iter().zip(wardens).zip(before) {
        assert_eq!(r.state().objects[&warden].zone, Zone::Battlefield);
        assert_eq!(r.life(seat), life + 1);
    }
}

#[test]
fn entry_choice_defers_both_piles_through_restore() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let piles = [(P0, "Savannah Lions"), (P1, "Voice of All")].map(|(seat, name)| {
        ["Island", name, "Forest"].map(|n| card(&mut s, seat, n, Zone::Library))
    });
    let mut r = s.build();
    r.cast(spell).target_objects(&victims).commit();
    let events = pass_pair(&mut r);
    assert_eq!(
        reveals(&events),
        [(P0, piles[0][..2].to_vec()), (P1, piles[1][..2].to_vec())]
    );
    assert!(shuffles(&events).is_empty());
    for (seat, pile) in [P0, P1].into_iter().zip(piles) {
        assert_eq!(library(&r, seat).first(), Some(&pile[0]));
    }
    let loaded = GameRunner::from_state(restore(&save(&r)).expect("restore the entry batch"));
    for mut game in [r, loaded] {
        let WaitingFor::NamedChoice {
            player: P1,
            options,
            ..
        } = &game.state().waiting_for
        else {
            panic!(
                "expected Voice of All's color choice, got {:?}",
                game.state().waiting_for
            );
        };
        let choice = options.first().unwrap().clone();
        let resumed = game.act(GameAction::ChooseOption { choice }).unwrap();
        assert!(reveals(&resumed.events).is_empty());
        assert!(shuffles(&resumed.events).is_empty());
        done(&game, spell);
        for (seat, [miss, hit, deep]) in [P0, P1].into_iter().zip(piles) {
            assert_eq!(library(&game, seat), [deep, miss]);
            let obj = &game.state().objects[&hit];
            assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, seat));
        }
    }
}

#[test]
fn concession_during_entry_retires_only_the_departing_players_pile() {
    const P2: PlayerId = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    let spell = setup(&mut s);
    let [first, second] = targets(&mut s);
    let third = card(&mut s, P2, "Memnite", Zone::Battlefield);
    let piles = [
        (P0, "Savannah Lions"),
        (P1, "Voice of All"),
        (P2, "Grizzly Bears"),
    ]
    .map(|(seat, name)| ["Island", name, "Forest"].map(|n| card(&mut s, seat, n, Zone::Library)));
    let mut r = s.build();
    r.cast(spell)
        .target_objects(&[first, second, third])
        .commit();
    let mut events = pass_pair(&mut r);
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert_eq!(
        reveals(&events),
        [P0, P1, P2].map(|seat| (seat, piles[seat.0 as usize][..2].to_vec()))
    );
    // CR 614.1c + CR 104.3a: P2 can concede during P1's as-enters choice.
    let WaitingFor::NamedChoice {
        player: P1,
        options,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected Voice of All's color choice");
    };
    let choice = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case("blue"))
        .expect("blue is available")
        .clone();

    // CR 800.4a: if P1 leaves instead, their card isn't entering any more, and
    // P0 and P2 finish the instruction.
    let mut without_p1 = GameRunner::from_state(r.state().clone());
    without_p1
        .act(GameAction::Concede { player_id: P1 })
        .unwrap();
    done(&without_p1, spell);
    for id in piles[1] {
        assert!(left_the_game(without_p1.state(), id));
    }
    for (seat, [miss, hit, deep]) in [(P0, piles[0]), (P2, piles[2])] {
        assert_eq!(library(&without_p1, seat), [deep, miss]);
        let obj = &without_p1.state().objects[&hit];
        assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, seat));
    }

    r.act(GameAction::Concede { player_id: P2 }).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::NamedChoice { player: P1, .. }
    ));
    r.act(GameAction::ChooseOption { choice }).unwrap();
    done(&r, spell);
    // CR 800.4a: P2's cards leave the game, so neither the pending hit nor the
    // deferred miss can return.
    assert!(library(&r, P2).is_empty());
    for id in piles[2] {
        assert!(left_the_game(r.state(), id));
    }
    // CR 608.2c + CR 110.2a: both surviving players finish the instruction.
    assert_eq!(
        r.state().objects[&piles[1][1]].chosen_color(),
        Some(ManaColor::Blue)
    );
    for (seat, [miss, hit, deep]) in [P0, P1].into_iter().zip(piles) {
        assert_eq!(library(&r, seat), [deep, miss]);
        let obj = &r.state().objects[&hit];
        assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, seat));
    }
}

#[test]
fn shared_library_hits_enter_under_each_revealing_players_control() {
    let mut s = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let hits = ["Savannah Lions", "Grizzly Bears"].map(|n| card(&mut s, P0, n, Zone::Library));
    let mut r = s.build();
    assert_eq!(library(&r, P1), hits);
    for hit in hits {
        assert_eq!(r.state().objects[&hit].owner, P0);
    }
    let result = r.cast(spell).target_objects(&victims).resolve();
    let shown = reveals(result.events());
    done(&r, spell);
    // CR 608.2f: the active player reveals first, though their creature was
    // targeted second.
    assert_eq!(shown, [(P0, vec![hits[0]]), (P1, vec![hits[1]])]);
    // CR 110.2a: the player putting each card onto the battlefield controls it.
    for (seat, hit) in [P0, P1].into_iter().zip(hits) {
        let obj = &r.state().objects[&hit];
        assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, seat));
    }
}

// CR 608.2h: read control immediately before exile.
#[test]
fn stolen_creature_uses_last_controller() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
    let [stolen, _] = targets(&mut s);
    let other = card(&mut s, P1, "Memnite", Zone::Battlefield);
    let hits = [P0, P1].map(|seat| card(&mut s, seat, "Savannah Lions", Zone::Library));
    let mut r = s.build();
    r.cast(steal).target_object(stolen).resolve();
    assert_eq!(r.state().objects[&stolen].controller, P0);
    let result = r.cast(spell).target_objects(&[other, stolen]).resolve();
    assert_eq!(
        reveals(result.events()),
        [(P0, vec![hits[0]]), (P1, vec![hits[1]])]
    );
    done(&r, spell);
    for id in [other, stolen] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
    for hit in hits {
        assert_eq!(r.state().objects[&hit].zone, Zone::Battlefield);
    }
}

// CR 111.8: the token counts before it ceases to exist.
#[test]
fn exiled_token_contributes_a_reveal() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let hit = card(&mut s, P0, "Savannah Lions", Zone::Library);
    let mut r = s.build();
    r.cast(alarm).resolve();
    let token = *r
        .state()
        .battlefield
        .iter()
        .find(|id| r.state().objects[*id].is_token)
        .unwrap();
    r.cast(spell).target_object(token).resolve();
    done(&r, spell);
    assert!(!r.state().battlefield.contains(&token));
    assert_eq!(r.state().objects[&hit].zone, Zone::Battlefield);
}

// CR 608.2b: an illegal target contributes no exile or reveal.
#[test]
fn only_legal_targets_contribute() {
    for all_illegal in [false, true] {
        let mut s = GameScenario::new();
        let spell = setup(&mut s);
        let [removed, legal] = targets(&mut s);
        let bounce = card(&mut s, P0, "Unsummon", Zone::Hand);
        let hits = [P0, P1].map(|seat| card(&mut s, seat, "Savannah Lions", Zone::Library));
        let mut r = s.build();
        let victims = [removed, legal];
        r.cast(spell)
            .target_objects(&victims[..if all_illegal { 1 } else { 2 }])
            .commit();
        r.cast(bounce).target_object(removed).commit();
        r.resolve_top();
        assert_eq!(r.state().objects[&removed].zone, Zone::Hand);
        assert_eq!(r.state().stack.len(), 1);
        let events = pass_pair(&mut r);
        done(&r, spell);
        assert_eq!(library(&r, P1), [hits[1]]);
        if all_illegal {
            assert!(events.iter().any(|e| matches!(e, GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::AllTargetsIllegal } if *object_id==spell)));
            assert!(reveals(&events).is_empty());
        } else {
            assert_eq!(reveals(&events), [(P0, vec![hits[0]])]);
            assert_eq!(r.state().objects[&legal].zone, Zone::Exile);
            assert_eq!(r.state().objects[&hits[0]].zone, Zone::Battlefield);
        }
    }
}

// CR 115.6: choosing no targets still resolves the spell.
#[test]
fn zero_targets_resolves_without_revealing() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let hit = card(&mut s, P0, "Savannah Lions", Zone::Library);
    let mut r = s.build();
    let result = r.cast(spell).resolve();
    assert!(result.events().iter().any(|e| matches!(e, GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved } if *object_id==spell)));
    assert!(reveals(result.events()).is_empty());
    done(&r, spell);
    assert_eq!(library(&r, P0), [hit]);
    for id in victims {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
}

#[test]
fn second_target_must_have_another_controller() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let [first, legal] = targets(&mut s);
    let illegal = card(&mut s, P1, "Savannah Lions", Zone::Battlefield);
    let mut r = s.build();
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let choose = |id| GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    };
    r.act(choose(first)).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    assert!(r.act(choose(illegal)).is_err());
    r.act(choose(legal)).unwrap();
}

// CR 903.9a + CR 704.4: the command-zone choice follows resolution.
#[test]
fn commander_counts_before_the_command_zone_choice() {
    let mut s = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    let spell = setup(&mut s);
    let commander = card(&mut s, P0, "Isamaru, Hound of Konda", Zone::Hand);
    s.with_commander(commander);
    let hit = card(&mut s, P0, "Savannah Lions", Zone::Library);
    let mut r = s.build();
    r.cast(commander).resolve();
    assert_eq!(r.state().objects[&commander].zone, Zone::Battlefield);
    r.cast(spell).target_object(commander).commit();
    pass_pair(&mut r);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::CommanderZoneChoice { player:P0, commander_id, current_zone:Zone::Exile } if commander_id == commander)
    );
    assert_eq!(r.state().objects[&hit].zone, Zone::Battlefield);
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    done(&r, spell);
    assert_eq!(r.state().objects[&commander].zone, Zone::Command);
}

#[test]
fn exhausted_library_still_bottoms_its_whole_pile() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    let misses = ["Island", "Forest"].map(|n| card(&mut s, P1, n, Zone::Library));
    let hit = card(&mut s, P0, "Savannah Lions", Zone::Library);
    let mut r = s.build();
    let before = misses.map(|id| r.state().objects[&id].incarnation);
    let result = r.cast(spell).target_objects(&victims).resolve();
    assert_eq!(
        reveals(result.events()),
        [(P0, vec![hit]), (P1, misses.to_vec())]
    );
    assert!(shuffles(result.events()).is_empty());
    done(&r, spell);
    assert_eq!(r.state().objects[&hit].zone, Zone::Battlefield);
    let rest = library(&r, P1);
    assert_eq!(rest.len(), 2);
    // CR 701.20d: the reorder retires both reveals even if the order repeats.
    for (id, old) in misses.into_iter().zip(before) {
        assert!(rest.contains(&id));
        assert_ne!(r.state().objects[&id].incarnation, old);
    }
}

// CR 101.2 + CR 701.20b: a blocked hit stays in the library and ends the reveal.
#[test]
fn cage_blocks_the_hit_without_extending_the_reveal() {
    let mut s = GameScenario::new();
    let spell = setup(&mut s);
    let victims = targets(&mut s);
    card(&mut s, P0, "Grafdigger's Cage", Zone::Battlefield);
    let piles = [P0, P1].map(|seat| {
        ["Island", "Savannah Lions", "Grizzly Bears"].map(|n| card(&mut s, seat, n, Zone::Library))
    });
    let mut r = s.build();
    let result = r.cast(spell).target_objects(&victims).resolve();
    assert_eq!(
        reveals(result.events()),
        [(P0, piles[0][..2].to_vec()), (P1, piles[1][..2].to_vec())]
    );
    done(&r, spell);
    for (seat, [miss, hit, deep]) in [P0, P1].into_iter().zip(piles) {
        assert_eq!(library(&r, seat), [hit, deep, miss]);
    }
}

#[test]
fn single_target_reveals_still_use_the_opponents_library() {
    for name in ["Polymorph", "Transmogrify", "Proteus Staff"] {
        let mut s = GameScenario::new();
        setup(&mut s);
        let staff = name == "Proteus Staff";
        let source = card(
            &mut s,
            P0,
            name,
            if staff { Zone::Battlefield } else { Zone::Hand },
        );
        let victim = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let hit = card(&mut s, P1, "Savannah Lions", Zone::Library);
        let untouched = card(&mut s, P0, "Memnite", Zone::Library);
        let mut r = s.build();
        if staff {
            r.activate(source, 0).target_object(victim).resolve();
        } else {
            r.cast(source).target_object(victim).resolve();
        }
        assert_eq!(r.state().objects[&hit].zone, Zone::Battlefield, "{name}");
        assert_eq!(r.state().objects[&hit].controller, P1, "{name}");
        assert_eq!(library(&r, P0), [untouched], "{name}");
        assert!(r.state().stack.is_empty());
    }
}
