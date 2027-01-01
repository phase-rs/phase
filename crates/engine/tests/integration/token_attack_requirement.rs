//! CR 508.1d: a creation instruction can designate a different player for each batch.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::{create_planar_deck_card, create_scheme_deck_card};
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::planechase::{reveal_starting_plane, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ContinuousModification, Duration, EffectKind, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AttackTargetChoicePurpose, GameRng, PersistedGameState, PersistedRestoreFinalization,
    ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{RequiredDefender, StaticMode};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const FLOCKING: &str = "Furygale Flocking";
const CITY: &str = "City of the Daleks";
const GIFT: &str = "For Each of You, a Gift";
const ALLENAL: &str = "Queen Allenal of Ruadach";
const LIVES: &str = "Parallel Lives";
const HALF: &str = "Halving Season";
const CHATTERFANG: &str = "Chatterfang, Squirrel General";
const VISITATION: &str = "Divine Visitation";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, shared_card_db().unwrap())
}

fn libraries(s: &mut GameScenario, players: u8) {
    for seat in 0..players {
        s.with_library_top(PlayerId(seat), &["Grizzly Bears"; 12]);
    }
}

fn mana(r: &mut GameRunner, color: ManaType, count: usize) {
    for _ in 0..count {
        r.state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
            .unwrap();
    }
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn tokens(r: &GameRunner, name: &str) -> Vec<ObjectId> {
    let mut ids: Vec<_> = r
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.name == name)
        .map(|obj| obj.id)
        .collect();
    ids.sort();
    ids
}

fn assigned(r: &GameRunner, id: ObjectId, source: ObjectId, duration: Duration) -> PlayerId {
    let mut players = r
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|ce| ce.affected == TargetFilter::SpecificObject { id })
        .flat_map(|ce| {
            ce.modifications.iter().filter_map(move |m| {
                let ContinuousModification::AddStaticMode {
                    mode:
                        StaticMode::MustAttackDefender {
                            defender: RequiredDefender::Fixed { player },
                        },
                } = m
                else {
                    return None;
                };
                Some((ce, *player))
            })
        });
    let (ce, player) = players.next().expect("a designated player");
    assert!(players.next().is_none(), "only one requirement per entrant");
    assert_eq!((ce.source_id, ce.controller), (source, P0));
    assert_eq!(ce.duration, duration);
    player
}

fn no_requirement(r: &GameRunner, id: ObjectId) {
    assert!(r.state().objects[&id].is_token);
    assert!(!r.state().transient_continuous_effects.iter().any(|ce| {
        ce.affected == TargetFilter::SpecificObject { id }
            && ce.modifications.iter().any(|m| {
                matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::MustAttackDefender { .. }
                    }
                )
            })
    }));
}

fn assignments(r: &GameRunner, ids: &[ObjectId], source: ObjectId) -> Vec<PlayerId> {
    let mut players: Vec<_> = ids
        .iter()
        .map(|&id| {
            assert!(r.state().objects[&id].has_keyword(&Keyword::Haste));
            assigned(r, id, source, Duration::UntilEndOfTurn)
        })
        .collect();
    players.sort();
    players
}

fn flocking_board() -> (GameScenario, ObjectId) {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    libraries(&mut s, 3);
    let spell = card(&mut s, P0, FLOCKING, Zone::Hand);
    (s, spell)
}

fn cast_flocking(r: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    mana(r, ManaType::Red, 10);
    r.cast(spell)
        .commit()
        .stop_at_optional()
        .resolve()
        .events()
        .to_vec()
}

fn advance(r: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..300 {
        if r.state().active_player == player && r.state().phase == phase {
            return;
        }
        let action = match r.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            // CR 805.6a: the opposing team chooses the order of its draws.
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
            _ => GameAction::PassPriority,
        };
        r.act(action).unwrap();
    }
    panic!("did not reach {phase:?} for {player:?}");
}

#[test]
fn flocking_requires_the_player_and_expires_at_cleanup() {
    let (mut s, spell) = flocking_board();
    let walker = card(&mut s, P1, "Jace Beleren", Zone::Battlefield);
    let mut r = s.build();
    let events = cast_flocking(&mut r, spell);
    settled(&r);
    // CR 701.7a: both pairs are produced by one instruction.
    assert_eq!(
        events
            .iter()
            .filter(|ev| matches!(
                ev,
                GameEvent::EffectResolved {
                    kind: EffectKind::Token,
                    ..
                }
            ))
            .count(),
        1
    );
    let ids = tokens(&r, "Elemental Token");
    assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2]);
    let attacks: Vec<_> = ids
        .iter()
        .map(|&id| {
            let obj = &r.state().objects[&id];
            assert_eq!(
                (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
                (Some(3), Some(3))
            );
            assert!(obj.has_keyword(&Keyword::Flying));
            (
                id,
                AttackTarget::Player(assigned(&r, id, spell, Duration::UntilEndOfTurn)),
            )
        })
        .collect();
    r.advance_to_combat();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    // CR 508.1b + CR 508.1d: a planeswalker is a distinct defender.
    let index = attacks
        .iter()
        .position(|(_, d)| *d == AttackTarget::Player(P1))
        .unwrap();
    for wrong in [AttackTarget::Player(P2), AttackTarget::Planeswalker(walker)] {
        let mut bad = attacks.clone();
        bad[index].1 = wrong;
        assert!(r.declare_attackers(&bad).is_err());
    }
    assert!(r.declare_attackers(&attacks[1..]).is_err());
    r.declare_attackers(&attacks).unwrap();
    advance(&mut r, P1, Phase::PreCombatMain);
    // CR 611.2a: both temporary effects have ended.
    for id in ids {
        no_requirement(&r, id);
        assert!(!r.state().objects[&id].has_keyword(&Keyword::Haste));
    }
}

#[test]
fn flocking_creates_a_pair_for_each_opposing_head() {
    let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    s.at_phase(Phase::PreCombatMain);
    libraries(&mut s, 4);
    let spell = card(&mut s, P0, FLOCKING, Zone::Hand);
    let mut r = s.build();
    cast_flocking(&mut r, spell);
    settled(&r);
    // CR 102.3: P1 is a teammate, while P2 and P3 are separate opponents.
    assert_eq!(
        assignments(&r, &tokens(&r, "Elemental Token"), spell),
        [P2, P2, P3, P3]
    );
}

#[test]
fn a_departed_defender_frees_only_its_own_pair() {
    let (s, spell) = flocking_board();
    let mut r = s.build();
    cast_flocking(&mut r, spell);
    settled(&r);
    let ids = tokens(&r, "Elemental Token");
    assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2]);
    let (free, bound): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .partition(|&id| assigned(&r, id, spell, Duration::UntilEndOfTurn) == P1);
    apply(r.state_mut(), P1, GameAction::Concede { player_id: P1 }).unwrap();
    assert!(r.state().players[1].is_eliminated);
    r.advance_to_combat();
    // CR 508.1d: one free token stays home and the other attacks elsewhere.
    let mut attacks = vec![
        (free[0], AttackTarget::Player(P2)),
        (bound[0], AttackTarget::Player(P2)),
    ];
    assert!(r.declare_attackers(&attacks).is_err());
    attacks.push((bound[1], AttackTarget::Player(P2)));
    r.declare_attackers(&attacks).unwrap();
}

// CR 616.1: the affected player chooses the first material replacement.
fn order(r: &mut GameRunner, first: &str, other: &str) {
    let WaitingFor::ReplacementChoice {
        player,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected order choice: {:?}", r.state().waiting_for)
    };
    assert_eq!(*player, P0);
    assert!(candidates.iter().any(|c| c.source_name == other));
    let index = candidates
        .iter()
        .position(|c| c.source_name == first)
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
}

#[test]
fn doubled_appended_and_substituted_tokens_keep_their_player() {
    for (replacements, expected) in [
        (&[LIVES][..], &[("Elemental Token", 4)][..]),
        (
            &[CHATTERFANG][..],
            &[("Elemental Token", 2), ("Squirrel Token", 2)][..],
        ),
        (&[VISITATION][..], &[("Angel Token", 2)][..]),
        (&[CHATTERFANG, VISITATION][..], &[("Angel Token", 4)][..]),
    ] {
        let (mut s, spell) = flocking_board();
        for name in replacements {
            card(&mut s, P0, name, Zone::Battlefield);
        }
        let mut r = s.build();
        cast_flocking(&mut r, spell);
        if replacements.len() == 2 {
            order(&mut r, CHATTERFANG, VISITATION);
        }
        r.advance_until_stack_empty();
        settled(&r);
        // CR 614.6: each modified batch keeps the creating instruction.
        for &(name, n) in expected {
            let ids = tokens(&r, name);
            assert_eq!(
                assignments(&r, &ids, spell),
                [vec![P1; n], vec![P2; n]].concat()
            );
        }
    }
}

fn reload(r: &mut GameRunner) {
    let json = serde_json::to_string(&PersistedGameState::capture(r.state().clone())).unwrap();
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            engine::game::rehydrate_game_from_card_db_with_finalization(
                state,
                shared_card_db().unwrap(),
                engine::game::CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .unwrap();
    *r = GameRunner::from_state(state);
}

fn creations_finished(events: &[GameEvent], source: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::Token, source_id, .. }
                    if *source_id == source
            )
        })
        .count()
}

fn no_effect_on_a_missing_object(r: &GameRunner) {
    assert!(!r
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| matches!(
            effect.affected,
            TargetFilter::SpecificObject { id } if !r.state().objects.contains_key(&id)
        )));
}

fn assert_ledger(r: &GameRunner, ids: &[ObjectId]) {
    let mut ledger = r.state().last_created_token_ids.clone();
    ledger.sort();
    assert_eq!(ledger, ids);
}

fn required_defender_prompt(r: &GameRunner, players: &[PlayerId]) -> ObjectId {
    required_defender_prompt_for(r, P0, players)
}

fn required_defender_prompt_for(
    r: &GameRunner,
    chooser: PlayerId,
    players: &[PlayerId],
) -> ObjectId {
    let WaitingFor::EntryAttackTargetChoice {
        player,
        object_id,
        valid_targets,
        purpose: AttackTargetChoicePurpose::MustAttack,
    } = &r.state().waiting_for
    else {
        panic!(
            "expected a required defender choice: {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(
        valid_targets,
        &players
            .iter()
            .copied()
            .map(AttackTarget::Player)
            .collect::<Vec<_>>()
    );
    let token = &r.state().objects[object_id];
    assert_eq!(*player, chooser);
    assert_eq!(token.controller, chooser);
    assert!(!token.has_keyword(&Keyword::Haste));
    no_requirement(r, *object_id);
    *object_id
}

fn choose_defender(player: PlayerId) -> GameAction {
    GameAction::ChooseEntryAttackTarget {
        target: AttackTarget::Player(player),
    }
}

#[test]
fn allenals_soldier_must_attack_the_chosen_opponent() {
    let (mut s, spell) = flocking_board();
    card(&mut s, P0, ALLENAL, Zone::Battlefield);
    let mut r = s.build();
    let mut events = cast_flocking(&mut r, spell);
    assert_eq!(creations_finished(&events, spell), 0);
    let soldier = required_defender_prompt(&r, &[P1, P2]);
    assert_eq!(tokens(&r, "Soldier Token"), [soldier]);
    let elements = tokens(&r, "Elemental Token");
    assert_eq!(elements.len(), 4);
    assert!(r.act(choose_defender(P0)).is_err());
    reload(&mut r);
    assert_eq!(required_defender_prompt(&r, &[P1, P2]), soldier);
    events.extend(r.act(choose_defender(P2)).unwrap().events);
    settled(&r);
    assert_eq!(creations_finished(&events, spell), 1);
    let resolved: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let GameEvent::EffectResolved {
                kind, source_id, ..
            } = event
            else {
                return None;
            };
            (*source_id == spell).then_some(*kind)
        })
        .collect();
    assert_eq!(resolved, [EffectKind::Token, EffectKind::GenericEffect]);
    assert_eq!(assignments(&r, &[soldier], spell), [P2]);
    assert_eq!(assignments(&r, &elements, spell), [P1, P1, P2, P2]);
    let mut attacks: Vec<_> = elements
        .iter()
        .map(|&id| {
            (
                id,
                AttackTarget::Player(assigned(&r, id, spell, Duration::UntilEndOfTurn)),
            )
        })
        .collect();
    r.advance_to_combat();
    // CR 508.1d: all five requirements can be obeyed together.
    assert!(r.declare_attackers(&attacks).is_err());
    attacks.push((soldier, AttackTarget::Player(P2)));
    for (index, &(_, target)) in attacks.iter().enumerate() {
        let mut wrong = attacks.clone();
        wrong[index].1 = AttackTarget::Player(if target == AttackTarget::Player(P1) {
            P2
        } else {
            P1
        });
        assert!(r.declare_attackers(&wrong).is_err());
    }
    r.declare_attackers(&attacks).unwrap();
}

#[test]
fn doubled_soldiers_choose_independently() {
    let (mut s, spell) = flocking_board();
    for name in [ALLENAL, LIVES] {
        card(&mut s, P0, name, Zone::Battlefield);
    }
    let mut r = s.build();
    cast_flocking(&mut r, spell);
    order(&mut r, ALLENAL, LIVES);
    let first = required_defender_prompt(&r, &[P1, P2]);
    r.act(choose_defender(P2)).unwrap();
    let second = required_defender_prompt(&r, &[P1, P2]);
    assert_eq!(tokens(&r, "Soldier Token"), [first, second]);
    assert_eq!(assigned(&r, first, spell, Duration::UntilEndOfTurn), P2);
    reload(&mut r);
    assert_eq!(required_defender_prompt(&r, &[P1, P2]), second);
    r.act(choose_defender(P1)).unwrap();
    settled(&r);
    assert_eq!(assignments(&r, &[first], spell), [P2]);
    assert_eq!(assignments(&r, &[second], spell), [P1]);
    assert_eq!(
        assignments(&r, &tokens(&r, "Elemental Token"), spell),
        [P1, P1, P1, P1, P2, P2, P2, P2]
    );
}

#[test]
fn a_departure_narrows_or_forces_the_soldiers_choice() {
    for players in [3, 4] {
        let mut s = GameScenario::new_n_player(players, 42);
        s.at_phase(Phase::PreCombatMain);
        libraries(&mut s, players);
        let spell = card(&mut s, P0, FLOCKING, Zone::Hand);
        card(&mut s, P0, ALLENAL, Zone::Battlefield);
        let mut r = s.build();
        cast_flocking(&mut r, spell);
        let opponents = (1..players).map(PlayerId).collect::<Vec<_>>();
        let soldier = required_defender_prompt(&r, &opponents);
        apply(r.state_mut(), P1, GameAction::Concede { player_id: P1 }).unwrap();
        assert!(r.state().players[1].is_eliminated);
        if players == 4 {
            assert_eq!(required_defender_prompt(&r, &[P2, P3]), soldier);
            assert!(r.act(choose_defender(P1)).is_err());
            r.act(choose_defender(P2)).unwrap();
        }
        settled(&r);
        assert_eq!(assignments(&r, &[soldier], spell), [P2]);
        assert!(r.state().resolution_stack.is_empty());
    }
}

#[test]
fn conceding_at_the_soldiers_choice_finishes_the_spell() {
    let (mut s, spell) = flocking_board();
    card(&mut s, P0, ALLENAL, Zone::Battlefield);
    card(&mut s, P1, "Soul Warden", Zone::Battlefield);
    let mut r = s.build();
    let life = r.state().players[1].life;
    cast_flocking(&mut r, spell);
    required_defender_prompt(&r, &[P1, P2]);
    let result = r.act(GameAction::Concede { player_id: P0 }).unwrap();
    // CR 608.2m: the spell left with its owner, but it still finishes resolving.
    assert_eq!(creations_finished(&result.events, spell), 1);
    r.advance_until_stack_empty();
    settled(&r);
    assert!(r.state().resolution_stack.is_empty());
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().unsettled_entry_batch_events.is_empty());
    assert!(tokens(&r, "Soldier Token").is_empty());
    assert!(tokens(&r, "Elemental Token").is_empty());
    no_effect_on_a_missing_object(&r);
    // CR 603.2 + CR 603.6a: all five entered before the choice, so each one triggered.
    assert_eq!(r.state().players[1].life, life + 5);
}

#[test]
fn cutpurse_controller_conceding_at_the_soldiers_choice_resumes_the_spell() {
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    libraries(&mut s, 4);
    let spell = card(&mut s, P0, FLOCKING, Zone::Hand);
    let cutpurse = card(&mut s, P1, "Crafty Cutpurse", Zone::Hand);
    card(&mut s, P1, ALLENAL, Zone::Battlefield);
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 4],
    );
    let mut r = s.build();
    r.act(GameAction::PassPriority).unwrap();
    r.cast(cutpurse).resolve();
    settled(&r);

    cast_flocking(&mut r, spell);
    let soldier = required_defender_prompt_for(&r, P1, &[P1, P2, P3]);
    assert_eq!(tokens(&r, "Soldier Token"), [soldier]);
    assert_eq!(r.state().objects[&soldier].owner, P1);
    assert_eq!(tokens(&r, "Elemental Token").len(), 6);

    let result = r.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(r.state().players[1].is_eliminated);
    assert!(tokens(&r, "Soldier Token").is_empty());
    assert!(tokens(&r, "Elemental Token").is_empty());
    assert_eq!(creations_finished(&result.events, spell), 1);
    settled(&r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().resolution_stack.is_empty());
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().unsettled_entry_batch_events.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    no_effect_on_a_missing_object(&r);
}

#[test]
fn the_added_copy_chooses_after_all_five_entries() {
    let (mut s, spell) = flocking_board();
    let donor = card(&mut s, P0, "Triskelion", Zone::Battlefield);
    let shield = card(&mut s, P0, "Mystic Reflection", Zone::Hand);
    for name in [
        ALLENAL,
        "Altar of the Brood",
        "Hardened Scales",
        "Branching Evolution",
    ] {
        card(&mut s, P0, name, Zone::Battlefield);
    }
    let mut r = s.build();
    mana(&mut r, ManaType::Blue, 2);
    r.cast(shield).target_object(donor).resolve();
    settled(&r);
    let before = r.state().players[1].library.len();
    cast_flocking(&mut r, spell);
    for _ in 0..5 {
        order(&mut r, "Hardened Scales", "Branching Evolution");
    }
    let added = required_defender_prompt(&r, &[P1, P2]);
    let ids = tokens(&r, "Triskelion");
    assert_eq!(ids.len(), 5);
    assert!(ids.contains(&added));
    assert_ledger(&r, &ids);
    for id in &ids {
        assert_eq!(
            r.state().objects[id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&8)
        );
    }
    r.act(choose_defender(P2)).unwrap();
    assert_ledger(&r, &ids);
    assert_eq!(assignments(&r, &[added], spell), [P2]);
    assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2, P2]);
    r.advance_until_stack_empty();
    settled(&r);
    // CR 603.2c + CR 603.6a: each entry triggers the Altar once.
    assert_eq!(r.state().players[1].library.len(), before - 5);
    assert_eq!(r.state().players[2].library.len(), before - 5);
}

#[test]
fn one_or_more_and_individual_observers_see_one_instruction_even_across_reload() {
    for copies in [false, true] {
        let (mut s, spell) = flocking_board();
        let reflection = copies.then(|| {
            let donor = card(&mut s, P0, "Voice of All", Zone::Battlefield);
            (card(&mut s, P0, "Mystic Reflection", Zone::Hand), donor)
        });
        card(&mut s, P0, "Altar of the Brood", Zone::Battlefield);
        let observer = card(
            &mut s,
            P0,
            "Mister Fantastic, Reed Richards",
            Zone::Battlefield,
        );
        let mut r = s.build();
        if let Some((shield, donor)) = reflection {
            mana(&mut r, ManaType::Blue, 2);
            r.cast(shield).target_object(donor).resolve();
            settled(&r);
        }
        let before = r.state().players[1].library.len();
        assert_eq!(r.state().players[2].library.len(), before);
        let hand = r.state().players[0].hand.len();
        let mut finished = creations_finished(&cast_flocking(&mut r, spell), spell);
        let mut committed = None;
        if copies {
            for index in 0..4 {
                // CR 614.12a: the next copy has not entered at its color choice.
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::NamedChoice { player: P0, .. }
                ));
                let prefix = tokens(&r, "Voice of All");
                assert_eq!(prefix.len(), index);
                if index == 2 {
                    let first = assigned(&r, prefix[0], spell, Duration::UntilEndOfTurn);
                    assert_eq!(
                        assigned(&r, prefix[1], spell, Duration::UntilEndOfTurn),
                        first
                    );
                    committed = Some((prefix, first));
                    reload(&mut r);
                }
                let WaitingFor::NamedChoice {
                    player: P0,
                    options,
                    ..
                } = &r.state().waiting_for
                else {
                    panic!("missing color choice")
                };
                assert_eq!(options.len(), 5);
                let choice = options[index].clone();
                // CR 608.2c: the instruction isn't done while a token is still entering.
                assert_eq!(finished, 0);
                let result = r.act(GameAction::ChooseOption { choice }).unwrap();
                finished += creations_finished(&result.events, spell);
            }
        }
        assert_eq!(finished, 1);
        let ids = tokens(
            &r,
            if copies {
                "Voice of All"
            } else {
                "Elemental Token"
            },
        );
        assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2]);
        assert_ledger(&r, &ids);
        if let Some((prefix, first)) = committed {
            assert!(prefix.iter().all(|id| ids.contains(id)));
            for id in &ids {
                assert_eq!(
                    assigned(&r, *id, spell, Duration::UntilEndOfTurn) == first,
                    prefix.contains(id)
                );
            }
        }
        r.advance_until_stack_empty();
        assert!(
            matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == observer)
        );
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        r.advance_until_stack_empty();
        settled(&r);
        // CR 603.2c + CR 603.6a: count resolved draws and mills, including batched triggers.
        assert_eq!(r.state().players[0].hand.len(), hand);
        assert_eq!(r.state().players[1].library.len(), before - 4);
        assert_eq!(r.state().players[2].library.len(), before - 4);
    }
}

#[test]
fn a_creator_who_concedes_mid_creation_takes_the_rest_of_it_with_them() {
    // CR 104.3a + CR 800.4a: at each of the four entry choices of the four copies.
    for (donor, board) in [
        ("Voice of All", &["Voice of All"][..]),
        (
            "Triskelion",
            &["Triskelion", "Hardened Scales", "Branching Evolution"][..],
        ),
    ] {
        for answered in 0..4 {
            let (mut s, spell) = flocking_board();
            let board: Vec<_> = board
                .iter()
                .map(|&name| (name, card(&mut s, P0, name, Zone::Battlefield)))
                .collect();
            let donor_id = board.iter().find(|(name, _)| *name == donor).unwrap().1;
            let shield = card(&mut s, P0, "Mystic Reflection", Zone::Hand);
            let mut r = s.build();
            mana(&mut r, ManaType::Blue, 2);
            r.cast(shield).target_object(donor_id).resolve();
            settled(&r);
            cast_flocking(&mut r, spell);
            for _ in 0..answered {
                let action = match &r.state().waiting_for {
                    WaitingFor::NamedChoice { options, .. } => GameAction::ChooseOption {
                        choice: options[0].clone(),
                    },
                    WaitingFor::ReplacementChoice { .. } => {
                        GameAction::ChooseReplacement { index: 0 }
                    }
                    WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                        GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(valid_targets[0])),
                        }
                    }
                    other => panic!("{donor} after {answered} answers: {other:?}"),
                };
                r.act(action).unwrap();
            }
            assert!(
                !matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
                "{donor}: conceding must interrupt the creation"
            );
            r.act(GameAction::Concede { player_id: P0 }).unwrap();
            r.advance_until_stack_empty();
            settled(&r);
            assert!(r.state().liminal_entries.is_empty());
            assert!(r.state().resolution_stack.is_empty(), "{donor} {answered}");
            assert!(!r
                .state()
                .objects
                .values()
                .any(|obj| obj.is_token && obj.zone == Zone::Battlefield));
        }
    }
}

#[test]
fn direct_triskelion_copies_keep_their_defenders_with_or_without_counter_choices() {
    // CR 614.1c: Triskelion's own entry counters select non-liminal copy entry.
    for (replacements, counters) in [
        (&[][..], 3),
        (&["Hardened Scales", "Branching Evolution"][..], 8),
    ] {
        let (mut s, spell) = flocking_board();
        let donor = card(&mut s, P0, "Triskelion", Zone::Battlefield);
        for name in replacements {
            card(&mut s, P0, name, Zone::Battlefield);
        }
        let shield = card(&mut s, P0, "Mystic Reflection", Zone::Hand);
        let mut r = s.build();
        mana(&mut r, ManaType::Blue, 2);
        r.cast(shield).target_object(donor).resolve();
        settled(&r);
        cast_flocking(&mut r, spell);
        if let [first, second] = replacements {
            for _ in 0..4 {
                order(&mut r, first, second);
            }
        }
        settled(&r);
        let ids = tokens(&r, "Triskelion");
        assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2]);
        assert_ledger(&r, &ids);
        for id in ids {
            assert_eq!(
                r.state().objects[&id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1),
                Some(&counters)
            );
        }
    }
}

#[test]
fn copy_target_counter_order_keeps_the_batch_remainder() {
    let (mut s, spell) = flocking_board();
    // Glorious Anthem keeps the original, uncopied Clone alive.
    card(&mut s, P0, "Glorious Anthem", Zone::Battlefield);
    let clone = card(&mut s, P0, "Clone", Zone::Battlefield);
    let triskelion = card(&mut s, P0, "Triskelion", Zone::Battlefield);
    card(&mut s, P0, "Hardened Scales", Zone::Battlefield);
    card(&mut s, P0, "Branching Evolution", Zone::Battlefield);
    let shield = card(&mut s, P0, "Mystic Reflection", Zone::Hand);
    let mut r = s.build();
    mana(&mut r, ManaType::Blue, 2);
    r.cast(shield).target_object(clone).resolve();
    settled(&r);
    cast_flocking(&mut r, spell);
    for index in 0..4 {
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("missing Clone offer: {:?}", r.state().waiting_for)
        };
        let entrant = r
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .proposed
            .affected_object_id()
            .unwrap();
        let accept = candidates
            .iter()
            .position(|c| c.source_id == entrant)
            .unwrap();
        r.act(GameAction::ChooseReplacement { index: accept })
            .unwrap();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { player: P0, source_id, valid_targets, .. } if *source_id == entrant && valid_targets.contains(&triskelion))
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(triskelion)),
        })
        .unwrap();
        assert_eq!(
            r.state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(entrant)
        );
        if index == 2 {
            reload(&mut r);
        }
        order(&mut r, "Hardened Scales", "Branching Evolution");
        // CR 616.1: add one before doubling the three printed counters.
        assert_eq!(
            r.state().objects[&entrant]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&8)
        );
    }
    settled(&r);
    let ids = tokens(&r, "Triskelion");
    assert_eq!(assignments(&r, &ids, spell), [P1, P1, P2, P2]);
    assert_ledger(&r, &ids);
}

fn city(players: u8, replacements: &[(PlayerId, &str)]) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new_with_format(FormatConfig::planechase(), players, 42);
    s.at_phase(Phase::PreCombatMain);
    libraries(&mut s, players);
    for &(player, name) in replacements {
        card(&mut s, player, name, Zone::Battlefield);
    }
    let donate = card(&mut s, P0, "Donate", Zone::Hand);
    let soldiers = replacements
        .is_empty()
        .then(|| card(&mut s, P0, "Raise the Alarm", Zone::Hand));
    let mut r = s.build();
    if let Some(spell) = soldiers {
        mana(&mut r, ManaType::White, 2);
        r.cast(spell).resolve();
        settled(&r);
        assert_eq!(tokens(&r, "Soldier Token").len(), 2);
    }
    let face = shared_card_db().unwrap().get_face_by_name(CITY).unwrap();
    let state = r.state_mut();
    let plane = create_planar_deck_card(state, face, P0);
    reveal_starting_plane(state);
    engine::game::layers::mark_layers_full(state);
    // CR 901.9: roll chaos through the planar die special action.
    for seed in 0..512 {
        let mut trial = GameRunner::from_state(r.state().clone());
        trial.state_mut().rng = GameRng::seed_from_u64(seed);
        let events = trial.act(GameAction::RollPlanarDie).unwrap().events;
        if events.iter().any(|e| {
            matches!(
                e,
                GameEvent::PlanarDieRolled {
                    player_id: P0,
                    face: PlanarDieFace::Chaos
                }
            )
        }) {
            trial.advance_until_stack_empty();
            return (trial, plane, donate);
        }
    }
    panic!("no chaos roll");
}

#[test]
fn daleks_gain_haste_and_only_controlled_daleks_are_sacrificed() {
    for transfer in [false, true] {
        let (mut r, plane, donate) = city(3, &[]);
        settled(&r);
        let ids = tokens(&r, "Dalek Token");
        assert_eq!(assignments(&r, &ids, plane), [P1, P2]);
        for id in &ids {
            let token = &r.state().objects[id];
            assert!(token.has_keyword(&Keyword::Menace));
            assert!(!token.base_keywords.contains(&Keyword::Haste));
        }
        let soldiers = tokens(&r, "Soldier Token");
        assert_eq!(soldiers.len(), 2);
        if transfer {
            mana(&mut r, ManaType::Blue, 3);
            r.cast(donate)
                .target_player(P1)
                .target_object(ids[0])
                .resolve();
            settled(&r);
            assert_eq!(r.state().objects[&ids[0]].controller, P1);
        }
        r.advance_to_combat();
        let attacks: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| r.state().objects[id].controller == P0)
            .map(|id| {
                (
                    id,
                    AttackTarget::Player(assigned(&r, id, plane, Duration::UntilEndOfTurn)),
                )
            })
            .collect();
        r.declare_attackers(&attacks).unwrap();
        advance(&mut r, P0, Phase::End);
        r.advance_until_stack_empty();
        settled(&r);
        // CR 701.21a: only a permanent still controlled by the sacrificing player can be sacrificed.
        assert_eq!(
            tokens(&r, "Dalek Token"),
            if transfer { vec![ids[0]] } else { vec![] }
        );
        assert_eq!(tokens(&r, "Soldier Token"), soldiers);
    }
}

#[test]
fn a_single_opponents_additional_thopter_must_attack_too() {
    let (mut r, plane, _) = city(2, &[(P0, "Stridehangar Automaton")]);
    settled(&r);
    let daleks = tokens(&r, "Dalek Token");
    let thopters = tokens(&r, "Thopter Token");
    assert_eq!(assignments(&r, &daleks, plane), [P1]);
    assert_eq!(assignments(&r, &thopters, plane), [P1]);
    r.advance_to_combat();
    assert!(r
        .declare_attackers(&[(daleks[0], AttackTarget::Player(P1))])
        .is_err());
    r.declare_attackers(&[
        (daleks[0], AttackTarget::Player(P1)),
        (thopters[0], AttackTarget::Player(P1)),
    ])
    .unwrap();
}

#[test]
fn daleks_halve_by_kind_and_keep_an_original_player() {
    let (r, plane, _) = city(4, &[(P1, HALF)]);
    settled(&r);
    let players = assignments(&r, &tokens(&r, "Dalek Token"), plane);
    assert_eq!(players.len(), 1);
    assert!([P1, P2, P3].contains(&players[0]));
    // CR 616.1: with two opponents only the defenders distinguish the orders.
    for (seats, opponents) in [(3, &[P1, P2][..]), (4, &[P1, P2, P3][..])] {
        for (first, second) in [(HALF, LIVES), (LIVES, HALF)] {
            let (mut r, plane, _) = city(seats, &[(P1, HALF), (P0, LIVES)]);
            order(&mut r, first, second);
            r.advance_until_stack_empty();
            settled(&r);
            let players = assignments(&r, &tokens(&r, "Dalek Token"), plane);
            if first == HALF {
                assert_eq!(players.len(), 2);
                assert!(opponents.contains(&players[0]));
                assert_eq!(players[0], players[1]);
            } else {
                assert_eq!(players, opponents);
            }
        }
    }
}

fn gift() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut s = GameScenario::new_with_format(format, 3, 42);
    s.at_phase(Phase::Draw);
    libraries(&mut s, 3);
    card(&mut s, P0, "Fervor", Zone::Battlefield);
    let assault = card(&mut s, P0, "Relentless Assault", Zone::Hand);
    let duplicate = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
    let donate = card(&mut s, P0, "Donate", Zone::Hand);
    let mut r = s.build();
    let face = shared_card_db().unwrap().get_face_by_name(GIFT).unwrap();
    let scheme = create_scheme_deck_card(r.state_mut(), face, P0);
    r.state_mut().archenemy = Some(P0);
    r.state_mut().active_player = P0;
    // CR 904.9: the first main phase sets the scheme in motion.
    r.advance_to_phase(Phase::PreCombatMain);
    r.advance_until_stack_empty();
    settled(&r);
    assert_eq!(tokens(&r, "Horror Token").len(), 2);
    (r, scheme, assault, duplicate, donate)
}

#[test]
fn horrors_keep_their_designation_in_extra_combats_and_later_turns() {
    let (mut r, scheme, assault, _, _) = gift();
    let ids = tokens(&r, "Horror Token");
    let attacks: Vec<_> = ids
        .iter()
        .map(|&id| {
            (
                id,
                AttackTarget::Player(assigned(&r, id, scheme, Duration::Permanent)),
            )
        })
        .collect();
    assert_ne!(attacks[0].1, attacks[1].1);
    // CR 508.1d: "each combat" applies again after the extra untap.
    for combat in 0..2 {
        r.advance_to_combat();
        assert!(r.declare_attackers(&attacks[..1]).is_err());
        r.declare_attackers(&attacks).unwrap();
        advance(&mut r, P0, Phase::PostCombatMain);
        if combat == 0 {
            mana(&mut r, ManaType::Red, 4);
            r.cast(assault).resolve();
            settled(&r);
        }
    }
    advance(&mut r, P0, Phase::PreCombatMain);
    r.advance_until_stack_empty();
    settled(&r);
    for &(id, ref player) in &attacks {
        assert_eq!(
            AttackTarget::Player(assigned(&r, id, scheme, Duration::Permanent)),
            *player
        );
    }
    r.advance_to_combat();
    let all: Vec<_> = tokens(&r, "Horror Token")
        .into_iter()
        .map(|id| {
            (
                id,
                AttackTarget::Player(assigned(&r, id, scheme, Duration::Permanent)),
            )
        })
        .collect();
    let without_first: Vec<_> = all
        .iter()
        .filter(|(id, _)| *id != ids[0])
        .copied()
        .collect();
    assert!(r.declare_attackers(&without_first).is_err());
    r.declare_attackers(&all).unwrap();
}

#[test]
fn a_horrors_requirement_survives_control_change_but_is_not_copied() {
    let (mut r, scheme, _, duplicate, donate) = gift();
    let originals = tokens(&r, "Horror Token");
    let id = originals[0];
    let player = assigned(&r, id, scheme, Duration::Permanent);
    mana(&mut r, ManaType::Blue, 3);
    r.cast(duplicate).target_object(id).resolve();
    settled(&r);
    // CR 707.2: the copy has the Horror's characteristics, without the instruction.
    let all = tokens(&r, "Horror Token");
    assert_eq!(all.len(), 3);
    let copy = *all.iter().find(|id| !originals.contains(id)).unwrap();
    no_requirement(&r, copy);
    let recipient = if player == P1 { P2 } else { P1 };
    r.advance_to_combat();
    assert!(r.state().objects[&copy].has_keyword(&Keyword::Haste));
    // CR 508.1d + CR 707.2: both originals must attack, but the copy can stay home.
    let attacks = [
        (id, AttackTarget::Player(player)),
        (originals[1], AttackTarget::Player(recipient)),
    ];
    assert!(r.declare_attackers(&attacks[..1]).is_err());
    r.declare_attackers(&attacks).unwrap();
    advance(&mut r, P0, Phase::PostCombatMain);
    mana(&mut r, ManaType::Blue, 3);
    r.cast(donate)
        .target_player(recipient)
        .target_object(id)
        .resolve();
    settled(&r);
    assert_eq!(r.state().objects[&id].controller, recipient);
    assert_eq!(assigned(&r, id, scheme, Duration::Permanent), player);
}
