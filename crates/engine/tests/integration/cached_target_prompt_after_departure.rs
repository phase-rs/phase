//! TS-T — CR 601.2c + CR 800.4a: a spell still announcing its targets keeps a
//! live prompt, but a departure can change which targets are legal. P0 owns
//! three printed Grizzly Bears, controls two of them, and P2 controls the third
//! through P2's Control Magic. Ranger's Guile ("target creature you control")
//! therefore offers two legal targets when its prompt opens; P2 conceding ends
//! its control effect, the third Bear reverts to its owner P0, and the live
//! prompt must be rebuilt to offer it. Before this fix the stale prompt listed
//! only the two original targets and rejected the returned Bear ("Illegal
//! target selected").

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{AlternativeCastKeyword, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the spell");
    assert_spell_not_declared(spell, &result.events);
}

fn assert_spell_not_declared(spell: ObjectId, events: &[GameEvent]) {
    assert!(
        !events.iter().any(|event| match event {
            GameEvent::SpellCast { object_id, .. } => *object_id == spell,
            GameEvent::BecomesTarget { source_id, .. } => *source_id == spell,
            _ => false,
        }),
        "spell {spell:?} announced a target or finished casting: {events:?}"
    );
}

fn precombat_main(seats: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(seats, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in (0..seats).map(PlayerId) {
        for index in 0..2 {
            scenario.add_spell_to_library_top(player, &format!("Filler {player:?} {index}"), false);
        }
    }
    scenario
}

fn pacifism_board(
    seats: u8,
    grizzly_owner: PlayerId,
    runeclaw_owner: PlayerId,
) -> (GameRunner, ObjectId, [ObjectId; 2], [ObjectId; 2]) {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = precombat_main(seats);
    let plains = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::White));
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Hand, db);
    let grizzly = scenario.add_real_card(grizzly_owner, "Grizzly Bears", Zone::Battlefield, db);
    let runeclaw = scenario.add_real_card(runeclaw_owner, "Runeclaw Bear", Zone::Battlefield, db);
    (scenario.build(), pacifism, plains, [grizzly, runeclaw])
}

fn assert_keyword_target_prompt(
    runner: &GameRunner,
    spell: ObjectId,
    effect_kind: EffectKind,
    hosts: &[ObjectId],
) {
    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a live target prompt for {spell:?}, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(pending_cast.ability.controller, P0);
    assert_eq!(pending_cast.object_id, spell);
    let [slot] = target_slots.as_slice() else {
        panic!("expected one keyword target slot, got {target_slots:?}");
    };
    assert!(!slot.optional);
    assert_eq!(slot.effect_kind, effect_kind);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    for legal in [&slot.legal_targets, &selection.current_legal_targets] {
        assert_eq!(legal.len(), hosts.len(), "legal targets: {legal:?}");
        for host in hosts {
            assert!(
                legal.contains(&TargetRef::Object(*host)),
                "legal targets: {legal:?}"
            );
        }
    }
}

fn concede_during_announcement(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    let result = runner
        .act(GameAction::Concede { player_id: player })
        .expect("the opponent concedes while P0 is announcing a target");
    let players = &runner.state().players;
    assert!(players[player.0 as usize].is_eliminated);
    assert!(!players[P0.0 as usize].is_eliminated);
    assert!(!players[P2.0 as usize].is_eliminated);
    result.events
}

fn choose_only_target(runner: &mut GameRunner, spell: ObjectId, host: ObjectId) {
    let result = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        })
        .expect("declare the chosen host");
    let declarations: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::BecomesTarget {
                source_id, target, ..
            } if *source_id == spell => Some(target),
            _ => None,
        })
        .collect();
    assert_eq!(declarations, [&TargetRef::Object(host)]);
}

fn pass_surviving_priority(runner: &mut GameRunner) {
    for seat in [P0, P2] {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == seat)
        );
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve the spell");
    }
}

fn assert_cast_cancelled(runner: &GameRunner, spell: ObjectId, lands: [ObjectId; 2]) {
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.objects[&spell].zone, Zone::Hand);
    assert!(state.players[P0.0 as usize].hand.contains(&spell));
    assert!(state.stack.is_empty(), "no announcement shell remains");
    assert!(state.pending_cast.is_none());
    assert!(state.objects[&spell].spell_announcement.is_none());
    assert!(lands.iter().all(|land| !state.objects[land].tapped));
}

/// CR 601.2c + CR 303.4a + CR 800.4a: a live Aura's declaration remains
/// required after the departure, with exactly the surviving legal hosts.
fn pacifism_attaches_after_departure(grizzly_owner: PlayerId) {
    let (mut runner, spell, _, hosts @ [grizzly, runeclaw]) = pacifism_board(3, grizzly_owner, P2);
    cast(&mut runner, spell);
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, &hosts);

    let events = concede_during_announcement(&mut runner, P1);
    let live_hosts = if grizzly_owner == P1 {
        assert_ne!(runner.state().objects[&grizzly].zone, Zone::Battlefield);
        &hosts[1..]
    } else {
        &hosts[..]
    };
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, live_hosts);
    assert_spell_not_declared(spell, &events);
    choose_only_target(&mut runner, spell, runeclaw);
    pass_surviving_priority(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Battlefield);
    assert_eq!(state.objects[&spell].attached_to, Some(runeclaw.into()));
    assert!(!state.objects[&grizzly].attachments.contains(&spell));
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn pacifism_keeps_two_legal_hosts_after_departure() {
    pacifism_attaches_after_departure(P0);
}

#[test]
fn pacifism_still_asks_when_only_one_host_survives() {
    pacifism_attaches_after_departure(P1);
}

/// CR 601.2c + CR 734.1: the required target cannot be declared after both
/// hosts leave together, so the announcement is reversed without casting.
#[test]
fn pacifism_cancels_when_both_hosts_leave() {
    let (mut runner, spell, plains, hosts) = pacifism_board(3, P1, P1);
    cast(&mut runner, spell);
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, &hosts);

    let events = concede_during_announcement(&mut runner, P1);
    for host in hosts {
        assert_ne!(runner.state().objects[&host].zone, Zone::Battlefield);
    }
    assert_cast_cancelled(&runner, spell, plains);
    assert_spell_not_declared(spell, &events);
}

#[test]
fn pacifism_cancels_when_its_last_host_leaves() {
    let (mut runner, spell, plains, hosts @ [grizzly, runeclaw]) = pacifism_board(4, P3, P1);
    cast(&mut runner, spell);
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, &hosts);

    let events = concede_during_announcement(&mut runner, P3);
    assert_ne!(runner.state().objects[&grizzly].zone, Zone::Battlefield);
    assert!(!runner.state().players[P1.0 as usize].is_eliminated);
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, &[runeclaw]);
    assert_spell_not_declared(spell, &events);

    let events = concede_during_announcement(&mut runner, P1);
    assert_ne!(runner.state().objects[&runeclaw].zone, Zone::Battlefield);
    assert_cast_cancelled(&runner, spell, plains);
    assert_spell_not_declared(spell, &events);
}

/// CR 702.140a + CR 702.140c + CR 800.4a: the selected Mutate form keeps its
/// target declaration after an opponent concedes and merges with the chosen host.
#[test]
fn gemrazer_keeps_its_mutate_target_prompt_after_departure() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = precombat_main(3);
    // Three Forests fund only the Mutate cost.
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let spell = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let grizzly = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let runeclaw = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let foreign = scenario.add_real_card(P2, "Runeclaw Bear", Zone::Battlefield, db);
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(runner.state().objects[&spell].mutate_form.is_some());
    assert_keyword_target_prompt(&runner, spell, EffectKind::NoOp, &[grizzly, runeclaw]);

    let events = concede_during_announcement(&mut runner, P1);
    assert_eq!(runner.state().objects[&foreign].zone, Zone::Battlefield);
    assert_keyword_target_prompt(&runner, spell, EffectKind::NoOp, &[grizzly, runeclaw]);
    assert_spell_not_declared(spell, &events);
    choose_only_target(&mut runner, spell, runeclaw);
    pass_surviving_priority(&mut runner);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, merging_id, target_id }
            if merging_id == spell && target_id == runeclaw
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: engine::game::merge::MergeSide::Top,
        })
        .expect("put Gemrazer on top of Runeclaw Bear");
    let objects = &runner.state().objects;
    assert_eq!(objects[&runeclaw].name, "Gemrazer");
    assert_eq!(objects[&runeclaw].merged_components.len(), 2);
    assert!(objects[&grizzly].merged_components.is_empty());
    assert!(objects[&foreign].merged_components.is_empty());
}

/// CR 702.103b + CR 734.1: losing all hosts during announcement reverses the
/// Bestow choice. The resolution-time creature fallback doesn't apply yet.
#[test]
fn nyxborn_rollicker_losing_its_bestow_targets_restores_its_creature_form() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = precombat_main(3);
    let mountains = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::Red));
    let spell = scenario.add_real_card(P0, "Nyxborn Rollicker", Zone::Hand, db);
    let grizzly = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let runeclaw = scenario.add_real_card(P1, "Runeclaw Bear", Zone::Battlefield, db);
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice {
            player: P0,
            object_id,
            keyword: AlternativeCastKeyword::Bestow,
            ..
        }
            if object_id == spell
    ));
    let result = runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("elect the Bestow cost");
    assert_spell_not_declared(spell, &result.events);
    let aura = &runner.state().objects[&spell];
    assert!(aura.bestow_form.is_some());
    assert!(aura
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura"));
    assert!(!aura.card_types.core_types.contains(&CoreType::Creature));
    assert_keyword_target_prompt(&runner, spell, EffectKind::Attach, &[grizzly, runeclaw]);

    let events = concede_during_announcement(&mut runner, P1);
    assert_cast_cancelled(&runner, spell, mountains);
    assert_spell_not_declared(spell, &events);
    let creature = &runner.state().objects[&spell];
    assert!(creature.bestow_form.is_none());
    assert!(creature.card_types.core_types.contains(&CoreType::Creature));
    assert!(!creature
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura"));
}

#[test]
fn a_conceding_control_source_rebuilds_the_casts_target_prompt() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    // P0 owns all three Bears, controls A and B, while P2 controls C. Control
    // Magic must enter while `bear_a` is the only creature on the battlefield:
    // CR 303.4f auto-attaches the sole legal host, while several hosts pause on
    // a host choice that `scenario_db` refuses. The intended pairing is wired
    // after `build`.
    let bear_a = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let control = scenario.add_real_card(P2, "Control Magic", Zone::Battlefield, db);
    let bear_b = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let returned = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let guile = scenario.add_real_card(P0, "Ranger's Guile", Zone::Hand, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        // Drop the CR 303.4f entry attachment to `bear_a`, then wire the
        // intended pairing (P2's Control Magic on the third Bear).
        state.objects.get_mut(&bear_a).unwrap().attachments.clear();
        state.objects.get_mut(&control).unwrap().attached_to = Some(returned.into());
        state
            .objects
            .get_mut(&returned)
            .unwrap()
            .attachments
            .push(control);
        state.layers_dirty.mark_full();
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&returned].controller,
        P2,
        "REACH: P2 controls P0's third Bear"
    );

    cast(&mut runner, guile);
    let legal_before = match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0);
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("REACH: Ranger's Guile asks P0 for its target: {other:?}"),
    };
    assert!(legal_before.contains(&TargetRef::Object(bear_a)));
    assert!(legal_before.contains(&TargetRef::Object(bear_b)));
    assert!(
        !legal_before.contains(&TargetRef::Object(returned)),
        "REACH: the P2-controlled Bear is not a legal target yet"
    );
    assert_eq!(legal_before.len(), 2, "REACH: exactly two legal targets");

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert_eq!(
        runner.state().objects[&returned].controller,
        P0,
        "CR 800.4a: P2's control effect ended and the Bear reverted to its owner"
    );
    assert_eq!(runner.state().objects[&returned].zone, Zone::Battlefield);

    let legal_after = match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0, "the rebuilt prompt is still P0's");
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("the rebuilt cast prompt must survive the concession: {other:?}"),
    };
    assert_eq!(
        legal_after.len(),
        3,
        "the returned Bear joined the two already-legal Bears"
    );
    assert!(
        legal_after.contains(&TargetRef::Object(returned)),
        "the rebuilt prompt offers the returned Bear"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(returned)),
        })
        .expect("choose the returned Bear");
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so Ranger's Guile resolves");
            }
            other => panic!("unexpected prompt while Ranger's Guile resolves: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&guile].zone,
        Zone::Graveyard,
        "REACH: Ranger's Guile resolved"
    );
    assert_eq!(
        runner.state().objects[&returned].power(Reader::Outside),
        Some(3),
        "the spell's +1/+1 went to the returned Bear"
    );
}

/// CR 601.2c + CR 115.6 + CR 800.4a: the only creature on the board is the sole
/// target of an optional-only slot ("up to one target creature"), and its owner
/// concedes while the prompt is open. The creature leaves the game with its
/// owner, the rebuilt walk auto-skips the now-empty optional slot, and the spell
/// must complete through the same announcement tail an answered final slot uses
/// — go on the stack, resolve with no target (no bounce), and still create its
/// token — instead of publishing a prompt whose cursor is past the last slot.
#[test]
fn a_conceding_optional_only_target_completes_the_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..2 {
            let name = format!("Filler {player:?} {index}");
            scenario.add_spell_to_library_top(player, &name, false);
        }
    }
    let doomed = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Lost in the Spirit World", Zone::Hand, db);
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the sorcery");

    let legal = match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0);
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("REACH: the sorcery asks for its optional target: {other:?}"),
    };
    assert!(
        legal.contains(&TargetRef::Object(doomed)),
        "REACH: the sole creature is the optional slot's legal target: {legal:?}"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the optional target's prompt is open");

    assert_ne!(
        runner.state().objects[&doomed].zone,
        Zone::Battlefield,
        "CR 800.4a: the target left the game with its owner"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::GameOver { .. }
        ),
        "the completed walk must not publish an unanswerable prompt: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell),
        "the spell is on the stack after the rebuilt walk completed"
    );

    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so the sorcery resolves");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the triggers");
            }
            other => panic!("unexpected prompt while the sorcery resolves: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Graveyard,
        "the spell resolved"
    );
    assert!(
        runner.state().objects.values().any(|object| {
            object.zone == Zone::Battlefield
                && object.controller == P0
                && object.name == "Spirit Token"
        }),
        "the token rider still applies after the target left the game"
    );
}
