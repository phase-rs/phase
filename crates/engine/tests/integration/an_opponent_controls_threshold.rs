//! "An opponent controls N or more [type]" asks whether one single opponent
//! controls N (CR 109.4 + CR 109.5). Opponents' permanents are never added
//! together, so the threshold boards here have two opponents. The trigger-order
//! tests for Defense of the Heart use two players.
//!
//! The five printed cards with this condition are covered: Tectonic Edge
//! (activation restriction), Razorlash Transmogrant (activation cost), Avatar of
//! Fury (spell cost), Defense of the Heart (intervening "if") and Walking Dream
//! (conditional static ability). Lashwhip Predator prints "your opponents
//! control", which does add opponents together, and guards that reading.

use engine::ai_support::legal_actions;
use engine::game::casting::can_activate_ability_now;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::perf_counters::{control_count_traversals, reset_control_count_traversals};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const TECTONIC_EDGE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this land: Destroy target nonbasic land. Activate only if an opponent controls four or more lands.";
const RAZORLASH_TRANSMOGRANT: &str = "This creature can't block.\n{4}{B}{B}: Return this card from your graveyard to the battlefield with a +1/+1 counter on it. This ability costs {4} less to activate if an opponent controls four or more nonbasic lands.";
const AVATAR_OF_FURY: &str = "If an opponent controls seven or more lands, this spell costs {6} less to cast.\nFlying\n{R}: This creature gets +1/+0 until end of turn.";
const DEFENSE_OF_THE_HEART: &str = "At the beginning of your upkeep, if an opponent controls three or more creatures, sacrifice this enchantment, search your library for up to two creature cards, put those cards onto the battlefield, then shuffle.";
const WALKING_DREAM: &str = "This creature can't be blocked.\nThis creature doesn't untap during your untap step if an opponent controls two or more creatures.";
const LASHWHIP_PREDATOR: &str =
    "This spell costs {2} less to cast if your opponents control three or more creatures.\nReach";

/// Tectonic Edge's "Destroy target nonbasic land" ability; index 0 is its mana ability.
const DESTROY: usize = 1;

fn three_players(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(phase);
    scenario
}

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn add_basics(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(player, ManaColor::Green);
    }
}

fn add_creatures(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_creature(player, "Grizzly Bears", 2, 2).id())
        .collect()
}

/// Tectonic Edge is itself a nonbasic land, so opponents' copies also serve as
/// the nonbasic lands these tests count and target.
fn add_edges(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| {
            scenario
                .add_land_from_oracle(player, "Tectonic Edge", TECTONIC_EDGE)
                .id()
        })
        .collect()
}

fn activation(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn offers_activation(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index
        )
    })
}

fn offers_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn lands_controlled_by(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.controller == player
                && object
                    .card_types
                    .core_types
                    .contains(&engine::types::card_type::CoreType::Land)
        })
        .count()
}

// --- Tectonic Edge ---

/// P0 controls Tectonic Edge and four basics (five lands) with {1} available.
/// P1 controls `p1_basics` basics; P2 controls two basics and one nonbasic land.
/// Returns the runner, P0's Tectonic Edge and P2's nonbasic land.
fn edge_board(p1_basics: usize) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = three_players(Phase::PreCombatMain);
    let edge = add_edges(&mut scenario, P0, 1)[0];
    add_basics(&mut scenario, P0, 4);
    add_basics(&mut scenario, P1, p1_basics);
    add_basics(&mut scenario, P2, 2);
    let target = add_edges(&mut scenario, P2, 1)[0];
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    (scenario.build(), edge, target)
}

/// CR 602.5: the ability can't be activated while no single opponent controls
/// four lands, even though P1's three and P2's three make six, and even though
/// P0 controls five.
#[test]
fn tectonic_edge_does_not_add_opponents_lands_together() {
    let (mut runner, edge, target) = edge_board(3);
    assert!(!offers_activation(&runner, edge, DESTROY));
    assert!(runner.act(activation(edge, DESTROY)).is_err());
    assert_eq!(zone(&runner, edge), Zone::Battlefield);
    assert_eq!(zone(&runner, target), Zone::Battlefield);

    // One more land for P1 is the only difference.
    let (runner, edge, _) = edge_board(4);
    assert!(offers_activation(&runner, edge, DESTROY));
}

/// The target needn't belong to the opponent who controls four lands.
#[test]
fn tectonic_edge_can_target_a_land_of_the_opponent_with_fewer_lands() {
    let (mut runner, edge, target) = edge_board(4);
    let outcome = runner
        .activate(edge, DESTROY)
        .target_object(target)
        .resolve();
    outcome.assert_zone(&[edge, target], Zone::Graveyard);
}

/// CR 602.5: the restriction is checked only as the ability is activated.
#[test]
fn tectonic_edge_checks_the_land_count_only_on_activation() {
    let mut scenario = three_players(Phase::PreCombatMain);
    let edges = add_edges(&mut scenario, P0, 3);
    add_basics(&mut scenario, P1, 2);
    let targets = add_edges(&mut scenario, P1, 2);
    add_basics(&mut scenario, P2, 3);
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 3]));
    let mut runner = scenario.build();

    for (&edge, &target) in edges.iter().zip(&targets) {
        runner
            .act(activation(edge, DESTROY))
            .expect("P1 controls four lands");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("a nonbasic land is a legal target");
        if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("the pool pays {1}");
        }
        assert_eq!(zone(&runner, edge), Zone::Graveyard);
    }
    assert_eq!(runner.state().stack.len(), 2);
    assert!(offers_activation(&runner, edges[2], DESTROY));

    runner.resolve_top();
    assert_eq!(zone(&runner, targets[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, targets[0]), Zone::Battlefield);
    assert_eq!(lands_controlled_by(&runner, P1), 3);

    runner.resolve_top();
    assert_eq!(zone(&runner, targets[0]), Zone::Graveyard);
    assert_eq!(lands_controlled_by(&runner, P1), 2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(!offers_activation(&runner, edges[2], DESTROY));
}

/// CR 602.5: one legality check in a four-player game reads the battlefield once
/// for the condition, whichever opponent qualifies, and still needs a single
/// opponent with four lands.
#[test]
fn tectonic_edge_counts_every_opponents_lands_in_one_battlefield_traversal() {
    for (opponents_lands, qualifies) in [
        ([3, 3, 3], false),
        ([4, 0, 0], true),
        ([0, 4, 0], true),
        ([0, 0, 4], true),
        ([3, 3, 4], true),
        ([4, 4, 4], true),
    ] {
        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        // P0's five lands never count. Every board has a nonbasic land to target.
        let edge = add_edges(&mut scenario, P0, 2)[0];
        add_basics(&mut scenario, P0, 3);
        for (player, lands) in [P1, P2, P3].into_iter().zip(opponents_lands) {
            add_basics(&mut scenario, player, lands);
        }
        scenario.with_mana_pool(P0, pool(&[ManaType::Colorless]));
        let runner = scenario.build();

        reset_control_count_traversals();
        assert_eq!(
            can_activate_ability_now(runner.state(), P0, edge, DESTROY),
            qualifies,
            "{opponents_lands:?}"
        );
        assert_eq!(control_count_traversals(), 1, "{opponents_lands:?}");
        assert_eq!(
            offers_activation(&runner, edge, DESTROY),
            qualifies,
            "{opponents_lands:?}"
        );
    }
}

// --- Razorlash Transmogrant ---

/// Razorlash Transmogrant in P0's graveyard with exactly {B}{B} available. P1
/// also controls five basics; P2 controls three nonbasic lands.
fn razorlash_board(p1_nonbasics: usize) -> (GameRunner, ObjectId) {
    let mut scenario = three_players(Phase::PreCombatMain);
    let razorlash = scenario
        .add_creature_to_graveyard(P0, "Razorlash Transmogrant", 3, 1)
        .as_artifact_creature()
        .from_oracle_text(RAZORLASH_TRANSMOGRANT)
        .id();
    add_basics(&mut scenario, P1, 5);
    add_edges(&mut scenario, P1, p1_nonbasics);
    add_edges(&mut scenario, P2, 3);
    scenario.with_mana_pool(P0, pool(&[ManaType::Black; 2]));
    (scenario.build(), razorlash)
}

/// CR 601.2f + CR 602.2b: the reduction needs one opponent with four nonbasic
/// lands. Three each isn't enough, and P1's basics don't count.
#[test]
fn razorlash_transmogrant_does_not_add_opponents_nonbasic_lands_together() {
    let (mut runner, razorlash) = razorlash_board(3);
    assert!(!offers_activation(&runner, razorlash, 0));
    assert!(runner.act(activation(razorlash, 0)).is_err());
    assert_eq!(zone(&runner, razorlash), Zone::Graveyard);

    let (runner, razorlash) = razorlash_board(4);
    assert!(offers_activation(&runner, razorlash, 0));
}

/// CR 601.2f + CR 602.2b: with four nonbasic lands under P1, {B}{B} pays for it.
#[test]
fn razorlash_transmogrant_is_reduced_by_one_opponents_four_nonbasic_lands() {
    let (mut runner, razorlash) = razorlash_board(4);
    let outcome = runner.activate(razorlash, 0).resolve();
    outcome.assert_zone(&[razorlash], Zone::Battlefield);
    outcome.assert_counters(razorlash, CounterType::Plus1Plus1, 1);
    assert_eq!(outcome.mana_pool_total(P0), 0);
}

// --- Avatar of Fury ---

/// Avatar of Fury in P0's hand with exactly {R}{R} available; P2 has six lands.
fn avatar_board(p1_lands: usize) -> (GameRunner, ObjectId) {
    let mut scenario = three_players(Phase::PreCombatMain);
    let avatar = scenario
        .add_creature_to_hand_from_oracle(P0, "Avatar of Fury", 6, 6, AVATAR_OF_FURY)
        .with_mana_cost(ManaCost::Cost {
            generic: 6,
            shards: vec![ManaCostShard::Red; 2],
        })
        .id();
    add_basics(&mut scenario, P1, p1_lands);
    add_basics(&mut scenario, P2, 6);
    scenario.with_mana_pool(P0, pool(&[ManaType::Red; 2]));
    (scenario.build(), avatar)
}

/// CR 601.2f: six lands each is no reduction; seven under one opponent is.
#[test]
fn avatar_of_fury_does_not_add_opponents_lands_together() {
    let (mut runner, avatar) = avatar_board(6);
    assert!(!offers_cast(&runner, avatar));
    let cast = cast_action(&runner, avatar);
    assert!(runner.act(cast).is_err());
    assert_eq!(zone(&runner, avatar), Zone::Hand);

    let (mut runner, avatar) = avatar_board(7);
    assert!(offers_cast(&runner, avatar));
    let outcome = runner.cast(avatar).resolve();
    outcome.assert_zone(&[avatar], Zone::Battlefield);
    assert_eq!(outcome.mana_pool_total(P0), 0);
}

// --- Defense of the Heart ---

struct DefenseBoard {
    runner: GameRunner,
    defense: ObjectId,
    library: [ObjectId; 2],
    p1_creatures: Vec<ObjectId>,
    /// A creature card in P2's hand that can join P2's two creatures.
    p2_reserve: ObjectId,
}

/// P0's upkeep has begun. P0 controls Defense of the Heart and has two creature
/// cards in the library; P2 controls two creatures.
fn defense_upkeep(p1_creatures: usize) -> DefenseBoard {
    let mut scenario = three_players(Phase::Untap);
    let defense = scenario
        .add_enchantment_from_oracle(P0, "Defense of the Heart", DEFENSE_OF_THE_HEART)
        .id();
    let library = [
        scenario
            .add_creature_to_library_top(P0, "Llanowar Elves", 1, 1)
            .id(),
        scenario
            .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
            .id(),
    ];
    let p1_creatures = add_creatures(&mut scenario, P1, p1_creatures);
    add_creatures(&mut scenario, P2, 2);
    let p2_reserve = scenario
        .add_creature_to_hand(P2, "Grizzly Bears", 2, 2)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);
    DefenseBoard {
        runner,
        defense,
        library,
        p1_creatures,
        p2_reserve,
    }
}

/// Resolve the trigger, find both creature cards, and check the whole effect.
fn assert_defense_resolves(board: &mut DefenseBoard) {
    let runner = &mut board.runner;
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::SearchChoice { player: P0, .. }
        ),
        "expected the library search, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: board.library.to_vec(),
        })
        .expect("both creature cards can be found");
    runner.advance_until_stack_empty();
    assert_eq!(zone(runner, board.defense), Zone::Graveyard);
    for card in board.library {
        assert_eq!(zone(runner, card), Zone::Battlefield);
        assert_eq!(runner.state().objects[&card].controller, P0);
    }
}

/// CR 603.4: with two creatures each, no single opponent controls three, so the
/// ability doesn't trigger at all.
#[test]
fn defense_of_the_heart_does_not_add_opponents_creatures_together() {
    let board = defense_upkeep(2);
    assert!(board.runner.state().stack.is_empty());
    assert_eq!(zone(&board.runner, board.defense), Zone::Battlefield);

    assert_eq!(defense_upkeep(3).runner.state().stack.len(), 1);
}

#[test]
fn defense_of_the_heart_triggers_for_one_opponent_with_three_creatures() {
    let mut board = defense_upkeep(3);
    assert_eq!(board.runner.state().stack.len(), 1);
    assert_defense_resolves(&mut board);
}

/// CR 603.4: the condition is checked again on resolution. If no opponent
/// controls three creatures then, the ability does nothing.
#[test]
fn defense_of_the_heart_does_nothing_if_no_opponent_qualifies_on_resolution() {
    let mut board = defense_upkeep(3);
    assert_eq!(board.runner.state().stack.len(), 1);
    move_to_zone(
        board.runner.state_mut(),
        board.p1_creatures[0],
        Zone::Graveyard,
        &mut Vec::new(),
    );
    board.runner.advance_until_stack_empty();
    assert!(board.runner.state().stack.is_empty());
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(zone(&board.runner, board.defense), Zone::Battlefield);
    for card in board.library {
        assert_eq!(zone(&board.runner, card), Zone::Library);
    }
}

/// CR 603.4: the opponent who qualifies on resolution needn't be the one who
/// qualified when the ability triggered.
#[test]
fn defense_of_the_heart_resolves_for_a_different_opponent() {
    let mut board = defense_upkeep(3);
    assert_eq!(board.runner.state().stack.len(), 1);
    let state = board.runner.state_mut();
    move_to_zone(
        state,
        board.p1_creatures[0],
        Zone::Graveyard,
        &mut Vec::new(),
    );
    move_to_zone(state, board.p2_reserve, Zone::Battlefield, &mut Vec::new());
    assert_eq!(state.objects[&board.p2_reserve].controller, P2);
    assert_defense_resolves(&mut board);
}

/// Two Defenses of the Heart under P0's control, in a two-player game.
struct TwoDefenses {
    runner: GameRunner,
    first: ObjectId,
    /// Owned by P1 when `steal` is set, by P0 otherwise.
    second: ObjectId,
    steal: Option<ObjectId>,
    elves: [ObjectId; 3],
    /// The only creature card in P0's library.
    elesh_norn: ObjectId,
}

/// P0's upkeep has begun and P1 controls three Llanowar Elves, so both Defenses
/// have triggered. If `stolen`, P0 controls P1's copy through Steal Enchantment.
fn two_defenses(stolen: bool) -> TwoDefenses {
    let db = shared_card_db().expect("the card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let second_owner = if stolen { P1 } else { P0 };
    let second = scenario
        .add_enchantment_from_oracle(second_owner, "Defense of the Heart", DEFENSE_OF_THE_HEART)
        .id();
    // CR 303.4f: it enters attached to the only enchantment there is.
    let steal =
        stolen.then(|| scenario.add_real_card(P0, "Steal Enchantment", Zone::Battlefield, db));
    let first = scenario
        .add_enchantment_from_oracle(P0, "Defense of the Heart", DEFENSE_OF_THE_HEART)
        .id();
    let elves =
        [(); 3].map(|()| scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db));
    let elesh_norn = scenario.add_real_card(P0, "Elesh Norn, Grand Cenobite", Zone::Library, db);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());

    let objects = &runner.state().objects;
    if let Some(steal) = steal {
        assert_eq!(
            objects[&steal].attached_to,
            Some(AttachTarget::Object(second))
        );
    }
    assert_eq!(objects[&first].owner, P0);
    assert_eq!(objects[&first].controller, P0);
    assert_eq!(objects[&second].owner, second_owner);
    assert_eq!(objects[&second].controller, P0);

    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);
    TwoDefenses {
        runner,
        first,
        second,
        steal,
        elves,
        elesh_norn,
    }
}

/// CR 603.3b: P0 orders the two abilities. Whichever resolves first sacrifices its
/// source and finds Elesh Norn, Grand Cenobite, whose -2/-2 kills P1's Elves
/// (CR 704.5f), so the other ability does nothing (CR 603.4). The order decides
/// which Defense survives, and Steal Enchantment goes with P1's copy (CR 704.5m).
#[test]
fn a_stolen_defense_of_the_heart_makes_the_trigger_order_a_choice() {
    for stolen_first in [false, true] {
        let mut board = two_defenses(true);
        let steal = board.steal.expect("the stolen board has Steal Enchantment");
        let (resolves_first, survivor) = if stolen_first {
            (board.second, board.first)
        } else {
            (board.first, board.second)
        };
        let runner = &mut board.runner;

        let sources: Vec<ObjectId> = match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { player, triggers } => {
                assert_eq!(*player, P0);
                triggers.iter().map(|trigger| trigger.source_id).collect()
            }
            other => panic!(
                "P0 orders the two Defense triggers, got {other:?} with {} abilities on the stack",
                runner.state().stack.len()
            ),
        };
        assert_eq!(sources.len(), 2);
        assert!(sources.contains(&board.first) && sources.contains(&board.second));

        // The last ability put on the stack resolves first.
        let mut order = vec![0, 1];
        order.sort_by_key(|&index| sources[index] == resolves_first);
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("P0 may put the abilities on the stack in either order");
        assert_eq!(runner.state().stack.len(), 2);
        assert_eq!(
            runner.state().stack.last().unwrap().source_id,
            resolves_first
        );

        runner.advance_until_stack_empty();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::SearchChoice { player: P0, .. }
            ),
            "expected the library search, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![board.elesh_norn],
            })
            .expect("Elesh Norn can be found");
        runner.advance_until_stack_empty();

        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(zone(runner, board.elesh_norn), Zone::Battlefield);
        assert_eq!(runner.state().objects[&board.elesh_norn].controller, P0);
        for elf in board.elves {
            assert_eq!(zone(runner, elf), Zone::Graveyard);
        }
        assert_eq!(zone(runner, resolves_first), Zone::Graveyard);
        assert_eq!(zone(runner, survivor), Zone::Battlefield);
        assert_eq!(runner.state().objects[&survivor].controller, P0);
        if stolen_first {
            assert_eq!(zone(runner, steal), Zone::Graveyard);
        } else {
            assert_eq!(zone(runner, steal), Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&steal].attached_to,
                Some(AttachTarget::Object(survivor))
            );
        }
    }
}

/// Two copies P0 both owns and controls go on the stack without an order prompt.
#[test]
fn two_owned_defenses_of_the_heart_need_no_order() {
    let board = two_defenses(false);
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "no order prompt, got {:?}",
        state.waiting_for
    );
    let sources: Vec<ObjectId> = state.stack.iter().map(|entry| entry.source_id).collect();
    assert_eq!(sources.len(), 2);
    assert!(sources.contains(&board.first) && sources.contains(&board.second));
}

// --- Walking Dream ---

/// Run P0's untap step with Walking Dream and another creature tapped, P2
/// controlling one creature. Returns whether each is still tapped.
fn untap_walking_dream(p1_creatures: usize) -> (bool, bool) {
    let mut scenario = three_players(Phase::Untap);
    let dream = scenario
        .add_creature_from_oracle(P0, "Walking Dream", 3, 3, WALKING_DREAM)
        .id();
    let other = add_creatures(&mut scenario, P0, 1)[0];
    add_creatures(&mut scenario, P1, p1_creatures);
    add_creatures(&mut scenario, P2, 1);
    let mut runner = scenario.build();
    for id in [dream, other] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);
    let objects = &runner.state().objects;
    (objects[&dream].tapped, objects[&other].tapped)
}

/// CR 502.3: one creature each doesn't keep Walking Dream tapped; two under one
/// opponent do, while P0's other creature untaps either way.
#[test]
fn walking_dream_does_not_add_opponents_creatures_together() {
    assert_eq!(untap_walking_dream(1), (false, false));
    assert_eq!(untap_walking_dream(2), (true, false));
}

// --- Lashwhip Predator: the collective "your opponents control" ---

/// Lashwhip Predator in P0's hand with {2}{G}{G} available, exactly {2} short of
/// its full cost. P2 controls one creature.
fn lashwhip_board(p1_creatures: usize) -> (GameRunner, ObjectId) {
    let mut scenario = three_players(Phase::PreCombatMain);
    let predator = scenario
        .add_creature_to_hand_from_oracle(P0, "Lashwhip Predator", 5, 7, LASHWHIP_PREDATOR)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green; 2],
        })
        .id();
    add_creatures(&mut scenario, P1, p1_creatures);
    add_creatures(&mut scenario, P2, 1);
    scenario.with_mana_pool(P0, pool(&[ManaType::Green; 4]));
    (scenario.build(), predator)
}

/// CR 601.2f: "your opponents control three or more" counts all opponents'
/// creatures together, so two and one are enough and one and one aren't.
#[test]
fn lashwhip_predator_still_adds_opponents_creatures_together() {
    let (mut runner, predator) = lashwhip_board(2);
    let outcome = runner.cast(predator).resolve();
    outcome.assert_zone(&[predator], Zone::Battlefield);
    assert_eq!(outcome.mana_pool_total(P0), 0);

    let (mut runner, predator) = lashwhip_board(1);
    assert!(!offers_cast(&runner, predator));
    let cast = cast_action(&runner, predator);
    assert!(runner.act(cast).is_err());
}
