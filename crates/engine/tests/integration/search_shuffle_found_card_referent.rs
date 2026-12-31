//! CR 608.2c + CR 701.23a + CR 701.24a: a library search's own closing shuffle
//! names no card, so a later "It" in the same ability names the found card
//! (Savage Order, Nahiri, the Harbinger's −8), not the spell or the planeswalker.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ContinuousModification, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SAVAGE_ORDER: &str = "As an additional cost to cast this spell, sacrifice a creature with power 4 or greater.\nSearch your library for a Dinosaur creature card, put it onto the battlefield, then shuffle. It gains indestructible until your next turn.";
const NAHIRI: &str = "[+2]: You may discard a card. If you do, draw a card.\n[−2]: Exile target enchantment, tapped artifact, or tapped creature.\n[−8]: Search your library for an artifact or creature card, put it onto the battlefield, then shuffle. It gains haste. Return it to your hand at the beginning of the next end step.";
const DREADMAW: &str = "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)";
const MURDER: &str = "Destroy target creature.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

fn add_library_forests(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario
            .add_land_to_library_top(player, "Forest")
            .with_subtypes(vec!["Forest"]);
    }
}

fn add_murder(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn pass_priority_round(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..runner.state().players.len() {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    events
}

fn library_actions(events: &[GameEvent]) -> Vec<(usize, PlayerId, PlayerActionKind)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action:
                    action @ (PlayerActionKind::SearchedLibrary | PlayerActionKind::ShuffledLibrary),
                ..
            } => Some((index, *player_id, *action)),
            _ => None,
        })
        .collect()
}

fn library_arrivals(events: &[GameEvent]) -> Vec<(usize, ObjectId)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                ..
            } => Some((index, *object_id)),
            _ => None,
        })
        .collect()
}

fn assert_complete(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.pending_search_found_batch.is_none());
    assert!(state.active_library_searches.is_empty());
    assert!(state.active_search_decision_controls.is_empty());
}

fn assert_search_offers(runner: &GameRunner, player: PlayerId, candidates: &[ObjectId]) {
    let WaitingFor::SearchChoice {
        player: searcher,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the search prompts its player: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*searcher, player);
    assert_eq!(cards.as_slice(), candidates);
}

/// The affected sets of the transient effects that grant `keyword`.
fn keyword_grants(runner: &GameRunner, keyword: Keyword) -> Vec<TargetFilter> {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(
                    modification,
                    ContinuousModification::AddKeyword { keyword: granted } if *granted == keyword
                )
            })
        })
        .map(|effect| effect.affected.clone())
        .collect()
}

fn has_keyword(runner: &GameRunner, object: ObjectId, keyword: Keyword) -> bool {
    runner.state().objects[&object].has_keyword(&keyword)
}

/// Cast a zero-cost instant or sorcery at one object and resolve it.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).resolve();
    assert_complete(runner);
}

/// Pass priority, declaring no attackers or blockers, until `player`'s `phase`
/// holds priority on an empty stack.
fn advance_to_turn_phase(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..256 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == phase
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            other => panic!("unexpected turn prompt {other:?}"),
        }
    }
    panic!(
        "never reached {player:?}'s {phase:?}: {:?}",
        runner.state().waiting_for
    );
}

struct SavageOrderBoard {
    runner: GameRunner,
    spell: ObjectId,
    wurm: ObjectId,
    baloth: ObjectId,
    bears: ObjectId,
    dreadmaw: Option<ObjectId>,
    library_bears: ObjectId,
    murders: Vec<ObjectId>,
    opponent_murder: ObjectId,
    treason: ObjectId,
}

fn savage_order_board(with_dreadmaw: bool) -> SavageOrderBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wurm = scenario.add_creature(P0, "Craw Wurm", 6, 4).id();
    let baloth = scenario.add_creature(P0, "Enormous Baloth", 7, 7).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    add_library_forests(&mut scenario, P0, 3);
    add_library_forests(&mut scenario, P1, 3);
    let library_bears = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let dreadmaw = with_dreadmaw.then(|| {
        scenario
            .add_creature_to_library_top(P0, "Colossal Dreadmaw", 6, 6)
            .with_subtypes(vec!["Dinosaur"])
            .from_oracle_text(DREADMAW)
            .id()
    });
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Savage Order", false, SAVAGE_ORDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let murders = (0..3).map(|_| add_murder(&mut scenario, P0)).collect();
    let opponent_murder = add_murder(&mut scenario, P1);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P1, "Act of Treason", false, ACT_OF_TREASON)
        .with_mana_cost(ManaCost::zero())
        .id();
    SavageOrderBoard {
        runner: scenario.build(),
        spell,
        wurm,
        baloth,
        bears,
        dreadmaw,
        library_bears,
        murders,
        opponent_murder,
        treason,
    }
}

/// Cast Savage Order sacrificing Craw Wurm (CR 118.8 + CR 601.2h + CR 701.21a)
/// and let it resolve to its search prompt. Returns the resolution events.
fn cast_savage_order(board: &mut SavageOrderBoard) -> Vec<GameEvent> {
    let commit = board
        .runner
        .cast(board.spell)
        .payment_mode(CastPaymentMode::Auto)
        .sacrifice_with(&[board.wurm])
        .commit();
    let mut events = commit.events().to_vec();
    assert_eq!(
        commit.state().stack.len(),
        1,
        "Savage Order is on the stack"
    );
    // CR 118.8 + CR 601.2h: the additional cost is paid while casting.
    assert_eq!(commit.state().objects[&board.wurm].zone, Zone::Graveyard);
    events.extend(pass_priority_round(&mut board.runner));
    events
}

/// CR 608.2c + CR 400.7j + CR 611.2a + CR 702.12b: Savage Order's "It" is the
/// Dinosaur the search put onto the battlefield. It can't be destroyed this
/// turn or on the opponent's turn — even under the opponent's control — and the
/// effect ends as the caster's next turn begins.
#[test]
fn savage_order_found_dinosaur_survives_destruction_until_your_next_turn() {
    let mut board = savage_order_board(true);
    let dreadmaw = board.dreadmaw.expect("the Dinosaur is in the library");
    let mut events = cast_savage_order(&mut board);
    // CR 701.23a: the filter excludes the library Grizzly Bears.
    assert_search_offers(&board.runner, P0, &[dreadmaw]);
    events.extend(
        board
            .runner
            .act(GameAction::SelectCards {
                cards: vec![dreadmaw],
            })
            .unwrap()
            .events,
    );
    assert_complete(&board.runner);

    // CR 608.2c: search, then delivery, then shuffle, in the order written.
    let actions = library_actions(&events);
    let [(search, P0, PlayerActionKind::SearchedLibrary), (shuffle, P0, PlayerActionKind::ShuffledLibrary)] =
        actions.as_slice()
    else {
        panic!("P0 searches and then shuffles: {actions:?}");
    };
    let arrivals = library_arrivals(&events);
    let [(arrival, delivered)] = arrivals.as_slice() else {
        panic!("exactly one card enters from the library: {arrivals:?}");
    };
    assert_eq!(*delivered, dreadmaw);
    assert!(search < arrival && arrival < shuffle, "{events:?}");

    let state = board.runner.state();
    assert_eq!(state.objects[&dreadmaw].zone, Zone::Battlefield);
    assert_eq!(state.objects[&board.library_bears].zone, Zone::Library);
    assert_eq!(state.objects[&board.wurm].zone, Zone::Graveyard);
    assert_eq!(state.objects[&board.spell].zone, Zone::Graveyard);
    // CR 702.12b: the found Dinosaur, and only it, gains indestructible.
    assert!(has_keyword(
        &board.runner,
        dreadmaw,
        Keyword::Indestructible
    ));
    for other in [board.baloth, board.bears, board.wurm, board.spell] {
        assert!(
            !has_keyword(&board.runner, other, Keyword::Indestructible),
            "{other:?}"
        );
    }
    // CR 611.2c: the affected set is the found card, fixed at resolution.
    assert_eq!(
        keyword_grants(&board.runner, Keyword::Indestructible),
        vec![TargetFilter::SpecificObject { id: dreadmaw }]
    );

    // CR 701.8a + CR 702.12b: Murder can't destroy the Dinosaur ...
    cast_at(&mut board.runner, board.murders[0], dreadmaw);
    assert_eq!(
        board.runner.state().objects[&dreadmaw].zone,
        Zone::Battlefield
    );
    // ... while Murder still destroys a creature without indestructible.
    cast_at(&mut board.runner, board.murders[1], board.bears);
    assert_eq!(
        board.runner.state().objects[&board.bears].zone,
        Zone::Graveyard
    );

    // CR 514.2 + CR 611.2a: the effect outlasts this turn's cleanup, and it is
    // keyed to the caster's turn, not to the Dinosaur's controller.
    advance_to_turn_phase(&mut board.runner, P1, Phase::PreCombatMain);
    assert_eq!(board.runner.state().active_player, P1);
    cast_at(&mut board.runner, board.treason, dreadmaw);
    assert_eq!(board.runner.state().objects[&dreadmaw].controller, P1);
    cast_at(&mut board.runner, board.opponent_murder, dreadmaw);
    assert_eq!(
        board.runner.state().objects[&dreadmaw].zone,
        Zone::Battlefield
    );
    assert!(has_keyword(
        &board.runner,
        dreadmaw,
        Keyword::Indestructible
    ));

    // CR 611.2a: "until your next turn" ends as the caster's next turn begins.
    advance_to_turn_phase(&mut board.runner, P0, Phase::PreCombatMain);
    assert_eq!(board.runner.state().active_player, P0);
    assert_eq!(board.runner.state().objects[&dreadmaw].controller, P0);
    assert!(!has_keyword(
        &board.runner,
        dreadmaw,
        Keyword::Indestructible
    ));
    assert!(keyword_grants(&board.runner, Keyword::Indestructible).is_empty());
    cast_at(&mut board.runner, board.murders[2], dreadmaw);
    assert_eq!(
        board.runner.state().objects[&dreadmaw].zone,
        Zone::Graveyard
    );
}

#[derive(Debug, Clone, Copy)]
enum EmptySearch {
    CandidateDeclined,
    NoCandidate,
}

/// CR 701.23b + CR 609.3: a declined or candidate-less search finds nothing,
/// the library is still shuffled, and "It" names no object — neither the
/// spell nor the sacrificed creature gains indestructible.
#[test]
fn savage_order_empty_search_grants_indestructible_to_nothing() {
    for case in [EmptySearch::CandidateDeclined, EmptySearch::NoCandidate] {
        let mut board = savage_order_board(matches!(case, EmptySearch::CandidateDeclined));
        let mut events = cast_savage_order(&mut board);
        match (case, board.dreadmaw) {
            (EmptySearch::CandidateDeclined, Some(dreadmaw)) => {
                assert_search_offers(&board.runner, P0, &[dreadmaw]);
                events.extend(
                    board
                        .runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .unwrap()
                        .events,
                );
                assert_eq!(
                    board.runner.state().objects[&dreadmaw].zone,
                    Zone::Library,
                    "{case:?}"
                );
            }
            // CR 701.23b: with no eligible card the search completes during
            // resolution, without a search prompt.
            (EmptySearch::NoCandidate, None) => assert!(
                !matches!(
                    board.runner.state().waiting_for,
                    WaitingFor::SearchChoice { .. }
                ),
                "{:?}",
                board.runner.state().waiting_for
            ),
            (EmptySearch::CandidateDeclined, None) => {
                unreachable!("the declined-search board stages a Dinosaur in the library")
            }
            (EmptySearch::NoCandidate, Some(_)) => {
                unreachable!("the candidate-less board stages no Dinosaur")
            }
        }
        assert_complete(&board.runner);
        let actions = library_actions(&events);
        let [(_, P0, PlayerActionKind::SearchedLibrary), (_, P0, PlayerActionKind::ShuffledLibrary)] =
            actions.as_slice()
        else {
            panic!("{case:?}: P0 searches and still shuffles: {actions:?}");
        };
        assert!(library_arrivals(&events).is_empty(), "{case:?}");
        let state = board.runner.state();
        assert_eq!(state.objects[&board.wurm].zone, Zone::Graveyard, "{case:?}");
        assert_eq!(
            state.objects[&board.spell].zone,
            Zone::Graveyard,
            "{case:?}"
        );
        for object in state.objects.keys() {
            assert!(
                !has_keyword(&board.runner, *object, Keyword::Indestructible),
                "{case:?}: {object:?}"
            );
        }
        assert!(
            keyword_grants(&board.runner, Keyword::Indestructible).is_empty(),
            "{case:?}"
        );
    }
}

/// CR 608.2c + CR 702.10b + CR 302.6: Nahiri's −8 gives haste to the found
/// creature, which can attack the turn it enters; CR 603.7b + CR 603.7c: the
/// delayed trigger returns that same card to its owner's hand at the next end
/// step.
#[test]
fn nahiri_ultimate_found_creature_gains_haste_attacks_and_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nahiri = scenario
        .add_planeswalker_from_oracle(P0, "Nahiri, the Harbinger", "Nahiri", 9, NAHIRI)
        .id();
    add_library_forests(&mut scenario, P0, 3);
    add_library_forests(&mut scenario, P1, 3);
    let bears = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let mut runner = scenario.build();

    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: nahiri,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Nahiri's −8 activates")
        .events;
    assert_eq!(runner.state().stack.len(), 1, "the −8 is on the stack");
    assert_eq!(
        runner.state().objects[&nahiri].loyalty(Reader::Outside),
        Some(1)
    );
    events.extend(pass_priority_round(&mut runner));
    // CR 701.23a: the Forest is not an artifact or creature card.
    assert_search_offers(&runner, P0, &[bears]);
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![bears] })
            .unwrap()
            .events,
    );
    assert_complete(&runner);
    let arrivals: Vec<ObjectId> = library_arrivals(&events)
        .into_iter()
        .map(|(_, object)| object)
        .collect();
    assert_eq!(arrivals, vec![bears]);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert!(has_keyword(&runner, bears, Keyword::Haste));
    assert!(!has_keyword(&runner, nahiri, Keyword::Haste));

    // CR 702.10b + CR 302.6: the creature that entered this turn can attack.
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("the hasty Grizzly Bears attacks");
    for _ in 0..32 {
        if runner.state().phase == Phase::End {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            other => panic!("unexpected combat prompt {other:?}"),
        }
    }
    assert_eq!(runner.life(P1), 18, "the Grizzly Bears dealt combat damage");

    // CR 603.7c: the delayed trigger returns the found card at the end step.
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    pass_priority_round(&mut runner);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bears].owner, P0);
    assert_eq!(runner.state().objects[&nahiri].zone, Zone::Battlefield);
}
