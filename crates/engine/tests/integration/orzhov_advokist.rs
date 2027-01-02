//! Orzhov Advokist: each player may accept two counters, and only an accepting
//! player's creatures are barred from attacking the trigger controller and that
//! controller's planeswalkers until the controller's next turn.

use engine::game::combat::{declare_attackers, AttackTarget};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::triggers::process_triggers;
use engine::game::turns::start_next_turn;
use engine::game::zones::{create_object, move_to_zone};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Duration, Effect, GameRestriction, PlayerFilter, PlayerScope,
    ProhibitedActivity, RestrictionExpiry, RestrictionPlayerScope, TargetFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::AttackTargetFilter;
use engine::types::zones::Zone;

const ORZHOV_ADVOKIST_ORACLE: &str = "At the beginning of your upkeep, each player may put two +1/+1 counters on a creature they control. If a player does, creatures that player controls can't attack you or planeswalkers you control until your next turn.";
const PLANESWALKER_ONLY_ADVOKIST_ORACLE: &str = "At the beginning of your upkeep, each player may put two +1/+1 counters on a creature they control. If a player does, creatures that player controls can't attack planeswalkers you control until your next turn.";

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

fn find_attack_restriction(definition: &AbilityDefinition) -> Option<&AbilityDefinition> {
    if matches!(
        definition.effect.as_ref(),
        Effect::AddRestriction {
            restriction: GameRestriction::ProhibitActivity {
                activity: ProhibitedActivity::Attack { .. },
                ..
            },
        }
    ) {
        return Some(definition);
    }
    definition
        .sub_ability
        .as_deref()
        .and_then(find_attack_restriction)
}

#[test]
fn orzhov_advokist_parser_keeps_scoped_player_and_trigger_controller_distinct() {
    let parsed = parse_oracle_text(
        ORZHOV_ADVOKIST_ORACLE,
        "Orzhov Advokist",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Advisor".to_string()],
    );
    let trigger = parsed
        .triggers
        .iter()
        .find_map(|trigger| trigger.execute.as_deref())
        .expect("Orzhov Advokist has an upkeep trigger");

    assert!(trigger.optional, "each player may choose independently");
    assert_eq!(trigger.player_scope, Some(PlayerFilter::All));
    assert!(matches!(
        trigger.effect.as_ref(),
        Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            target: TargetFilter::Typed(TypedFilter {
                controller: Some(ControllerRef::ScopedPlayer),
                ..
            }),
            ..
        }
    ));

    let restriction = find_attack_restriction(trigger)
        .expect("the accepting-player rider must lower to an attack restriction");
    assert_eq!(
        restriction.duration,
        Some(Duration::UntilNextTurnOf {
            player: PlayerScope::Controller,
        })
    );
    assert!(matches!(
        restriction.effect.as_ref(),
        Effect::AddRestriction {
            restriction: GameRestriction::ProhibitActivity {
                source: ObjectId(0),
                affected_players: RestrictionPlayerScope::ScopedPlayer,
                expiry: RestrictionExpiry::EndOfTurn,
                activity: ProhibitedActivity::Attack {
                    defended: AttackTargetFilter::PlayerOrPlaneswalker,
                    protected_player: None,
                    protected_scope: None,
                },
            },
        }
    ));
}

fn plus_counters(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn add_creature(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
    let card = CardId(state.next_object_id);
    let object = create_object(state, card, controller, name.to_string(), Zone::Battlefield);
    let creature = state.objects.get_mut(&object).expect("created object");
    creature.card_types.core_types = vec![CoreType::Creature];
    creature.base_card_types = creature.card_types.clone();
    creature.set_power(Some(2));
    creature.set_toughness(Some(2));
    creature.set_copiable_base_power(Some(2));
    creature.set_copiable_base_toughness(Some(2));
    creature.summoning_sick = false;
    object
}

fn attack_is_legal(
    state: &GameState,
    controller: PlayerId,
    attacker: ObjectId,
    target: AttackTarget,
) -> bool {
    let mut state = state.clone();
    state.active_player = controller;
    let mut events = Vec::new();
    declare_attackers(&mut state, &[(attacker, target)], &mut events).is_ok()
}

enum OfferAnswer<'a> {
    Decline,
    Accept,
    AcceptAndChoose {
        chosen: ObjectId,
        candidates: &'a [ObjectId],
    },
}

fn resolve_advokist_upkeep<'a>(
    runner: &mut GameRunner,
    source: ObjectId,
    expected_offers: &[PlayerId],
    answer: impl FnMut(&mut GameRunner, PlayerId) -> OfferAnswer<'a>,
) {
    process_triggers(
        runner.state_mut(),
        &[GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        }],
    );
    finish_advokist_upkeep(runner, source, expected_offers, answer);
}

fn finish_advokist_upkeep<'a>(
    runner: &mut GameRunner,
    source: ObjectId,
    expected_offers: &[PlayerId],
    mut answer: impl FnMut(&mut GameRunner, PlayerId) -> OfferAnswer<'a>,
) {
    let mut optional_players = Vec::new();
    let mut expected_choice = None;
    for _ in 0..96 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(source_id, source, "each offer comes from Advokist");
                optional_players.push(player);
                let accept = match answer(runner, player) {
                    OfferAnswer::Decline => false,
                    OfferAnswer::Accept => true,
                    OfferAnswer::AcceptAndChoose { chosen, candidates } => {
                        assert!(expected_choice
                            .replace((player, chosen, candidates))
                            .is_none());
                        true
                    }
                };
                GameAction::DecideOptionalEffect { accept }
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                let (chooser, chosen, candidates) =
                    expected_choice.take().expect("unexpected recipient prompt");
                assert_eq!(player, chooser);
                assert_eq!(cards.len(), candidates.len());
                assert!(candidates.iter().all(|candidate| cards.contains(candidate)));
                GameAction::SelectCards {
                    cards: vec![chosen],
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert_eq!(optional_players, expected_offers);
                assert!(expected_choice.is_none(), "expected a recipient prompt");
                return;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected Advokist resolution state: {other:?}"),
        };
        runner.act(action).expect("Advokist action succeeds");
        if let WaitingFor::ChooseFromZoneChoice { player, .. } = runner.state().waiting_for {
            assert!(runner
                .state()
                .player_actions_this_way
                .contains(&(player, PlayerActionKind::AcceptedOptionalEffect,)));
        }
    }
    panic!("Advokist trigger did not finish within the resolution budget");
}

fn advokist_scenario(players: u8, phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(phase);
    for seat in 0..players {
        scenario.with_library_top(PlayerId(seat), &["Forest"]);
    }
    scenario
}

fn assert_restricted_players(runner: &GameRunner, advokist: ObjectId, expected: &[PlayerId]) {
    let players: Vec<_> = runner
        .state()
        .restrictions
        .iter()
        .map(|restriction| match restriction {
            GameRestriction::ProhibitActivity {
                source,
                affected_players: RestrictionPlayerScope::SpecificPlayer(player),
                expiry: RestrictionExpiry::UntilPlayerNextTurn { player: P0 },
                activity:
                    ProhibitedActivity::Attack {
                        defended: AttackTargetFilter::PlayerOrPlaneswalker,
                        protected_player: Some(P0),
                        protected_scope: None,
                    },
            } if *source == advokist => *player,
            other => panic!("unexpected restriction: {other:?}"),
        })
        .collect();
    assert_eq!(players, expected);
}

#[test]
fn orzhov_advokist_restriction_tracks_acceptance_controller_changes_and_expiry() {
    let mut scenario = advokist_scenario(3, Phase::Upkeep);
    let advokist = scenario
        .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
        .id();
    let _p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p1_creature_a = scenario.add_creature(P1, "P1 Bear A", 2, 2).id();
    let p1_creature_b = scenario.add_creature(P1, "P1 Bear B", 2, 2).id();
    let p2_creature = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let p0_planeswalker = scenario
        .add_creature(P0, "P0 Walker", 0, 0)
        .as_planeswalker_with_loyalty("Test", 4)
        .id();

    let mut runner = scenario.build();
    for object in [p1_creature_a, p1_creature_b, p2_creature] {
        runner
            .state_mut()
            .objects
            .get_mut(&object)
            .unwrap()
            .summoning_sick = false;
    }
    let candidates = [p1_creature_a, p1_creature_b];
    resolve_advokist_upkeep(&mut runner, advokist, &[P0, P1, P2], |_, player| {
        if player == P1 {
            OfferAnswer::AcceptAndChoose {
                chosen: p1_creature_a,
                candidates: &candidates,
            }
        } else {
            OfferAnswer::Decline
        }
    });

    assert_eq!(plus_counters(&runner, p1_creature_a), 2);
    assert_eq!(plus_counters(&runner, p1_creature_b), 0);
    assert_eq!(runner.state().restrictions.len(), 1);
    assert!(matches!(
        &runner.state().restrictions[0],
        GameRestriction::ProhibitActivity {
            source,
            affected_players: RestrictionPlayerScope::SpecificPlayer(P1),
            expiry: RestrictionExpiry::UntilPlayerNextTurn { player: P0 },
            activity: ProhibitedActivity::Attack {
                defended: AttackTargetFilter::PlayerOrPlaneswalker,
                protected_player: Some(P0),
                protected_scope: None,
            },
        } if *source == advokist
    ));

    // CR 508.1c / CR 508.1d: P1 alone is barred from attacking P0 and P0's
    // planeswalker; attacking P2 remains legal, as does P2 attacking P0.
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Player(P0)
    ));
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Planeswalker(p0_planeswalker)
    ));
    assert!(attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Player(P2)
    ));
    assert!(attack_is_legal(
        runner.state(),
        P2,
        p2_creature,
        AttackTarget::Player(P0)
    ));

    // CR 611.2c: later P1 creatures and a creature P2 gives to P1 are both
    // affected while the rule-modifying restriction lasts.
    let later_p1_creature = add_creature(runner.state_mut(), P1, "Later P1 Bear");
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        later_p1_creature,
        AttackTarget::Player(P0)
    ));
    runner
        .state_mut()
        .objects
        .get_mut(&p2_creature)
        .unwrap()
        .controller = P1;
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        p2_creature,
        AttackTarget::Player(P0)
    ));

    // The source changing controller and leaving cannot rewrite the trigger's
    // "you": the resolved restriction still protects P0.
    runner
        .state_mut()
        .objects
        .get_mut(&advokist)
        .unwrap()
        .controller = P2;
    let mut leave_events = Vec::new();
    move_to_zone(
        runner.state_mut(),
        advokist,
        Zone::Graveyard,
        &mut leave_events,
    );
    assert_eq!(runner.state().objects[&advokist].zone, Zone::Graveyard);
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Player(P0)
    ));
    assert!(attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Player(P2)
    ));

    // CR 611.2a: the ban ends as P0's next turn begins, not as P1's or P2's does.
    for player in [P1, P2] {
        start_next_turn(runner.state_mut(), &mut Vec::new());
        assert_eq!(runner.state().active_player, player);
        assert_eq!(runner.state().restrictions.len(), 1);
    }
    start_next_turn(runner.state_mut(), &mut Vec::new());
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().restrictions.is_empty());
    assert!(attack_is_legal(
        runner.state(),
        P1,
        p1_creature_a,
        AttackTarget::Player(P0)
    ));
}

/// CR 608.2c + CR 611.2c: the scoped AddRestriction route snapshots the
/// accepting player, protected player, and controller-next-turn expiry when it
/// resolves. The planeswalker-only template makes player and unrelated-walker
/// attacks positive sibling cases rather than vacuous negatives.
#[test]
fn scoped_advokist_planeswalker_only_restriction_snapshots_controller_provenance() {
    let mut scenario = advokist_scenario(3, Phase::Upkeep);
    let source = scenario
        .add_creature_from_oracle(
            P0,
            "Scoped Advokist Fixture",
            1,
            4,
            PLANESWALKER_ONLY_ADVOKIST_ORACLE,
        )
        .id();
    let p1_a = scenario.add_creature(P1, "P1 Bear A", 2, 2).id();
    let p1_b = scenario.add_creature(P1, "P1 Bear B", 2, 2).id();
    let p0_walker = scenario
        .add_creature(P0, "Protected Jace", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 4)
        .id();
    let p2_walker = scenario
        .add_creature(P2, "Other Chandra", 0, 0)
        .as_planeswalker_with_loyalty("Chandra", 4)
        .id();
    let mut runner = scenario.build();
    for object in [p1_a, p1_b] {
        runner
            .state_mut()
            .objects
            .get_mut(&object)
            .unwrap()
            .summoning_sick = false;
    }
    let candidates = [p1_a, p1_b];
    resolve_advokist_upkeep(&mut runner, source, &[P0, P1], |_, player| {
        if player == P1 {
            OfferAnswer::AcceptAndChoose {
                chosen: p1_a,
                candidates: &candidates,
            }
        } else {
            OfferAnswer::Decline
        }
    });

    assert!(matches!(
        runner.state().restrictions.as_slice(),
        [GameRestriction::ProhibitActivity {
            source: stored_source,
            affected_players: RestrictionPlayerScope::SpecificPlayer(P1),
            expiry: RestrictionExpiry::UntilPlayerNextTurn { player: P0 },
            activity: ProhibitedActivity::Attack {
                defended: AttackTargetFilter::Planeswalker { subtype: None },
                protected_player: Some(P0),
                protected_scope: None,
            },
        }] if *stored_source == source
    ));
    assert!(!attack_is_legal(
        runner.state(),
        P1,
        p1_a,
        AttackTarget::Planeswalker(p0_walker)
    ));
    assert!(attack_is_legal(
        runner.state(),
        P1,
        p1_a,
        AttackTarget::Player(P0)
    ));
    assert!(attack_is_legal(
        runner.state(),
        P1,
        p1_a,
        AttackTarget::Planeswalker(p2_walker)
    ));

    runner
        .state_mut()
        .objects
        .get_mut(&source)
        .unwrap()
        .controller = P2;
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), source, Zone::Graveyard, &mut events);
    assert!(
        !attack_is_legal(
            runner.state(),
            P1,
            p1_a,
            AttackTarget::Planeswalker(p0_walker)
        ),
        "changing or removing the source cannot mutate the resolved snapshot"
    );
}

fn check_creatureless_last_seat(players: u8, expected: &[PlayerId]) {
    let mut scenario = advokist_scenario(players, Phase::Untap);
    let advokist = scenario
        .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
        .id();
    let p1_creature = (players == 3).then(|| scenario.add_creature(P1, "Bear", 2, 2).id());
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.len(), 1);
    finish_advokist_upkeep(&mut runner, advokist, expected, |_, player| {
        if expected.contains(&player) {
            OfferAnswer::Accept
        } else {
            OfferAnswer::Decline
        }
    });
    assert_eq!(plus_counters(&runner, advokist), 2);
    if let Some(creature) = p1_creature {
        assert_eq!(plus_counters(&runner, creature), 2);
    }
    assert_restricted_players(&runner, advokist, expected);
}

#[test]
fn orzhov_advokist_skips_creatureless_seat_in_duel() {
    check_creatureless_last_seat(2, &[P0]);
}

#[test]
fn orzhov_advokist_skips_creatureless_seat_in_multiplayer() {
    check_creatureless_last_seat(3, &[P0, P1]);
}

#[test]
fn orzhov_advokist_skips_all_offers_under_solemnity() {
    for solemnity in [false, true] {
        let mut scenario = advokist_scenario(2, Phase::Upkeep);
        let advokist = scenario
            .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
            .id();
        let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
        if solemnity {
            scenario.add_enchantment_from_oracle(
                P0,
                "Solemnity",
                "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.",
            );
        }
        let mut runner = scenario.build();
        let expected = if solemnity { &[][..] } else { &[P0, P1][..] };
        resolve_advokist_upkeep(&mut runner, advokist, expected, |_, _| OfferAnswer::Decline);
        assert_eq!(plus_counters(&runner, advokist), 0);
        assert_eq!(plus_counters(&runner, bear), 0);
        assert_restricted_players(&runner, advokist, &[]);
    }
}

#[test]
fn orzhov_advokist_excludes_prohibited_recipients() {
    let mut scenario = advokist_scenario(2, Phase::Upkeep);
    let advokist = scenario
        .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
        .id();
    let keepers = scenario
        .add_creature_from_oracle(
            P1,
            "Melira's Keepers",
            4,
            4,
            "This creature can't have counters put on it.",
        )
        .id();
    let chosen = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let other = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let candidates = [chosen, other];
    let mut runner = scenario.build();
    resolve_advokist_upkeep(&mut runner, advokist, &[P0, P1], |_, player| {
        if player == P1 {
            OfferAnswer::AcceptAndChoose {
                chosen,
                candidates: &candidates,
            }
        } else {
            OfferAnswer::Decline
        }
    });
    assert_eq!(plus_counters(&runner, chosen), 2);
    assert_eq!(plus_counters(&runner, other), 0);
    assert_eq!(plus_counters(&runner, keepers), 0);
    assert_restricted_players(&runner, advokist, &[P1]);
}

#[test]
fn orzhov_advokist_rechecks_after_recipient_owner_concedes() {
    for remaining in [false, true] {
        let mut scenario = advokist_scenario(3, Phase::Upkeep);
        let advokist = scenario
            .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
            .id();
        let stolen = scenario
            .add_creature(P2, "Stolen Bear", 2, 2)
            .controlled_by(P1)
            .id();
        let own = remaining.then(|| scenario.add_creature(P1, "Own Bear", 2, 2).id());
        let mut runner = scenario.build();
        resolve_advokist_upkeep(&mut runner, advokist, &[P0, P1], |runner, player| {
            if player == P0 {
                return OfferAnswer::Decline;
            }
            assert_eq!(runner.state().objects[&stolen].controller, P1);
            runner
                .act(GameAction::Concede { player_id: P2 })
                .expect("P2 can concede during P1's offer");
            assert!(!runner.state().battlefield.contains(&stolen));
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P1, .. }
            ));
            OfferAnswer::Accept
        });
        assert_eq!(
            runner
                .state()
                .player_actions_this_way
                .contains(&(P1, PlayerActionKind::AcceptedOptionalEffect)),
            remaining,
        );
        if let Some(own) = own {
            assert_eq!(plus_counters(&runner, own), 2);
            assert_restricted_players(&runner, advokist, &[P1]);
        } else {
            assert_eq!(plus_counters(&runner, advokist), 0);
            assert_restricted_players(&runner, advokist, &[]);
        }
    }
}

#[test]
fn orzhov_advokist_replacement_preserves_acceptance() {
    for (name, text, count) in [
        ("Hardened Scales", "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.", 3),
        ("Doubling Season", "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.", 4),
    ] {
        let mut scenario = advokist_scenario(2, Phase::Upkeep);
        let advokist = scenario
            .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
            .id();
        scenario.add_enchantment_from_oracle(P1, name, text);
        let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
        let mut runner = scenario.build();
        resolve_advokist_upkeep(&mut runner, advokist, &[P0, P1], |_, player| {
            if player == P1 {
                OfferAnswer::Accept
            } else {
                OfferAnswer::Decline
            }
        });
        assert_eq!(plus_counters(&runner, bear), count, "{name}");
        assert_restricted_players(&runner, advokist, &[P1]);
    }
}

#[test]
fn orzhov_advokist_refreshes_recipients_when_blossombind_owner_concedes() {
    use engine::game::effects::attach::attach_to;
    use engine::types::object_data::AttachTarget;

    const BLOSSOMBIND: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";
    let mut scenario = advokist_scenario(3, Phase::Untap);
    let advokist = scenario
        .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
        .id();
    let [first, second, enchanted] =
        std::array::from_fn(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
    let aura = scenario
        .add_enchantment_from_oracle(P2, "Blossombind", BLOSSOMBIND)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], BLOSSOMBIND)
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, enchanted);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(enchanted))
    );

    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.last().unwrap().source_id, advokist);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == advokist
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == advokist
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P1, cards, .. }
            if cards.len() == 2 && cards.contains(&first) && cards.contains(&second)
    ));

    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    assert!(!runner.state().battlefield.contains(&aura));
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P1, cards, .. }
            if cards.len() == 3 && [first, second, enchanted].iter().all(|id| cards.contains(id))
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![enchanted],
        })
        .unwrap();
    assert_eq!(plus_counters(&runner, enchanted), 2);
    assert_eq!(plus_counters(&runner, first), 0);
    assert_eq!(plus_counters(&runner, second), 0);
    assert_restricted_players(&runner, advokist, &[P1]);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn orzhov_advokist_retracts_acceptance_when_all_recipients_leave() {
    use engine::game::effects::attach::attach_to;
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("Control Magic and Grizzly Bears fixtures");
    let mut scenario = advokist_scenario(3, Phase::Untap);
    let advokist = scenario
        .add_creature_from_oracle(P0, "Orzhov Advokist", 1, 4, ORZHOV_ADVOKIST_ORACLE)
        .id();
    let bears: [_; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db));
    const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
    let auras: [_; 2] = std::array::from_fn(|_| {
        scenario
            .add_enchantment_from_oracle(P1, "Control Magic", CONTROL_MAGIC)
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], CONTROL_MAGIC)
            .id()
    });
    let mut runner = scenario.build();
    for (aura, bear) in auras.into_iter().zip(bears) {
        attach_to(runner.state_mut(), aura, bear);
    }

    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.last().unwrap().source_id, advokist);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == advokist
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == advokist
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P1, cards, .. }
            if cards.len() == 2 && bears.iter().all(|id| cards.contains(id))
    ));
    let acceptance = (P1, PlayerActionKind::AcceptedOptionalEffect);
    assert!(runner.state().player_actions_this_way.contains(&acceptance));

    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    // CR 800.4a: both Bears leave with their owner.
    assert!(bears
        .iter()
        .all(|id| !runner.state().battlefield.contains(id)));
    // CR 118.12 + CR 608.2d: the impossible placement cannot pay for the restriction.
    assert!(!runner.state().player_actions_this_way.contains(&acceptance));
    assert_restricted_players(&runner, advokist, &[]);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
