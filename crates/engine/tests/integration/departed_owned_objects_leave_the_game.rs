//! CR 800.4a: when a player leaves the game, all objects they own leave with them.
//! Outside the game is not a zone (CR 400.11), so those cards are absent from exile queries.
//! Objects the leaver still controls after their control effects end are exiled.
//!
//! Pull from Eternity ("Put target face-up exiled card into its owner's graveyard.") and
//! Riftsweeper ("When this creature enters, choose target face-up exiled card. Its owner shuffles
//! it into their library.") read exile from both sides of that line.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, ManaChoice, PersistedGameState,
    ReplacementChoiceKind, ShardChoice, WaitingFor, ZoneDeparture,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);

/// P1 owns a card in every zone and controls P0's Hill Giant. P2 owns a card in exile. P0 holds
/// `spell` and has the lands for it.
struct Board {
    runner: GameRunner,
    spell: ObjectId,
    /// P1's cards, each with its name and where it is.
    owned: Vec<(ObjectId, &'static str, Zone)>,
    borrowed: ObjectId,
    survivors_exiled: ObjectId,
}

fn board(spell: &str, land: &str, lands: usize) -> Board {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    for _ in 0..lands {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let owned = [
        ("Shivan Dragon", Zone::Hand),
        ("Serra Angel", Zone::Library),
        ("Craw Wurm", Zone::Graveyard),
        ("Runeclaw Bear", Zone::Battlefield),
        ("Grizzly Bears", Zone::Exile),
    ]
    .into_iter()
    .map(|(name, zone)| (scenario.add_real_card(P1, name, zone, db), name, zone))
    .collect();
    let borrowed = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .controlled_by(P1)
        .id();
    let survivors_exiled = scenario.add_real_card(P2, "Lightning Bolt", Zone::Exile, db);
    Board {
        runner: scenario.build(),
        spell,
        owned,
        borrowed,
        survivors_exiled,
    }
}

impl Board {
    fn owned_in(&self, zone: Zone) -> ObjectId {
        self.owned
            .iter()
            .find(|(_, _, at)| *at == zone)
            .map(|&(id, _, _)| id)
            .expect("P1 owns a card in this zone")
    }

    fn p1_concedes(&mut self) {
        self.runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("a player may concede at any time");
        let state = self.runner.state();
        assert!(state.eliminated_players.contains(&P1), "reach: P1 left");
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "reach: P0 and P2 play on"
        );
    }

    fn cast_spell(&mut self) -> Result<(), String> {
        let card_id = self.runner.state().objects[&self.spell].card_id;
        self.runner
            .act(GameAction::CastSpell {
                object_id: self.spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .map(|_| ())
            .map_err(|error| format!("{error:?}"))
    }

    fn pass_until_the_stack_is_empty(&mut self) {
        for _ in 0..12 {
            if self.runner.state().stack.is_empty() {
                return;
            }
            self.runner
                .act(GameAction::PassPriority)
                .expect("passing priority is legal");
        }
        panic!("the stack never resolved");
    }
}

/// The objects P0 is asked to choose a target among.
fn offered_targets(state: &GameState) -> Vec<ObjectId> {
    let (WaitingFor::TargetSelection {
        player: P0,
        selection,
        ..
    }
    | WaitingFor::TriggerTargetSelection {
        player: P0,
        selection,
        ..
    }) = &state.waiting_for
    else {
        panic!("expected P0's target prompt, got {:?}", state.waiting_for);
    };
    let mut offered: Vec<ObjectId> = selection
        .current_legal_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => *id,
            TargetRef::Player(player) => panic!("{player:?} is no exiled card"),
        })
        .collect();
    offered.sort_by_key(|id| id.0);
    offered
}

fn assert_only_the_owned_cards_left(state: &GameState, board: &Board) {
    for &(id, name, zone) in &board.owned {
        assert!(left_the_game(state, id), "{name} left from {zone:?}");
        // CR 603.10a + CR 608.2h: what happened is still on record, with the card as it was.
        let record = state
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == id && record.departure.left_game())
            .expect("the departure is recorded");
        assert_eq!(record.name, name);
        assert_eq!(record.owner, P1);
        assert_eq!(record.from_zone, Some(zone));
        assert_eq!(record.departure, ZoneDeparture::LeftGame, "{name}");
    }
    assert!(
        state.objects.values().all(|object| object.owner != P1),
        "CR 800.4a: nothing P1 owns is still an object of the game"
    );

    let borrowed = &state.objects[&board.borrowed];
    assert_eq!(borrowed.owner, P0);
    assert_eq!(borrowed.zone, Zone::Exile);
    assert!(
        state.exile.contains(&board.borrowed),
        "CR 800.4a: the creature P1 only controlled is exiled"
    );
    assert!(state.zone_changes_this_turn.iter().any(
        |record| record.object_id == board.borrowed && record.departure == ZoneDeparture::Moved
    ));
    assert!(
        state.exile.contains(&board.survivors_exiled),
        "P2's exiled card is not touched"
    );
}

/// CR 800.4a: the leaver's cards leave every zone, exile included. The creature they controlled
/// but did not own is exiled and stays there. A save made afterwards brings nothing back.
#[test]
fn owned_cards_leave_every_zone_and_a_controlled_one_is_exiled() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.p1_concedes();
    assert_only_the_owned_cards_left(board.runner.state(), &board);

    let save = serde_json::to_value(PersistedGameState::capture(board.runner.state().clone()))
        .expect("the game saves");
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    assert_only_the_owned_cards_left(&restored, &board);
}

/// Pull from Eternity while P1 is in the game: their exiled card is a target like P2's.
#[test]
fn pull_from_eternity_targets_a_present_players_exiled_card() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.cast_spell().expect("two exiled cards are targets");
    let mut expected = [board.owned_in(Zone::Exile), board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);
}

/// CR 800.4a + CR 400.11c: once P1 left, Pull from Eternity can target the creature exiled
/// because P1 controlled it, and P2's card, but no card P1 owned, whichever zone it left from.
/// It moves the creature to its owner's graveyard like any exiled card.
#[test]
fn pull_from_eternity_cannot_target_a_departed_players_card() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.p1_concedes();
    board.cast_spell().expect("two exiled cards are targets");
    let mut expected = [board.borrowed, board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);
    let departed = board.owned_in(Zone::Exile);
    assert!(
        board
            .runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(departed)),
            })
            .is_err(),
        "naming the departed card is refused"
    );

    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.borrowed)),
        })
        .expect("the exiled creature is a legal target");
    board.pass_until_the_stack_is_empty();
    let state = board.runner.state();
    assert_eq!(state.objects[&board.borrowed].zone, Zone::Graveyard);
    assert!(state.players[usize::from(P0.0)]
        .graveyard
        .contains(&board.borrowed));
    assert!(state.players[usize::from(P1.0)].graveyard.is_empty());
}

/// CR 601.2c: with nothing in exile but what a departed player owned, there is no target, so
/// Pull from Eternity can't be cast.
#[test]
fn a_departed_players_card_is_no_reason_to_cast_pull_from_eternity() {
    for p1_leaves in [false, true] {
        let db = shared_card_db().expect("the integration card fixture is committed");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Exile, db);
        scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db);
        let mut runner = scenario.build();
        if p1_leaves {
            runner
                .act(GameAction::Concede { player_id: P1 })
                .expect("a player may concede at any time");
            assert!(runner.state().exile.is_empty());
        }
        let card_id = runner.state().objects[&pull].card_id;
        let cast = runner.act(GameAction::CastSpell {
            object_id: pull,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        assert_eq!(cast.is_ok(), !p1_leaves, "p1_leaves = {p1_leaves}");
        if p1_leaves {
            assert_eq!(runner.state().objects[&pull].zone, Zone::Hand);
        }
    }
}

/// The same for a triggered ability: Riftsweeper offers the two cards still in exile, and
/// shuffles the chosen one into its owner's library. P1's library stays empty.
#[test]
fn riftsweeper_cannot_choose_a_departed_players_card() {
    let mut board = board("Riftsweeper", "Forest", 2);
    board.p1_concedes();
    board.cast_spell().expect("Riftsweeper can be cast");
    for _ in 0..4 {
        if !matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ) {
            break;
        }
        board
            .runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let mut expected = [board.borrowed, board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);

    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.survivors_exiled)),
        })
        .expect("P2's exiled card is a legal target");
    board.pass_until_the_stack_is_empty();
    let state = board.runner.state();
    assert_eq!(state.objects[&board.survivors_exiled].zone, Zone::Library);
    assert!(state.library_of(P2).contains(&board.survivors_exiled));
    assert!(state.library_of(P1).is_empty());
}

/// P0 casts `aggression`, their Act of Aggression, on P1's `creature` and pays its {R/P} with mana.
fn p0_takes(runner: &mut GameRunner, aggression: ObjectId, creature: ObjectId) {
    let card_id = runner.state().objects[&aggression].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: aggression,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 can cast Act of Aggression");
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(creature)),
            },
            WaitingFor::PhyrexianPayment { shards, .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana; shards.len()],
            },
            other => panic!("unexpected prompt while casting Act of Aggression: {other:?}"),
        };
        runner.act(action).expect("the answer is legal");
    }
    let stolen = &runner.state().objects[&creature];
    assert_eq!((stolen.owner, stolen.controller), (P1, P0), "reach");
}

/// CR 113.7a + CR 608.2h: an ability on the stack outlives its source. P0 took P1's Spikeshot
/// Goblin with Act of Aggression, made it larger with Giant Growth and activated it. When P1
/// leaves, the Goblin is no longer an object of the game, and the ability deals damage equal to
/// the power it last had, not the printed 1.
#[test]
fn a_departed_sources_ability_uses_its_last_known_power() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aggression = scenario.add_real_card(P0, "Act of Aggression", Zone::Hand, db);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let goblin = scenario.add_real_card(P1, "Spikeshot Goblin", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.cast(growth).target_object(goblin).resolve();
    p0_takes(&mut runner, aggression, goblin);
    let stolen = &runner.state().objects[&goblin];
    assert_eq!(stolen.power(Reader::Outside), Some(4), "reach");

    runner
        .act(GameAction::ActivateAbility {
            source_id: goblin,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 controls the Goblin, which has haste, and has {R}");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("P2 is a legal target");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is on the stack"
    );
    assert!(
        runner.state().objects[&goblin].tapped,
        "reach: its cost is paid"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(left_the_game(runner.state(), goblin));
    assert_eq!(runner.state().stack.len(), 1, "CR 113.7a: it stays there");
    let before = runner.life(P2);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P2), before - 4);
}

/// P0 exiled P1's `spell` with Gonti, Lord of Luxury ("You may cast that card for as long as it
/// remains exiled, and mana of any type can be spent to cast that spell."), and has priority in the
/// main phase of `turn`. P0 controls `permanents` too, holds a Hill Giant, and P2 controls
/// `opposing`.
fn p0_may_cast_p1s_card(
    spell: &str,
    turn: PlayerId,
    permanents: &[&str],
    opposing: &[&str],
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    p0_may_cast_p1s_card_with(spell, turn, permanents, opposing, |_| {})
}

/// [`p0_may_cast_p1s_card`], with what `add_more` adds to the board too.
fn p0_may_cast_p1s_card_with(
    spell: &str,
    turn: PlayerId,
    permanents: &[&str],
    opposing: &[&str],
    add_more: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let gonti = scenario.add_real_card(P0, "Gonti, Lord of Luxury", Zone::Hand, db);
    let in_hand = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db);
    for _ in 0..9 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let permanents = permanents
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    for name in opposing {
        scenario.add_real_card(P2, name, Zone::Battlefield, db);
    }
    let spell = scenario.add_real_card(P1, spell, Zone::Library, db);
    for player in [P0, P1, P2] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
    add_more(&mut scenario);
    let mut runner = scenario.build();
    announce(&mut runner, gonti, CastPaymentMode::Auto);
    let at_turn = |state: &GameState| {
        state.active_player == turn
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && state.waiting_for == (WaitingFor::Priority { player: P0 })
    };
    for _ in 0..150 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if at_turn(runner.state()) => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { player: P0, .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::DigChoice { player: P0, .. } => {
                GameAction::SelectCards { cards: vec![spell] }
            }
            other => panic!("unexpected prompt before the main phase of {turn:?}: {other:?}"),
        };
        runner.act(action).expect("the answer is legal");
    }
    assert!(at_turn(runner.state()), "reach: P0 may act in that turn");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile, "reach");
    (runner, spell, permanents, in_hand)
}

fn saved_and_restored(runner: &GameRunner) -> GameRunner {
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the game saves");
    GameRunner::from_state(
        serde_json::from_value::<PersistedGameState>(save)
            .expect("the save parses")
            .into_game_state()
            .expect("the save restores"),
    )
}

/// P0 begins to cast `spell`.
fn announce(runner: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        })
        .expect("P0 may cast the card");
}

/// P1 leaves while P0 is casting their card. CR 800.4a: the spell leaves the game, so the question
/// P0 was asked is gone. P0 had priority when the cast began, and nobody else has been given it
/// since (CR 117.3c), so P0 has it again, whoever's turn it is.
fn p1_leaves_and_p0_has_priority(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    let asked = runner.state().waiting_for.clone();
    let events = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time")
        .events;
    let state = runner.state();
    assert!(left_the_game(state, spell));
    assert!(state.stack.is_empty());
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 },
        "P0 was asked {asked:?}"
    );
    assert_eq!(state.priority_player, P0);
    events
}

/// P0 is asked which of two replacement effects applies first to a cost of `spell` when P1, who
/// owns the card, leaves. Nothing is left to pay for.
fn p1_leaves_while_p0_pays(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                kind: ReplacementChoiceKind::Order,
                ..
            }
        ),
        "reach: P0 orders the replacement effects, got {:?}",
        runner.state().waiting_for
    );
    let events = p1_leaves_and_p0_has_priority(runner, spell);
    assert!(
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .is_err(),
        "the question is gone"
    );
    events
}

/// CR 800.4a + CR 122.1 + CR 701.68a: Soul Immolation costs "blight X", and Scarscale Ritual "put a
/// -1/-1 counter on a creature you control". Vorinclex and Winding Constrictor both change how many
/// counters P0 puts, and P0 is choosing which comes first when the spell's owner leaves. The payment
/// goes with the spell: no counter is put. Vedalken Orrery ("You may cast spells as though they had
/// flash.") allows it in P2's turn too.
#[test]
fn an_abandoned_spells_counter_cost_puts_no_counters() {
    for (name, turn) in [
        ("Soul Immolation", P0),
        ("Soul Immolation", P2),
        ("Scarscale Ritual", P0),
        ("Scarscale Ritual", P2),
    ] {
        let (mut runner, spell, permanents, _) = p0_may_cast_p1s_card(
            name,
            turn,
            &[
                "Vorinclex, Monstrous Raider",
                "Winding Constrictor",
                "Vedalken Orrery",
            ],
            &[],
        );
        announce(&mut runner, spell, CastPaymentMode::Auto);
        let vorinclex = permanents[0];
        if name == "Soul Immolation" {
            runner
                .act(GameAction::ChooseX { value: 1 })
                .expect("X can be 1");
        }
        runner
            .act(GameAction::SelectCards {
                cards: vec![vorinclex],
            })
            .expect("P0 may put the counters on Vorinclex");
        let events = p1_leaves_while_p0_pays(&mut runner, spell);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CounterAdded { .. })));
        for id in permanents {
            assert!(runner.state().objects[&id]
                .counters(Reader::Outside)
                .is_empty());
        }
        runner
            .act(GameAction::PassPriority)
            .expect("P0 has priority");
    }
}

/// The same for a sacrifice. Kalitas and Rest in Peace would both exile the creature P0
/// sacrifices to Village Rites. It stays on the battlefield. The turn may be P0's, a bystander's,
/// or that of the player who leaves.
#[test]
fn an_abandoned_spells_sacrifice_is_not_made() {
    for turn in [P0, P1, P2] {
        let (mut runner, rites, permanents, _) = p0_may_cast_p1s_card(
            "Village Rites",
            turn,
            &["Runeclaw Bear"],
            &["Kalitas, Traitor of Ghet", "Rest in Peace"],
        );
        announce(&mut runner, rites, CastPaymentMode::Auto);
        let bear = permanents[0];
        runner
            .act(GameAction::SelectCards { cards: vec![bear] })
            .expect("P0 may sacrifice the Bear");
        p1_leaves_while_p0_pays(&mut runner, rites);
        assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
        assert!(runner.state().battlefield.contains(&bear));
    }
}

/// The same for two sacrifices, one of them of a creature that leaves too. Anhelo ("The first instant
/// or sorcery spell you cast each turn has casualty 2") makes Village Rites ask for a second
/// creature. P0 names Hill Giant and then P1's Bear, which P0 controls. If only the Bear left, the
/// cast would be reversed (CR 734.1), and P0 would have the card again. But the card is P1's and
/// leaves as well (CR 800.4a), so Hill Giant stays and there is no spell to take back.
#[test]
fn an_abandoned_spells_sacrifice_of_a_departing_creature_is_not_made() {
    let mut borrowed = None;
    let (mut runner, rites, permanents, _) = p0_may_cast_p1s_card_with(
        "Village Rites",
        P0,
        &["Hill Giant", "Anhelo, the Painter"],
        &["Kalitas, Traitor of Ghet", "Rest in Peace"],
        |scenario| {
            let mut bear = scenario.add_creature(P1, "Runeclaw Bear", 2, 2);
            borrowed = Some(bear.controlled_by(P0).id());
        },
    );
    let giant = permanents[0];
    let bear = borrowed.expect("the Bear was added");
    announce(&mut runner, rites, CastPaymentMode::Auto);
    let mut sacrifices = [giant, bear].into_iter();
    for _ in 0..4 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: vec![sacrifices.next().expect("two sacrifices")],
            },
            _ => break,
        };
        runner.act(action).expect("P0 may sacrifice the creature");
    }
    assert_eq!(sacrifices.next(), None, "reach: both creatures are named");
    p1_leaves_while_p0_pays(&mut runner, rites);
    let state = runner.state();
    assert!(left_the_game(state, bear));
    assert_eq!(state.objects[&giant].zone, Zone::Battlefield);
    assert!(state.battlefield.contains(&giant));
    let mut restored = saved_and_restored(&runner);
    restored
        .act(GameAction::PassPriority)
        .expect("P0 has priority");
}

/// The same for a discard. Rest in Peace and Leyline of the Void would both exile the card P0
/// discards to Tormenting Voice. It stays in hand.
#[test]
fn an_abandoned_spells_discard_is_not_made() {
    let (mut runner, voice, _, in_hand) = p0_may_cast_p1s_card(
        "Tormenting Voice",
        P0,
        &[],
        &["Leyline of the Void", "Rest in Peace"],
    );
    announce(&mut runner, voice, CastPaymentMode::Auto);
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![in_hand],
            })
            .expect("P0 may discard the Giant");
    }
    p1_leaves_while_p0_pays(&mut runner, voice);
    assert_eq!(runner.state().objects[&in_hand].zone, Zone::Hand);
    assert!(runner.state().players[usize::from(P0.0)]
        .hand
        .contains(&in_hand));
}

/// Answers P0's prompt so that the cast has as many steps as it can.
fn answer(runner: &mut GameRunner) {
    let action = match runner.state().waiting_for {
        WaitingFor::ModalFaceChoice { .. } => GameAction::ChooseModalFace { back_face: false },
        WaitingFor::ModeChoice { .. } => GameAction::SelectModes { indices: vec![1] },
        WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 1 },
        WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
        _ => legal_actions(runner.state())
            .into_iter()
            .rfind(|action| *action != GameAction::CancelCast)
            .expect("P0 can answer"),
    };
    runner.act(action).expect("the answer is legal");
}

/// CR 800.4a + CR 117.3c: P1 may leave at any step of P0's cast (CR 601.2b-h), also before the
/// card is on the stack, and always leaves P0 with priority in P2's turn. The game can be saved
/// there and goes on.
#[test]
fn p0_has_priority_whichever_step_of_the_cast_p1_leaves_at() {
    use CastPaymentMode::{Auto, Manual};
    let graves = &["Leyline of the Void", "Rest in Peace"][..];
    let creature = &["Runeclaw Bear"][..];
    for (name, payment_mode, opposing, steps) in [
        (
            "Fire",
            Auto,
            &[][..],
            &[
                "ModalFaceChoice",
                "TargetSelection",
                "TargetSelection",
                "DistributeAmong",
            ][..],
        ),
        (
            "Izzet Charm",
            Auto,
            creature,
            &["ModeChoice", "TargetSelection"],
        ),
        (
            "Into the Flood Maw",
            Auto,
            creature,
            &["OptionalCostChoice", "ChooseGiftRecipient"],
        ),
        (
            "Biomass Mutation",
            Manual,
            &[],
            &["ChooseXValue", "ManaPayment"],
        ),
        (
            "Village Rites",
            Auto,
            &["Kalitas, Traitor of Ghet", "Rest in Peace"],
            &["PayCost", "ReplacementChoice"],
        ),
        (
            "Bitter Triumph",
            Auto,
            graves,
            &["TargetSelection", "OptionalCostChoice", "ReplacementChoice"],
        ),
        (
            "Gut Shot",
            Auto,
            &[],
            &["TargetSelection", "PhyrexianPayment"],
        ),
        (
            "Burst Lightning",
            Manual,
            &[],
            &["TargetSelection", "OptionalCostChoice", "ManaPayment"],
        ),
    ] {
        let (mut runner, spell, _, _) =
            p0_may_cast_p1s_card(name, P2, &["Mountain", "Runeclaw Bear"], opposing);
        announce(&mut runner, spell, payment_mode);
        let mut asked = Vec::new();
        while !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            let step = runner.state().waiting_for.variant_name();
            asked.push(step);
            let mut departure = GameRunner::from_state(runner.state().clone());
            p1_leaves_and_p0_has_priority(&mut departure, spell);
            saved_and_restored(&departure)
                .act(GameAction::PassPriority)
                .expect("P0 has priority");
            if asked.len() == steps.len() {
                break;
            }
            answer(&mut runner);
        }
        assert_eq!(asked, steps, "reach: the steps of casting {name}");
    }
}

/// Manabarbs: "Whenever a player taps a land for mana, this enchantment deals 1 damage to that
/// player." P0 taps a Swamp to pay for P1's Burst Lightning in P2's turn, and P1 leaves. The
/// ability triggered all the same. It is put on the stack before P0 has priority (CR 117.5).
#[test]
fn what_triggered_during_an_abandoned_cast_is_put_on_the_stack_first() {
    let (mut runner, bolt, _, _) =
        p0_may_cast_p1s_card("Burst Lightning", P2, &["Mountain"], &["Manabarbs"]);
    announce(&mut runner, bolt, CastPaymentMode::Manual);
    while !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        answer(&mut runner);
    }
    let (_, _, by_object) = legal_actions_full(runner.state());
    let tap = by_object
        .into_values()
        .flatten()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("P0 has untapped lands");
    runner.act(tap).expect("P0 taps a land");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach: P0 is still paying"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    let state = runner.state();
    assert!(left_the_game(state, bolt));
    assert_eq!(state.stack.len(), 1, "Manabarbs triggered once");
    assert_eq!(state.stack[0].controller, P2);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    let before = runner.life(P0);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), before - 1);
}

/// Huddle Up has assist (CR 702.132a): P0 may ask P2 to pay for part of it. P1 leaves while P2 is
/// deciding how much. P2 was only helping: priority is P0's.
#[test]
fn a_helper_asked_to_assist_does_not_get_priority() {
    let (mut runner, huddle, _, _) = p0_may_cast_p1s_card("Huddle Up", P0, &[], &["Island"]);
    announce(&mut runner, huddle, CastPaymentMode::Manual);
    for player in [P0, P2] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("two target players each draw a card");
    }
    runner
        .act(GameAction::ChooseAssistPlayer { player: Some(P2) })
        .expect("P2 may help");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssistPayment { chosen: P2, .. }
        ),
        "reach: P2 decides, got {:?}",
        runner.state().waiting_for
    );
    p1_leaves_and_p0_has_priority(&mut runner, huddle);
}

/// CR 605.3b: Phyrexian Altar's "Sacrifice a creature: Add one mana of any color." is an ability
/// of its own. P0 began to activate it to pay for P1's Village Rites. P1 leaves at any of its
/// steps, and it is finished all the same: the Bear is gone, P0 has the mana, and priority.
#[test]
fn a_mana_ability_for_an_abandoned_spell_is_finished() {
    let (mut runner, rites, permanents, _) = p0_may_cast_p1s_card(
        "Village Rites",
        P2,
        &["Runeclaw Bear", "Runeclaw Bear", "Phyrexian Altar"],
        &["Kalitas, Traitor of Ghet", "Rest in Peace"],
    );
    let [first, second, altar] = permanents[..] else {
        unreachable!("P0 has two Bears and the Altar")
    };
    announce(&mut runner, rites, CastPaymentMode::Manual);
    let activate = GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    for action in [GameAction::SelectCards { cards: vec![first] }, activate] {
        runner.act(action).expect("P0 is paying for Village Rites");
    }

    let steps = altar_steps(second);
    for left_at in 0..steps.len() {
        let mut runner = GameRunner::from_state(runner.state().clone());
        for (index, (prompt, action)) in steps.iter().enumerate() {
            assert_eq!(runner.state().waiting_for.variant_name(), *prompt, "reach");
            if index == left_at {
                runner
                    .act(GameAction::Concede { player_id: P1 })
                    .expect("a player may concede at any time");
                assert!(left_the_game(runner.state(), rites));
                runner = saved_and_restored(&runner);
            }
            runner.act(action.clone()).expect("the activation goes on");
        }
        let state = runner.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert_eq!(state.players[usize::from(P0.0)].mana_pool.total(), 1);
        runner
            .act(GameAction::PassPriority)
            .expect("P0 has priority");
    }
}

/// Etali, Primal Conqueror: "When Etali enters, each player exiles cards from the top of their
/// library until they exile a nonland card. You may cast any number of spells from among the
/// nonland cards exiled this way without paying their mana costs." The ability is resolving, and
/// P0 is asked which spell to cast next.
struct EtalisOffer {
    runner: GameRunner,
    /// P1's card.
    spell: ObjectId,
    /// The last player's Shivan Dragon.
    dragon: ObjectId,
    /// What P0 controls besides Etali.
    permanents: Vec<ObjectId>,
}

fn etali_offers(players: u8, spell: &str, permanents: &[&str], opposing: &[&str]) -> EtalisOffer {
    etali_offers_with(players, spell, permanents, opposing, |_| {})
}

/// [`etali_offers`], with what `add_more` adds to the game too.
fn etali_offers_with(
    players: u8,
    spell: &str,
    permanents: &[&str],
    opposing: &[&str],
    add_more: impl FnOnce(&mut GameScenario),
) -> EtalisOffer {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let etali = scenario.add_real_card(P0, "Etali, Primal Conqueror", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 7],
    );
    let permanents = permanents
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    for name in opposing {
        scenario.add_real_card(P2, name, Zone::Battlefield, db);
    }
    for player in (0..players).map(PlayerId) {
        scenario.add_real_card(player, "Forest", Zone::Library, db);
    }
    let spell = scenario.add_real_card(P1, spell, Zone::Library, db);
    let dragon = scenario.add_real_card(PlayerId(players - 1), "Shivan Dragon", Zone::Library, db);
    add_more(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(etali).commit();
    for _ in 0..16 {
        if is_offered(runner.state(), dragon) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("Etali resolves, then its ability");
    }
    assert!(is_offered(runner.state(), spell), "reach: Etali offers it");
    EtalisOffer {
        runner,
        spell,
        dragon,
        permanents,
    }
}

/// Whether P0 is being asked which offered spell to cast next, and may choose `card`.
fn is_offered(state: &GameState, card: ObjectId) -> bool {
    matches!(
        &state.waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. }
        } if candidates.contains(&card)
    )
}

fn cast_offered(card: ObjectId) -> GameAction {
    GameAction::FreeCastWindowChoice {
        selection: Some(card),
    }
}

/// CR 608.2g: Etali's ability is still resolving, so nobody has priority yet. P0 may cast the
/// Dragon but no longer P1's card, and then the ability is done.
fn the_dragon_can_still_be_cast(runner: &GameRunner, spell: ObjectId, dragon: ObjectId) {
    assert!(left_the_game(runner.state(), spell));
    assert!(
        is_offered(runner.state(), dragon),
        "P0 is asked again, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().resolution_stack.is_empty(),
        "what outlived the cast is done"
    );
    let mut runner = saved_and_restored(runner);
    assert!(
        runner.act(cast_offered(spell)).is_err(),
        "P1's card is gone"
    );
    runner
        .act(cast_offered(dragon))
        .expect("P0 may cast the Dragon");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&dragon].zone, Zone::Battlefield);
    assert_eq!(state.objects[&dragon].controller, P0);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// P1 leaves while P0 is choosing modes for their card.
#[test]
fn the_other_offered_spells_can_still_be_cast() {
    let EtalisOffer {
        mut runner,
        spell: charm,
        dragon,
        ..
    } = etali_offers(3, "Izzet Charm", &[], &[]);
    runner
        .act(cast_offered(charm))
        .expect("P0 may cast the Charm");
    assert_eq!(
        runner.state().waiting_for.variant_name(),
        "ModeChoice",
        "reach: P0 is casting the Charm"
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    the_dragon_can_still_be_cast(&runner, charm, dragon);
}

/// The questions Phyrexian Altar's "Sacrifice a creature: Add one mana of any color." asks P0,
/// each with its answer, when P2 controls Kalitas and Rest in Peace.
fn altar_steps(sacrificed: ObjectId) -> [(&'static str, GameAction); 3] {
    [
        (
            "PayCost",
            GameAction::SelectCards {
                cards: vec![sacrificed],
            },
        ),
        (
            "ReplacementChoice",
            GameAction::ChooseReplacement { index: 0 },
        ),
        (
            "ChooseManaColor",
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            },
        ),
    ]
}

/// P0 casts the offered Izzet Charm for its draw mode. Thalia, Guardian of Thraben ("Noncreature
/// spells cost {1} more to cast.") makes them pay, and they begin to activate Phyrexian Altar.
fn paying_thalias_tax_with_the_altar(players: u8) -> EtalisOffer {
    let mut offer = etali_offers(
        players,
        "Izzet Charm",
        &["Runeclaw Bear", "Phyrexian Altar"],
        &[
            "Thalia, Guardian of Thraben",
            "Kalitas, Traitor of Ghet",
            "Rest in Peace",
        ],
    );
    let altar = offer.permanents[1];
    for action in [
        cast_offered(offer.spell),
        GameAction::SelectModes { indices: vec![2] },
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    ] {
        offer.runner.act(action).expect("P0 is casting the Charm");
    }
    offer
}

/// CR 605.3b + CR 608.2g: P0 finishes the activation of Phyrexian Altar, once, though the spell it
/// was to pay for left with P1 at one of its steps. Then Etali's ability goes on.
#[test]
fn the_offer_goes_on_after_the_mana_ability_for_the_abandoned_spell() {
    let EtalisOffer {
        runner,
        spell: charm,
        dragon,
        permanents,
    } = paying_thalias_tax_with_the_altar(3);
    let bear = permanents[0];
    let steps = altar_steps(bear);
    for left_at in 0..steps.len() {
        let mut runner = GameRunner::from_state(runner.state().clone());
        for (index, (prompt, action)) in steps.iter().enumerate() {
            assert_eq!(runner.state().waiting_for.variant_name(), *prompt, "reach");
            if index == left_at {
                runner
                    .act(GameAction::Concede { player_id: P1 })
                    .expect("a player may concede at any time");
                assert!(left_the_game(runner.state(), charm));
                assert_eq!(
                    runner.state().waiting_for.variant_name(),
                    *prompt,
                    "P0 is still activating the Altar"
                );
                runner = saved_and_restored(&runner);
            }
            runner.act(action.clone()).expect("the activation goes on");
        }
        let state = runner.state();
        assert_eq!(state.objects[&bear].zone, Zone::Exile);
        assert_eq!(state.players[usize::from(P0.0)].mana_pool.total(), 1);
        the_dragon_can_still_be_cast(&runner, charm, dragon);
    }
}

/// CR 605.4a: the same for a triggered mana ability. P0 taps the Mountain for Thalia's tax, and
/// P2's Overabundance ("Whenever a player taps a land for mana, that player adds one mana of any
/// type that land produced, and this enchantment deals 1 damage to the player.") triggers. P1
/// leaves while P0 is asked whether Torbran or Furnace of Rath changes that damage first.
#[test]
fn the_offer_goes_on_after_the_triggered_mana_ability_for_the_abandoned_spell() {
    let EtalisOffer {
        mut runner,
        spell: charm,
        dragon,
        ..
    } = etali_offers(
        3,
        "Izzet Charm",
        &["Mountain"],
        &[
            "Thalia, Guardian of Thraben",
            "Overabundance",
            "Furnace of Rath",
            "Torbran, Thane of Red Fell",
        ],
    );
    for action in [
        cast_offered(charm),
        GameAction::SelectModes { indices: vec![2] },
        GameAction::Concede { player_id: P1 },
    ] {
        runner.act(action).expect("P0 is casting the Charm");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "P0 is still asked, got {:?}",
        runner.state().waiting_for
    );
    let mut runner = saved_and_restored(&runner);
    let before = runner.life(P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 orders the replacement effects");
    assert!(runner.life(P0) < before);
    let pool = &runner.state().players[usize::from(P0.0)].mana_pool;
    assert_eq!(pool.total(), 2);
    the_dragon_can_still_be_cast(&runner, charm, dragon);
}

/// With these, a creature that pays for a spell gives P2 a question. Kalitas exiles it and P2
/// creates a Zombie, and P2 chooses whether Chatterfang ("those tokens plus that many 1/1 green
/// Squirrel creature tokens") or Divine Visitation ("that many 4/4 white Angel creature tokens")
/// changes that first.
const P2S_TOKENS: &[&str] = &[
    "Kalitas, Traitor of Ghet",
    "Chatterfang, Squirrel General",
    "Divine Visitation",
];

fn p2s_tokens(state: &GameState) -> usize {
    state
        .objects
        .values()
        .filter(|object| object.is_token && object.controller == P2)
        .count()
}

/// P0 sacrificed the Bear to P1's Village Rites, and P2 is asked about the tokens Kalitas gives
/// them for it. P1 leaves, so P0 can't complete the cast. CR 734.1: "the entire action is reversed
/// and any payments already made are canceled. No abilities trigger and no effects apply as a result
/// of an undone action." The Bear was never sacrificed, and P2 creates nothing.
fn p1_leaves_after_the_sacrifice(runner: &mut GameRunner, rites: ObjectId, bear: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .expect("P0 may sacrifice the Bear");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P2, .. }
        ),
        "reach: P2 is asked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Exile, "reach");
    *runner = saved_and_restored(runner);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    let state = runner.state();
    assert!(left_the_game(state, rites));
    assert_eq!(state.objects[&bear].zone, Zone::Battlefield);
    assert!(state.battlefield.contains(&bear));
    assert_eq!(p2s_tokens(state), 0);
}

/// CR 608.2g: Etali's ability goes on at once.
#[test]
fn the_offer_goes_on_after_the_abandoned_spells_sacrifice_is_taken_back() {
    let EtalisOffer {
        mut runner,
        spell: rites,
        dragon,
        permanents,
    } = etali_offers(3, "Village Rites", &["Runeclaw Bear"], P2S_TOKENS);
    runner
        .act(cast_offered(rites))
        .expect("P0 may cast Village Rites");
    p1_leaves_after_the_sacrifice(&mut runner, rites, permanents[0]);
    the_dragon_can_still_be_cast(&runner, rites, dragon);
}

/// The payment that is still waiting on a replacement choice goes with the spell, and the offer
/// goes on at once.
#[test]
fn the_offer_goes_on_when_the_abandoned_spells_blight_is_not_paid() {
    let EtalisOffer {
        mut runner,
        spell: soul,
        dragon,
        permanents,
    } = etali_offers(
        3,
        "Soul Immolation",
        &["Vorinclex, Monstrous Raider", "Winding Constrictor"],
        &[],
    );
    for action in [
        cast_offered(soul),
        GameAction::ChooseX { value: 1 },
        GameAction::SelectCards {
            cards: vec![permanents[0]],
        },
    ] {
        runner.act(action).expect("P0 is casting Soul Immolation");
    }
    assert_eq!(
        runner.state().waiting_for.variant_name(),
        "ReplacementChoice",
        "reach: P0 orders the replacement effects"
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(runner.state().objects[&permanents[0]]
        .counters(Reader::Outside)
        .is_empty());
    the_dragon_can_still_be_cast(&runner, soul, dragon);
}

/// CR 601.2g-h: P0 pays Thalia's tax for Tormenting Voice ("As an additional cost to cast this
/// spell, discard a card.") first and chooses the discard afterwards. P1 leaves in between, so the
/// cast can't be completed. "Partial payments are not allowed" (CR 601.2h), and "any payments
/// already made are canceled" (CR 734.1): P0 has the mana again. If the payment itself tapped the
/// Mountain for it, that is reversed too. The offer goes on at once.
#[test]
fn the_offer_goes_on_and_the_abandoned_spells_mana_is_given_back() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    for in_pool_already in [true, false] {
        let mut in_hand = Vec::new();
        let EtalisOffer {
            runner,
            spell: voice,
            dragon,
            permanents,
        } = etali_offers_with(
            3,
            "Tormenting Voice",
            if in_pool_already { &[] } else { &["Mountain"] },
            &["Thalia, Guardian of Thraben"],
            |scenario| {
                if in_pool_already {
                    // Left over when Etali is cast.
                    let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
                    scenario.with_mana_pool(P0, vec![red]);
                }
                in_hand = ["Hill Giant", "Runeclaw Bear"]
                    .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
                    .to_vec();
            },
        );
        let p0s_mana = |state: &GameState| {
            (
                state.players[usize::from(P0.0)].mana_pool.total(),
                permanents
                    .iter()
                    .filter(|id| !state.objects[id].tapped)
                    .count(),
            )
        };
        let before = p0s_mana(runner.state());
        assert_eq!(
            before,
            if in_pool_already { (1, 0) } else { (0, 1) },
            "reach"
        );
        let mut runner = runner;
        runner
            .act(cast_offered(voice))
            .expect("P0 may cast Tormenting Voice");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::PayCost { player: P0, .. }
            ),
            "reach: P0 is asked for the discard, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(p0s_mana(runner.state()), (0, 0), "reach: the tax is paid");
        let mut runner = saved_and_restored(&runner);
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("a player may concede at any time");
        assert_eq!(p0s_mana(runner.state()), before);
        assert!(in_hand
            .iter()
            .all(|card| runner.state().objects[card].zone == Zone::Hand));
        the_dragon_can_still_be_cast(&runner, voice, dragon);
    }
}

/// CR 117.3c + CR 734.2: P0 cast P1's card from priority in P2's turn, and tapped a Swamp for it.
/// What P0 paid is given back, and P0 has priority again, not the active player.
#[test]
fn p0_has_priority_and_what_they_paid_after_the_cast_is_undone() {
    let (mut runner, rites, permanents, _) =
        p0_may_cast_p1s_card("Village Rites", P2, &["Runeclaw Bear"], P2S_TOKENS);
    let untapped = |state: &GameState| {
        state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].controller == P0 && !state.objects[id].tapped)
            .count()
    };
    let before = untapped(runner.state());
    announce(&mut runner, rites, CastPaymentMode::Auto);
    p1_leaves_after_the_sacrifice(&mut runner, rites, permanents[0]);
    let state = runner.state();
    assert_eq!(untapped(state), before);
    assert_eq!(state.players[usize::from(P0.0)].mana_pool.total(), 0);
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.priority_player, P0);
    let mut runner = saved_and_restored(&runner);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 has priority");
}

/// An ordinary cast of P0's own card is not undone when somebody else leaves.
#[test]
fn a_departure_does_not_undo_the_cast_of_a_card_that_stays() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let voice = scenario.add_real_card(P0, "Tormenting Voice", Zone::Hand, db);
    let discarded = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db);
    scenario.add_real_card(P0, "Runeclaw Bear", Zone::Hand, db);
    let lands = [0, 1].map(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
    let mut runner = scenario.build();
    announce(&mut runner, voice, CastPaymentMode::Auto);
    let asked = runner.state().waiting_for.clone();
    assert!(matches!(asked, WaitingFor::PayCost { .. }), "got {asked:?}");
    p1_leaves(&mut runner);
    assert_eq!(runner.state().waiting_for, asked);
    runner
        .act(GameAction::SelectCards {
            cards: vec![discarded],
        })
        .expect("P0 goes on paying");
    let state = runner.state();
    assert_eq!(state.objects[&voice].zone, Zone::Stack);
    assert!(lands.iter().all(|land| state.objects[land].tapped));
}

/// Whoever else leaves before the mana ability is finished, the game goes on. The caster takes the
/// rest of Etali's ability along; without P2, P0 may still cast P3's Dragon.
#[test]
fn a_second_departure_does_not_strand_the_offer() {
    let offer = paying_thalias_tax_with_the_altar(4);
    let steps = altar_steps(offer.permanents[0]);
    for (second, prompt_ends) in [(P0, true), (P2, false)] {
        let mut runner = GameRunner::from_state(offer.runner.state().clone());
        for (_, action) in &steps[..2] {
            runner.act(action.clone()).expect("the activation goes on");
        }
        for player_id in [P1, second] {
            runner
                .act(GameAction::Concede { player_id })
                .expect("a player may concede at any time");
        }
        let mut runner = saved_and_restored(&runner);
        if prompt_ends {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player != P0),
                "got {:?}",
                runner.state().waiting_for
            );
            assert!(runner.state().stack.is_empty());
            runner
                .act(GameAction::PassPriority)
                .expect("the game goes on");
        } else {
            runner
                .act(steps[2].1.clone())
                .expect("P0 still chooses the color");
            the_dragon_can_still_be_cast(&runner, offer.spell, offer.dragon);
        }
    }
}

/// Villainous Wealth: "Target opponent exiles the top X cards of their library. You may cast any
/// number of spells with mana value X or less from among them without paying their mana costs."
/// All of them were P1's. The spell itself is P0's, so it finishes resolving and is put into the
/// graveyard (CR 608.2n), but only after the mana ability.
#[test]
fn the_offering_spell_finishes_after_the_mana_ability() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let wealth = scenario.add_real_card(P0, "Villainous Wealth", Zone::Hand, db);
    for land in ["Swamp", "Forest", "Island", "Swamp", "Swamp", "Swamp"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let bear = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    for player in [P0, P2] {
        scenario.add_real_card(player, "Forest", Zone::Library, db);
    }
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let charm = scenario.add_real_card(P1, "Izzet Charm", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(wealth).x(2).target_player(P1).commit();
    for _ in 0..4 {
        if is_offered(runner.state(), charm) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("Villainous Wealth resolves");
    }
    for action in [
        cast_offered(charm),
        GameAction::SelectModes { indices: vec![2] },
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        GameAction::SelectCards { cards: vec![bear] },
        GameAction::Concede { player_id: P1 },
    ] {
        runner.act(action).expect("P0 is casting the Charm");
    }
    assert!(left_the_game(runner.state(), charm));
    assert_eq!(runner.state().objects[&wealth].zone, Zone::Stack);
    let mut runner = saved_and_restored(&runner);
    let color = GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Red),
        count: 1,
    };
    runner.act(color).expect("P0 finishes the activation");
    let state = runner.state();
    assert_eq!(state.objects[&wealth].zone, Zone::Graveyard);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// CR 800.4a + CR 707.10: a player owns the spell copy put on the stack under their control.
/// If that player leaves while the copy is on the stack, it leaves the game with them.
/// The journal records the removal so the game can be saved and restored.
#[test]
fn a_leavers_spell_copy_leaves_the_stack_and_the_game_can_be_saved() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db);
    for land in ["Mountain", "Island", "Island"] {
        scenario.add_real_card(P1, land, Zone::Battlefield, db);
    }
    for player in [P0, P1, P2] {
        scenario.add_real_card(player, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.cast(bolt).target_player(P0).commit();
    runner.cast(twincast).target_object(bolt).commit();
    let copy = |state: &GameState| {
        state
            .stack
            .iter()
            .map(|entry| entry.id)
            .find(|id| ![bolt, twincast].contains(id))
    };
    for _ in 0..4 {
        if copy(runner.state()).is_some() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let copy = copy(runner.state()).expect("reach: Twincast put a copy on the stack");
    assert_eq!(runner.state().objects[&copy].owner, P1);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    let state = runner.state();
    assert!(state.stack.is_empty());
    for id in [bolt, twincast, copy] {
        assert!(left_the_game(state, id));
    }
    let save =
        serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game saves");
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    assert_eq!(state.players[usize::from(P0.0)].life, 20);
}

/// The copies P0 may choose to cast now.
fn offered_copies(state: &GameState) -> Vec<ObjectId> {
    match &state.waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player: P0, cards, ..
        } => cards.clone(),
        _ => vec![],
    }
}

fn pass_until_copies_are_offered(runner: &mut GameRunner) {
    for _ in 0..4 {
        if !offered_copies(runner.state()).is_empty() {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    panic!("no copy is offered: {:?}", runner.state().waiting_for);
}

/// P0 cast `spell` on the Shock in P1's graveyard and is asked whether to cast the copy of it.
fn p0_is_offered_a_copy_of_p1s_shock(spell: &str) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    for _ in 0..9 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.cast(spell).target_object(shock).commit();
    pass_until_copies_are_offered(&mut runner);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile, "reach");
    (runner, shock)
}

fn p1_leaves(runner: &mut GameRunner) {
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(runner.state().eliminated_players.contains(&P1), "reach");
}

/// P0 casts the copies that are offered, each at P2.
fn p0_casts_the_offered_copies(runner: &mut GameRunner) {
    loop {
        let action = match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => GameAction::SelectCards {
                cards: cards.clone(),
            },
            WaitingFor::TargetSelection { player: P0, .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P2)),
            },
            _ => return,
        };
        runner.act(action).expect("P0 casts the copies");
    }
}

/// CR 707.12 + CR 800.4a: "Exile target instant or sorcery card from an opponent's graveyard. Copy
/// that card. You may cast the copy without paying its mana cost." P0's copy exists when P0 is
/// asked, and it is P0's. It stays when P1 takes the card out of the game.
#[test]
fn flawless_forgerys_copy_can_be_cast_after_the_cards_owner_left() {
    let (mut runner, shock) = p0_is_offered_a_copy_of_p1s_shock("Flawless Forgery");
    p1_leaves(&mut runner);

    let mut runner = saved_and_restored(&runner);
    let state = runner.state();
    assert!(left_the_game(state, shock));
    let [copy] = offered_copies(state)[..] else {
        panic!("one copy is offered: {:?}", state.waiting_for);
    };
    assert_ne!(copy, shock);
    assert_eq!(state.objects[&copy].name, "Shock");
    assert_eq!(state.objects[&copy].owner, P0);

    p0_casts_the_offered_copies(&mut runner);
    assert_eq!(
        runner.state().stack.back().map(|spell| spell.id),
        Some(copy)
    );
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.players[usize::from(P2.0)].life, 18);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(!state.objects.contains_key(&copy));
}

/// P0 may still turn the copy down, and it then ceases to exist (CR 704.5e).
#[test]
fn a_departed_cards_copy_can_be_declined() {
    let (mut runner, _) = p0_is_offered_a_copy_of_p1s_shock("Flawless Forgery");
    p1_leaves(&mut runner);
    let copy = offered_copies(runner.state())[0];
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("P0 declines");
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(!state.objects.contains_key(&copy));
    assert!(state.exile.is_empty());
}

/// CR 707.12a: "Copy that card three times. You may cast the copies without paying their mana
/// costs." P1 leaves at each question of the first two copies. All three copies exist by then, so
/// P0 can still cast every one that is left.
#[test]
fn mnemonic_deluges_other_copies_can_be_cast_after_the_cards_owner_left() {
    for (question, still_offered) in [(0, 1), (1, 2), (2, 1), (3, 1)] {
        let (mut runner, shock) = p0_is_offered_a_copy_of_p1s_shock("Mnemonic Deluge");
        for asked in 0..question {
            let action = if asked % 2 == 0 {
                GameAction::SelectCards {
                    cards: offered_copies(runner.state()),
                }
            } else {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P2)),
                }
            };
            runner.act(action).expect("P0 casts a copy");
        }
        p1_leaves(&mut runner);
        assert!(left_the_game(runner.state(), shock));
        let mut runner = saved_and_restored(&runner);
        if question % 2 == 1 {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::TargetSelection { player: P0, .. }
                ),
                "P0 goes on casting the copy"
            );
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P2)),
                })
                .expect("P0 chooses the copy's target");
        }
        assert_eq!(
            offered_copies(runner.state()).len(),
            still_offered,
            "question {question}"
        );
        p0_casts_the_offered_copies(&mut runner);
        assert_eq!(runner.state().stack.len(), 3, "question {question}");
        runner.advance_until_stack_empty();
        let state = runner.state();
        assert_eq!(state.players[usize::from(P2.0)].life, 14);
        let exiled: Vec<_> = state
            .exile
            .iter()
            .map(|id| state.objects[id].name.as_str())
            .collect();
        assert_eq!(exiled, ["Mnemonic Deluge"], "its last instruction is done");
    }
}

/// Spelltwine copies a card of P0's and one of P1's. P1 leaves when the copies are offered, or
/// while P0 casts the first one and the chosen copy of P1's card waits its turn.
#[test]
fn spelltwines_chosen_copy_can_be_cast_after_the_cards_owner_left() {
    for casting_the_first in [false, true] {
        let db = shared_card_db().expect("the integration card fixture is committed");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let own = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
        let shock = scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
        for _ in 0..6 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let spelltwine = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Spelltwine",
                false,
                "Exile target instant or sorcery card from your graveyard and target instant or \
                 sorcery card from an opponent's graveyard. Copy those cards. Cast the copies if \
                 able without paying their mana costs. Exile Spelltwine.",
            )
            .id();
        let mut runner = scenario.build();
        runner
            .cast(spelltwine)
            .target_objects(&[own, shock])
            .commit();
        pass_until_copies_are_offered(&mut runner);
        assert_eq!(offered_copies(runner.state()), [own, shock], "reach");
        if casting_the_first {
            runner
                .act(GameAction::SelectCards {
                    cards: vec![own, shock],
                })
                .expect("P0 casts both");
        }
        p1_leaves(&mut runner);
        let mut runner = saved_and_restored(&runner);
        p0_casts_the_offered_copies(&mut runner);
        runner.advance_until_stack_empty();
        let state = runner.state();
        assert!(left_the_game(state, shock));
        assert_eq!(state.players[usize::from(P2.0)].life, 20 - 3 - 2);
        assert_eq!(state.objects[&own].zone, Zone::Exile);
    }
}

/// Nobody attacks or casts anything until `phase` of P0's next turn.
fn pass_until_p0s_next(runner: &mut GameRunner, phase: Phase) {
    let turn = runner.state().turn_number;
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == P0 && state.turn_number > turn && state.phase == phase {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt before P0's next turn: {other:?}"),
        };
        runner.act(action).expect("the answer is legal");
    }
    panic!("P0 never reached {phase:?} again");
}

/// CR 702.50a: "For the rest of the game, you can't cast spells. At the beginning of each of your
/// upkeeps, copy this spell except for its epic ability." P0 cast P1's Endless Swarm. The copies
/// use the card's last known information (CR 608.2h) once P1 has taken it out of the game.
#[test]
fn an_epic_spell_is_still_copied_after_the_cards_owner_left() {
    let (mut runner, swarm, ..) = p0_may_cast_p1s_card("Endless Swarm", P0, &[], &[]);
    let snakes = |state: &GameState| {
        state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Snake" && state.objects[id].controller == P0)
            .count()
    };
    let in_hand = |state: &GameState| state.players[usize::from(P0.0)].hand.len();
    pass_until_p0s_next(&mut runner, Phase::PreCombatMain);
    announce(&mut runner, swarm, CastPaymentMode::Auto);
    runner.advance_until_stack_empty();
    let first = snakes(runner.state());
    assert_eq!(first, in_hand(runner.state()), "reach: the spell resolved");
    assert!(first > 0, "reach");

    p1_leaves(&mut runner);
    assert!(left_the_game(runner.state(), swarm));
    let shown = serde_json::to_string(&engine::game::visibility::filter_state_for_viewer(
        runner.state(),
        P0,
    ))
    .expect("the view serializes");
    assert!(
        !shown.contains("departed_objects"),
        "the record of the card stays with the engine"
    );

    let mut runner = saved_and_restored(&runner);
    pass_until_p0s_next(&mut runner, Phase::Draw);
    let state = runner.state();
    // The copy resolved before the turn's draw.
    assert_eq!(snakes(state), first + in_hand(state) - 1);
}

/// CR 608.2m: P0 is resolving P1's Blood Oath ("Choose a card type. Target opponent reveals their
/// hand. Blood Oath deals 3 damage to that player for each card of the chosen type revealed this
/// way.") when P1 leaves. The spell is in no zone any more, but its later instructions still read
/// the type P0 chooses.
#[test]
fn a_choice_made_for_a_departed_spell_is_used_by_the_rest_of_it() {
    let (mut runner, oath, ..) = p0_may_cast_p1s_card("Blood Oath", P0, &[], &[]);
    pass_until_p0s_next(&mut runner, Phase::PreCombatMain);
    let lands = runner.state().players[usize::from(P2.0)]
        .hand
        .iter()
        .filter(|id| runner.state().objects[id].name == "Forest")
        .count();
    assert!(lands > 0, "reach: P2 holds a Forest");
    runner.cast(oath).target_player(P2).commit();
    for _ in 0..3 {
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "reach: P0 is asked for the card type"
    );
    p1_leaves(&mut runner);
    let state = runner.state();
    assert!(!state.exile.contains(&oath) && !state.stack.iter().any(|entry| entry.id == oath));

    let mut runner = saved_and_restored(&runner);
    runner
        .act(GameAction::ChooseOption {
            choice: "Land".to_string(),
        })
        .expect("P0 chooses land");
    let state = runner.state();
    assert_eq!(
        state.players[usize::from(P2.0)].life,
        20 - 3 * i32::try_from(lands).expect("a small hand")
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(left_the_game(state, oath));
}

/// CR 113.7a: the same for an ability: P0 controls P1's Mother of Runes ("{T}: Target creature you
/// control gains protection from the color of your choice until end of turn."). P1 leaves while
/// the ability is on the stack, or while P0 is asked for the color.
#[test]
fn a_choice_made_for_an_ability_of_a_departed_source_is_used_by_the_rest_of_it() {
    use engine::types::keywords::{Keyword, ProtectionTarget};
    use engine::types::mana::ManaColor;

    let db = shared_card_db().expect("the integration card fixture is committed");
    for asked_first in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let aggression = scenario.add_real_card(P0, "Act of Aggression", Zone::Hand, db);
        for _ in 0..5 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let mother = scenario.add_real_card(P1, "Mother of Runes", Zone::Battlefield, db);
        let bear = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
        let mut runner = scenario.build();
        p0_takes(&mut runner, aggression, mother);
        runner
            .act(GameAction::ActivateAbility {
                source_id: mother,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P0 controls Mother of Runes, which has haste");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("the Bear is a legal target");
        assert_eq!(runner.state().stack.len(), 1, "reach");
        if !asked_first {
            p1_leaves(&mut runner);
        }
        while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            assert_eq!(runner.state().stack.len(), 1, "P0 is asked for a color");
            runner
                .act(GameAction::PassPriority)
                .expect("passing priority is legal");
        }
        if asked_first {
            p1_leaves(&mut runner);
        }
        let asked = &runner.state().waiting_for;
        let red = legal_actions(runner.state())
            .into_iter()
            .find(|action| format!("{action:?}").contains("Red"))
            .unwrap_or_else(|| panic!("red can be chosen: {asked:?}"));
        runner.act(red).expect("P0 chooses red");
        let state = runner.state();
        assert!(left_the_game(state, mother));
        assert!(
            state.objects[&bear].keywords.iter().any(|keyword| matches!(
                keyword,
                Keyword::Protection(ProtectionTarget::Color(ManaColor::Red))
            )),
            "asked first: {asked_first}, {:?}",
            state.objects[&bear].keywords
        );
    }
}

/// CR 702.85a: cascade looks for a card with lesser mana value than "this spell's", P1's
/// Bituminous Blast (mana value 5), which P0 cast. The ability still knows that value when P1 has
/// taken the spell out of the game (CR 608.2h).
#[test]
fn cascade_of_a_departed_spell_still_finds_a_card() {
    let (mut runner, blast, permanents, _) = p0_may_cast_p1s_card_with(
        "Bituminous Blast",
        P0,
        &["Runeclaw Bear"],
        &[],
        |scenario| {
            let db = shared_card_db().expect("the integration card fixture is committed");
            scenario.add_real_card(P0, "Divination", Zone::Library, db);
        },
    );
    runner.cast(blast).target_object(permanents[0]).commit();
    assert_eq!(runner.state().stack.len(), 2, "reach: cascade triggered");
    p1_leaves(&mut runner);
    let state = runner.state();
    assert!(left_the_game(state, blast));
    assert_eq!(state.stack.len(), 1, "P0's cascade ability is still there");
    let mut runner = saved_and_restored(&runner);
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let WaitingFor::CastOffer {
        player: P0,
        kind: CastOfferKind::Cascade { hit_card, .. },
    } = &runner.state().waiting_for
    else {
        panic!("cascade offers a card: {:?}", runner.state().waiting_for);
    };
    assert_eq!(runner.state().objects[hit_card].name, "Divination");
}

/// CR 400.11: P1's Recall ("Discard X cards, then return a card from your graveyard to your hand
/// for each card discarded this way. Exile Recall.") is out of the game when P0 has carried out the
/// rest of it, so its last instruction has nothing to exile.
#[test]
fn a_departed_spell_is_not_exiled_by_its_own_instruction() {
    let (mut runner, recall, _, giant) = p0_may_cast_p1s_card("Recall", P0, &[], &[]);
    pass_until_p0s_next(&mut runner, Phase::PreCombatMain);
    runner.cast(recall).x(1).commit();
    for _ in 0..3 {
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let asked = runner.state().waiting_for.clone();
    assert!(
        !matches!(asked, WaitingFor::Priority { .. }),
        "reach: P0 chooses the card to discard"
    );
    p1_leaves(&mut runner);
    assert_eq!(runner.state().waiting_for, asked, "P0 goes on");
    for _ in 0..2 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::SelectCards { cards: vec![giant] })
            .expect("P0 discards the Giant, then returns it");
    }
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&giant].zone, Zone::Hand);
    assert!(left_the_game(state, recall));
    assert!(state.exile.is_empty());
}

/// CR 118.3 + CR 800.4a: P0 cast P1's Phyrexian Dreadnought ("When this creature enters, sacrifice
/// it unless you sacrifice any number of creatures with total power 12 or greater.") and chose to
/// pay with the Dreadnought itself. When P1 takes it along, P0 has too little power left. The
/// choice ends unpaid, and P0 keeps their other creature.
#[test]
fn an_unless_sacrifice_that_a_departure_made_impossible_is_unpaid() {
    let (mut runner, dreadnought, permanents, _) =
        p0_may_cast_p1s_card("Phyrexian Dreadnought", P0, &["Serra Angel"], &[]);
    announce(&mut runner, dreadnought, CastPaymentMode::Auto);
    p0_agrees_to_pay(&mut runner);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::WardSacrificeChoice { player: P0, permanents, .. }
                if permanents.contains(&dreadnought)
        ),
        "reach: {:?}",
        runner.state().waiting_for
    );
    p1_leaves(&mut runner);
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
    assert!(left_the_game(state, dreadnought));
    assert_eq!(state.objects[&permanents[0]].zone, Zone::Battlefield);
    let mut runner = saved_and_restored(&runner);
    runner
        .act(GameAction::PassPriority)
        .expect("the game goes on");
}

/// Drake Familiar: "When this creature enters, sacrifice it unless you return an enchantment to its
/// owner's hand." P1 leaves with their Glorious Anthem. P0 can still return P2's, or, if there is
/// none, the cost is unpaid and the Drake is sacrificed.
#[test]
fn an_unless_return_goes_on_without_the_departed_players_enchantment() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    for another in [true, false] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let drake = scenario.add_real_card(P0, "Drake Familiar", Zone::Hand, db);
        for _ in 0..2 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let taken = scenario.add_real_card(P1, "Glorious Anthem", Zone::Battlefield, db);
        let left =
            another.then(|| scenario.add_real_card(P2, "Glorious Anthem", Zone::Battlefield, db));
        let mut runner = scenario.build();
        announce(&mut runner, drake, CastPaymentMode::Auto);
        p0_agrees_to_pay(&mut runner);
        let offered = |state: &GameState| match &state.waiting_for {
            WaitingFor::UnlessBounceChoice { permanents, .. } => permanents.clone(),
            other => panic!("P0 chooses an enchantment: {other:?}"),
        };
        assert!(offered(runner.state()).contains(&taken), "reach");
        p1_leaves(&mut runner);
        if let Some(left) = left {
            assert_eq!(offered(runner.state()), [left]);
            runner
                .act(GameAction::SelectCards { cards: vec![left] })
                .expect("P0 returns P2's Anthem");
            assert_eq!(runner.state().objects[&left].zone, Zone::Hand);
        }
        let state = runner.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        let drakes_zone = if another {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(state.objects[&drake].zone, drakes_zone);
    }
}

/// Everybody passes until P0 is asked to pay an unless cost, and P0 agrees.
fn p0_agrees_to_pay(runner: &mut GameRunner) {
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::UnlessPayment { player: P0, .. } => GameAction::PayUnlessCost { pay: true },
            _ => return,
        };
        runner.act(action).expect("the answer is legal");
    }
}

/// What P0 does to be asked which object to copy.
#[derive(Clone, Copy)]
enum Copying {
    Cast { on: Option<&'static str> },
    PlayLand,
    Embalm,
}

/// P0 has `card`, and P1 and P2 have the objects in `donors`, each with its zone. P0 plays `card` up
/// to the choice of what to copy. Returns the game, P0's card and the donors.
fn p0_chooses_what_to_copy(
    card: &str,
    how: Copying,
    p0_controls: &[&str],
    donors: &[(PlayerId, &'static str, Zone)],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let zone = match how {
        Copying::Embalm => Zone::Graveyard,
        Copying::Cast { .. } | Copying::PlayLand => Zone::Hand,
    };
    let played = scenario.add_real_card(P0, card, zone, db);
    let pool = [ManaType::Blue, ManaType::White, ManaType::Colorless]
        .into_iter()
        .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 4])
        .collect();
    scenario.with_mana_pool(P0, pool);
    for name in p0_controls {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let donors: Vec<_> = donors
        .iter()
        .map(|&(player, name, zone)| scenario.add_real_card(player, name, zone, db))
        .collect();
    let mut runner = scenario.build();
    match how {
        Copying::Cast { .. } => announce(&mut runner, played, CastPaymentMode::Auto),
        Copying::PlayLand => {
            let card_id = runner.state().objects[&played].card_id;
            runner
                .act(GameAction::PlayLand {
                    object_id: played,
                    card_id,
                })
                .expect("P0 may play a land");
        }
        Copying::Embalm => {
            let embalm = legal_actions_full(runner.state())
                .2
                .remove(&played)
                .into_iter()
                .flatten()
                .find(|action| matches!(action, GameAction::ActivateAbility { .. }))
                .expect("P0 may embalm the card");
            runner.act(embalm).expect("P0 embalms the card");
        }
    }
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::TargetSelection { .. } => {
                let Copying::Cast { on: Some(host) } = how else {
                    panic!("{card} needs a target");
                };
                let host = donors
                    .iter()
                    .copied()
                    .find(|id| runner.state().objects[id].name == host);
                GameAction::ChooseTarget {
                    target: host.map(TargetRef::Object),
                }
            }
            _ => break,
        };
        runner.act(action).expect("the answer is legal");
    }
    (runner, played, donors)
}

fn offered_donors(state: &GameState) -> Vec<ObjectId> {
    match &state.waiting_for {
        WaitingFor::CopyTargetChoice {
            player: P0,
            valid_targets,
            ..
        } => {
            let mut offered = valid_targets.clone();
            offered.sort();
            offered
        }
        other => panic!("P0 chooses what to copy: {other:?}"),
    }
}

/// Clone: "You may have this creature enter as a copy of any creature on the battlefield." P1 leaves
/// while P0 chooses the creature. If P2 has one too, only that one is still offered, and P0 can
/// choose it.
#[test]
fn a_departed_players_creature_is_no_longer_offered_to_clone() {
    let (mut runner, clone, donors) = p0_chooses_what_to_copy(
        "Clone",
        Copying::Cast { on: None },
        &[],
        &[
            (P1, "Runeclaw Bear", Zone::Battlefield),
            (P2, "Serra Angel", Zone::Battlefield),
        ],
    );
    assert_eq!(offered_donors(runner.state()), donors, "reach");
    p1_leaves(&mut runner);
    assert_eq!(offered_donors(runner.state()), donors[1..]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donors[1])),
        })
        .expect("P0 answers");
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&clone].name, "Serra Angel");
}

/// CR 800.4a + CR 609.3: if P1 owned everything that could be copied, there is nothing left to
/// choose, and P0 isn't asked again. What was to be a copy goes on without one, whichever way it
/// enters: as a resolving spell (Clone, Body Double, Copy Enchantment), a played land (Echoing
/// Deeps), a token (Vizier of Many Faces, embalmed), or an Aura that chooses for the creature it
/// enchants (Metamorphic Alteration). A 0/0 is put into the graveyard (CR 704.5f), and so is an Aura
/// whose creature left (CR 704.5m).
#[test]
fn nothing_is_copied_if_every_donor_left_with_p1() {
    let bear = (P1, "Runeclaw Bear", Zone::Battlefield);
    let cast = Copying::Cast { on: None };
    for (card, how, donor, ends_in) in [
        ("Clone", cast, bear, Zone::Graveyard),
        (
            "Body Double",
            cast,
            (P1, "Craw Wurm", Zone::Graveyard),
            Zone::Graveyard,
        ),
        (
            "Copy Enchantment",
            cast,
            (P1, "Glorious Anthem", Zone::Battlefield),
            Zone::Battlefield,
        ),
        (
            "Echoing Deeps",
            Copying::PlayLand,
            (P1, "Forest", Zone::Graveyard),
            Zone::Battlefield,
        ),
        ("Vizier of Many Faces", Copying::Embalm, bear, Zone::Exile),
        (
            "Metamorphic Alteration",
            Copying::Cast {
                on: Some("Runeclaw Bear"),
            },
            bear,
            Zone::Graveyard,
        ),
    ] {
        let (mut runner, played, donors) = p0_chooses_what_to_copy(card, how, &[], &[donor]);
        assert_eq!(offered_donors(runner.state()), donors, "reach: {card}");
        let mut runner = {
            p1_leaves(&mut runner);
            saved_and_restored(&runner)
        };
        let state = runner.state();
        assert!(left_the_game(state, donors[0]), "{card}");
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 },
            "{card}"
        );
        assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
        assert_eq!(state.objects[&played].zone, ends_in, "{card}");
        assert_eq!(state.objects[&played].name, card);
        assert!(
            state.objects.values().all(|object| !object.is_token),
            "{card}: an uncopied 0/0 token is gone"
        );
        runner
            .act(GameAction::PassPriority)
            .expect("P0 has priority");
    }
}

/// Esix, Fractal Bloom: "… you may instead choose a creature other than Esix and create that many
/// tokens that are copies of that creature." P0 said yes for Raise the Alarm's two Soldiers, and P1
/// leaves with the only other creature. Creating the Soldiers was already replaced (CR 614.6), so no
/// token is created.
#[test]
fn esix_creates_nothing_if_every_donor_left_with_p1() {
    let (mut runner, alarm, donors) = p0_chooses_what_to_copy(
        "Raise the Alarm",
        Copying::Cast { on: None },
        &["Esix, Fractal Bloom"],
        &[(P1, "Runeclaw Bear", Zone::Battlefield)],
    );
    assert_eq!(offered_donors(runner.state()), donors, "reach");
    p1_leaves(&mut runner);
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&alarm].zone, Zone::Graveyard);
    assert!(state.objects.values().all(|object| !object.is_token));
}

/// Metamorphic Alteration enchants P1's Bear, and P2's Angel can be copied too. P1 leaves with the
/// Bear. P0 still chooses, but no enchanted creature is left to become the copy.
#[test]
fn metamorphic_alteration_can_be_answered_after_its_creature_left() {
    let (mut runner, aura, donors) = p0_chooses_what_to_copy(
        "Metamorphic Alteration",
        Copying::Cast {
            on: Some("Runeclaw Bear"),
        },
        &[],
        &[
            (P1, "Runeclaw Bear", Zone::Battlefield),
            (P2, "Serra Angel", Zone::Battlefield),
        ],
    );
    assert_eq!(offered_donors(runner.state()), donors, "reach");
    p1_leaves(&mut runner);
    assert_eq!(offered_donors(runner.state()), donors[1..]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donors[1])),
        })
        .expect("P0 answers");
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.objects[&aura].zone, Zone::Graveyard);
    assert_eq!(state.objects[&donors[1]].name, "Serra Angel");
}

/// P0 casts `spell` with `target` and plays on until asked for `prompt`. P0 controls Serra Angel,
/// and each of `foes` holds Shivan Dragon and Shock and controls Runeclaw Bear.
fn p0_is_asked(
    spell: &str,
    target: Option<PlayerId>,
    foes: &[PlayerId],
    prompt: &str,
) -> GameRunner {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db);
    for &foe in foes {
        for name in ["Shivan Dragon", "Shock"] {
            scenario.add_real_card(foe, name, Zone::Hand, db);
        }
        scenario.add_real_card(foe, "Runeclaw Bear", Zone::Battlefield, db);
    }
    for player in [P0, P1, P2] {
        scenario.add_real_card(player, "Forest", Zone::Library, db);
    }
    let pool = [ManaType::White, ManaType::Black, ManaType::Colorless]
        .into_iter()
        .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 5])
        .collect();
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    announce(&mut runner, spell, CastPaymentMode::Auto);
    for _ in 0..12 {
        let state = runner.state();
        if state.waiting_for.variant_name() == prompt {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: target.map(TargetRef::Player),
                }
            }
            _ => legal_actions(state)
                .into_iter()
                .find(|action| *action != GameAction::CancelCast)
                .expect("P0 can answer"),
        };
        runner.act(action).expect("the answer is legal");
    }
    assert_eq!(runner.state().waiting_for.variant_name(), prompt, "reach");
    runner
}

/// Harsh Scrutiny: "Target opponent reveals their hand. You choose a creature card from it. That
/// player discards that card. Scry 1." P1 leaves with their hand while P0 is choosing. There is no
/// card left to choose, so P0 isn't asked for one again (CR 609.3), and scries. Duress has nothing
/// left to do.
#[test]
fn no_card_is_chosen_from_a_departed_players_hand() {
    for (spell, then) in [("Harsh Scrutiny", "ScryChoice"), ("Duress", "Priority")] {
        let mut runner = p0_is_asked(spell, Some(P1), &[P1], "RevealChoice");
        p1_leaves(&mut runner);
        let mut runner = saved_and_restored(&runner);
        let state = runner.state();
        assert_eq!(state.waiting_for.variant_name(), then, "{spell}");
        assert_eq!(state.waiting_for.acting_player(), Some(P0));
        if then == "ScryChoice" {
            let WaitingFor::ScryChoice { cards, .. } = state.waiting_for.clone() else {
                unreachable!("checked above")
            };
            runner
                .act(GameAction::SelectCards { cards })
                .expect("P0 scries");
        }
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 },
            "{spell}"
        );
        assert!(runner.state().stack.is_empty());
    }
}

/// Invasion of Gobakhan: "When this Siege enters, look at target opponent's hand. You may exile a
/// nonland card from it." P1 leaves with their hand. Nothing is offered any more, and P0 can still
/// say no.
#[test]
fn an_offer_from_a_departed_players_hand_can_only_be_declined() {
    let mut runner = p0_is_asked("Invasion of Gobakhan", Some(P1), &[P1], "RevealChoice");
    p1_leaves(&mut runner);
    let WaitingFor::RevealChoice {
        cards, optional, ..
    } = &runner.state().waiting_for
    else {
        panic!("P0 is still asked: {:?}", runner.state().waiting_for);
    };
    assert!(cards.is_empty() && *optional);
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("P0 declines");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

/// Zenos yae Galvus: "When Zenos yae Galvus enters, choose a creature an opponent controls. Until end
/// of turn, creatures other than Zenos yae Galvus and the chosen creature get -2/-2." P1 leaves with
/// their Bear. P0 chooses P2's, or nothing if P2 has none, and the rest happens.
#[test]
fn zenos_chooses_among_the_creatures_that_are_left() {
    for foes in [&[P1, P2][..], &[P1][..]] {
        let mut runner = p0_is_asked("Zenos yae Galvus", None, foes, "ChooseObjectsSelection");
        p1_leaves(&mut runner);
        let (offered, least) = match &runner.state().waiting_for {
            WaitingFor::ChooseObjectsSelection { eligible, min, .. } => (eligible.clone(), *min),
            other => panic!("P0 is still asked: {other:?}"),
        };
        assert_eq!(offered.len(), foes.len() - 1);
        assert_eq!(usize::try_from(least), Ok(offered.len()));
        assert!(offered.iter().all(|target| matches!(
            target,
            TargetRef::Object(id) if runner.state().objects[id].owner == P2
        )));
        runner
            .act(GameAction::SelectTargets {
                targets: offered.clone(),
            })
            .expect("P0 chooses what is left");
        let state = runner.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        let toughness = |name: &str| {
            state
                .battlefield
                .iter()
                .map(|id| &state.objects[id])
                .find(|object| object.name == name)
                .and_then(|object| object.toughness(Reader::Outside))
        };
        assert_eq!(toughness("Serra Angel"), Some(2), "it got -2/-2");
        assert_eq!(
            toughness("Runeclaw Bear"),
            (!offered.is_empty()).then_some(2),
            "the chosen Bear did not"
        );
    }
}

/// The other choices among P1's cards that P0 may be making when P1 leaves. Nothing can be chosen any
/// more, P0 isn't asked again, and the spell or ability is done.
///
/// - Author of Shadows: "When this creature enters, exile all opponents' graveyards. Choose a nonland
///   card exiled this way."
/// - Grenzo, Crooked Jailer: "When Grenzo enters …, heist target opponent's library."
/// - Harm's Way: "The next 2 damage that a source of your choice would deal to you … is dealt to any
///   target instead." P0 has no source themselves.
#[test]
fn no_choice_is_left_stranded_when_every_candidate_left_with_p1() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    for (name, target, prompt) in [
        ("Author of Shadows", None, "ChooseFromZoneChoice"),
        ("Grenzo, Crooked Jailer", Some(P1), "ChooseFromZoneChoice"),
        ("Harm's Way", Some(P2), "DamageSourceChoice"),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let card = scenario.add_real_card(P0, name, Zone::Hand, db);
        scenario.add_real_card(P1, "Runeclaw Bear", Zone::Battlefield, db);
        for card in ["Craw Wurm", "Shock"] {
            scenario.add_real_card(P1, card, Zone::Graveyard, db);
        }
        for card in ["Shivan Dragon", "Shock", "Serra Angel", "Forest"] {
            scenario.add_real_card(P1, card, Zone::Library, db);
        }
        let pool = [ManaType::White, ManaType::Black, ManaType::Red]
            .into_iter()
            .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 5])
            .collect();
        scenario.with_mana_pool(P0, pool);
        let mut runner = scenario.build();
        announce(&mut runner, card, CastPaymentMode::Auto);
        for _ in 0..8 {
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                    GameAction::ChooseTarget {
                        target: target.map(TargetRef::Player),
                    }
                }
                _ => break,
            };
            runner.act(action).expect("the answer is legal");
        }
        assert_eq!(
            runner.state().waiting_for.variant_name(),
            prompt,
            "reach: {name}"
        );
        p1_leaves(&mut runner);
        let mut runner = saved_and_restored(&runner);
        let state = runner.state();
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 },
            "{name}"
        );
        assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
        runner
            .act(GameAction::PassPriority)
            .expect("P0 has priority");
    }
}

/// P1's Emergent Ultimatum: "Search your library for up to three monocolored cards with different
/// names and exile them. An opponent chooses one of those cards. Shuffle that card into your
/// library. You may cast the other cards …" P1 leaves with all three while P0 is choosing. The
/// spell goes on resolving (CR 608.2m) without a chosen card, and P1 casts nothing.
#[test]
fn an_opponent_no_longer_chooses_among_a_departed_casters_cards() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ultimatum = scenario.add_real_card(P1, "Emergent Ultimatum", Zone::Hand, db);
    let found = ["Shivan Dragon", "Shock", "Serra Angel"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Library, db));
    let pool = [ManaType::Black, ManaType::Green, ManaType::Blue]
        .into_iter()
        .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 4])
        .collect();
    scenario.with_mana_pool(P1, pool);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    announce(&mut runner, ultimatum, CastPaymentMode::Auto);
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, .. } if *player != P1 => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::SearchChoice { .. } => GameAction::SelectCards {
                cards: found.to_vec(),
            },
            _ => legal_actions(runner.state())
                .pop()
                .expect("there is a legal answer"),
        };
        runner.act(action).expect("the answer is legal");
    }
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { cards, .. } if cards.len() == 3
        ),
        "reach: an opponent chooses, got {:?}",
        runner.state().waiting_for
    );
    p1_leaves(&mut runner);
    let runner = saved_and_restored(&runner);
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player != P1),
        "got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
}

mod replay_compatibility {
    use std::sync::Arc;

    use engine::database::{CardDatabase, ComboTable};
    use engine::game::deck_loading::{DeckList, PlayerDeckList};
    use engine::game::engine::apply;
    use engine::game::printed_cards::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };
    use engine::game::replay::{reconstruct_initial_state, ReplayPlayer};
    use engine::types::ability::TargetRef;
    use engine::types::actions::{
        GameAction, MulliganChoice, ResolveAllConsentDecision, ResolveAllScope,
    };
    use engine::types::format::FormatConfig;
    use engine::types::game_state::{
        CastPaymentMode, DepartedOwnedObjectsRules, GameState, PersistedGameState,
        PersistedRestoreFinalization, WaitingFor,
    };
    use engine::types::identifiers::ObjectId;
    use engine::types::match_config::MatchConfig;
    use engine::types::phase::Phase;
    use engine::types::player::PlayerId;
    use engine::types::replay::{
        ReplayHeader, ReplayLog, DEPARTED_OWNED_OBJECTS_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
        SOLVED_TRIGGER_FORMAT_VERSION, STACK_EXIT_EXILE_FORMAT_VERSION,
    };
    use engine::types::zones::Zone;

    use super::{P0, P1};
    use crate::support::shared_card_db;

    fn subset_db(names: &[&str]) -> Arc<CardDatabase> {
        let full = shared_card_db().expect("the integration card fixture is committed");
        let set = names.iter().map(|name| (*name).to_owned()).collect();
        Arc::new(
            CardDatabase::from_json_str(&full.export_subset_json(&set))
                .expect("subset card db loads"),
        )
    }

    fn record_action(
        live: &mut GameState,
        log: &mut ReplayLog,
        actor: PlayerId,
        action: GameAction,
    ) {
        apply(live, actor, action.clone()).expect("recorded action applies");
        log.push_action(actor, action);
    }

    fn keep_opening_hands_and_enter_main(live: &mut GameState, log: &mut ReplayLog) {
        while let WaitingFor::MulliganDecision { pending, .. } = &live.waiting_for {
            let seat = pending[0].player;
            record_action(
                live,
                log,
                seat,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            );
        }
        while live.phase != Phase::PreCombatMain {
            let WaitingFor::Priority { player } = live.waiting_for else {
                panic!(
                    "expected priority before PreCombatMain, got {:?}",
                    live.waiting_for
                );
            };
            record_action(live, log, player, GameAction::PassPriority);
        }
    }

    fn find_hand_card(state: &GameState, seat: usize, name: &str) -> Option<ObjectId> {
        state.players[seat]
            .hand
            .iter()
            .copied()
            .find(|id| state.objects[id].name == name)
    }

    fn load_at_version(log: &ReplayLog, version: u32, db: &Arc<CardDatabase>) -> ReplayPlayer {
        let mut versioned = log.clone();
        versioned.format_version = Some(version);
        let bytes = serde_json::to_vec(&versioned).expect("serialize ReplayLog");
        let decoded: ReplayLog = serde_json::from_slice(&bytes).expect("deserialize ReplayLog");
        ReplayPlayer::load(decoded, Some(db), &ComboTable::default())
            .unwrap_or_else(|error| panic!("format {version} recording should load: {error}"))
    }

    fn riftsweeper_header(player_count: u8, db: &Arc<CardDatabase>) -> ReplayHeader {
        let mut p0_deck = vec!["Forest".to_owned(); 20];
        p0_deck.extend(std::iter::repeat_n("Lotus Petal".to_owned(), 20));
        p0_deck.extend(std::iter::repeat_n("Riftsweeper".to_owned(), 20));
        let mut p1_deck = vec!["Shivan Dragon".to_owned(); 30];
        p1_deck.extend(std::iter::repeat_n("Mountain".to_owned(), 30));
        let p2_deck = vec!["Plains".to_owned(); 60];
        let mut header = ReplayHeader {
            format_config: FormatConfig::free_for_all(),
            match_config: MatchConfig::default(),
            player_count,
            first_player: Some(0),
            seed: 0,
            deck_data: Some(DeckList {
                player: PlayerDeckList {
                    main_deck: p0_deck,
                    ..Default::default()
                },
                opponent: PlayerDeckList {
                    main_deck: p1_deck,
                    ..Default::default()
                },
                ai_decks: if player_count > 2 {
                    vec![PlayerDeckList {
                        main_deck: p2_deck,
                        ..Default::default()
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            }),
            accepted_registrations: None,
        };
        let combos = ComboTable::default();
        header.seed = (0..256)
            .find(|&seed| {
                header.seed = seed;
                let state =
                    reconstruct_initial_state(&header, Some(db), &combos).expect("header starts");
                find_hand_card(&state, 0, "Forest").is_some()
                    && find_hand_card(&state, 0, "Lotus Petal").is_some()
                    && find_hand_card(&state, 0, "Riftsweeper").is_some()
                    && find_hand_card(&state, 1, "Shivan Dragon").is_some()
            })
            .expect("seed deals Forest, Lotus Petal, Riftsweeper to P0 and Shivan Dragon to P1");
        header
    }

    fn play_forest_petal_and_cast_riftsweeper(
        live: &mut GameState,
        log: &mut ReplayLog,
        concede_p1_first: bool,
    ) -> (Option<u32>, ObjectId) {
        let forest = find_hand_card(live, 0, "Forest").expect("Forest in hand");
        let forest_card = live.objects[&forest].card_id;
        record_action(
            live,
            log,
            P0,
            GameAction::PlayLand {
                object_id: forest,
                card_id: forest_card,
            },
        );
        let petal = find_hand_card(live, 0, "Lotus Petal").expect("Lotus Petal in hand");
        let petal_card = live.objects[&petal].card_id;
        record_action(
            live,
            log,
            P0,
            GameAction::CastSpell {
                object_id: petal,
                card_id: petal_card,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        );
        while !live.stack.is_empty() {
            let WaitingFor::Priority { player } = live.waiting_for else {
                panic!(
                    "expected priority resolving Lotus Petal, got {:?}",
                    live.waiting_for
                );
            };
            record_action(live, log, player, GameAction::PassPriority);
        }
        let concession_step = if concede_p1_first {
            record_action(live, log, P1, GameAction::Concede { player_id: P1 });
            Some(log.actions.len() as u32)
        } else {
            None
        };
        let sweeper = find_hand_card(live, 0, "Riftsweeper").expect("Riftsweeper in hand");
        let sweeper_card = live.objects[&sweeper].card_id;
        record_action(
            live,
            log,
            P0,
            GameAction::CastSpell {
                object_id: sweeper,
                card_id: sweeper_card,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        );
        while !live.stack.is_empty() {
            let WaitingFor::Priority { player } = live.waiting_for else {
                break;
            };
            record_action(live, log, player, GameAction::PassPriority);
        }
        (concession_step, sweeper)
    }

    /// CR 104.3a + CR 800.4a + CR 603.3d: a plain continuing three-player concession recorded
    /// before format 24 retains the departing player's owned cards (including Shivan Dragon) in
    /// exile so Riftsweeper's ETB trigger still opens a target choice and can shuffle Shivan
    /// Dragon into P1's library, matching the v0.153.0 writer. Under format 24, P1's cards leave
    /// the game and Riftsweeper's ETB trigger is removed for lack of a target.
    #[test]
    fn pre_24_replay_preserves_departed_cards_in_exile_for_riftsweeper() {
        let db = subset_db(&[
            "Forest",
            "Lotus Petal",
            "Riftsweeper",
            "Shivan Dragon",
            "Mountain",
            "Plains",
        ]);
        let combos = ComboTable::default();
        let header = riftsweeper_header(3, &db);

        // 1. Current format (24): P1's cards leave the game; Riftsweeper has no target.
        let mut live_v24 =
            reconstruct_initial_state(&header, Some(&db), &combos).expect("header starts");
        let mut log_v24 = ReplayLog::new(header.clone());
        keep_opening_hands_and_enter_main(&mut live_v24, &mut log_v24);
        let dragon = find_hand_card(&live_v24, 1, "Shivan Dragon").expect("P1 holds Shivan Dragon");
        let (concession_step, sweeper) =
            play_forest_petal_and_cast_riftsweeper(&mut live_v24, &mut log_v24, true);
        let concession_step = concession_step.expect("P1 conceded");
        assert_eq!(live_v24.objects[&sweeper].zone, Zone::Battlefield);
        assert!(live_v24.stack.is_empty());
        assert_eq!(live_v24.waiting_for, WaitingFor::Priority { player: P0 });

        let mut player_v24 = load_at_version(&log_v24, REPLAY_FORMAT_VERSION, &db);
        let after_concede_v24 = player_v24
            .seek(concession_step)
            .expect("format 24 replays concession");
        assert_eq!(
            after_concede_v24.departed_owned_objects_rules,
            DepartedOwnedObjectsRules::LeaveTheGame
        );
        assert!(after_concede_v24.players[1].is_eliminated);
        assert!(after_concede_v24.game_end.is_none());
        assert!(!after_concede_v24.objects.contains_key(&dragon));
        assert!(!after_concede_v24.exile.contains(&dragon));
        assert!(
            after_concede_v24
                .exile
                .iter()
                .all(|id| after_concede_v24.objects[id].owner != P1),
            "format 24 removes every P1-owned card from exile"
        );
        assert!(
            after_concede_v24
                .objects
                .values()
                .all(|object| object.owner != P1),
            "format 24 removes every P1-owned object from state.objects"
        );

        let end_v24 = player_v24
            .seek(player_v24.len())
            .expect("format 24 replays through Riftsweeper");
        assert_eq!(end_v24, &live_v24);
        assert_eq!(end_v24.waiting_for, WaitingFor::Priority { player: P0 });

        // 2. Pre-24 formats (22 and 23): P1's cards stay in exile and Riftsweeper offers
        //    Shivan Dragon, then shuffles it into P1's library when chosen.
        let mut legacy_log = log_v24.clone();
        let mut probe_v22 = load_at_version(&legacy_log, SOLVED_TRIGGER_FORMAT_VERSION, &db);
        let at_trigger = probe_v22
            .seek(probe_v22.len())
            .expect("format 22 replays through Riftsweeper ETB")
            .clone();
        assert!(
            matches!(
                at_trigger.waiting_for,
                WaitingFor::TriggerTargetSelection { player: P0, .. }
            ),
            "format 22 should open Riftsweeper's target choice, got {:?}",
            at_trigger.waiting_for
        );
        assert!(
            super::offered_targets(&at_trigger).contains(&dragon),
            "format 22 Riftsweeper offers P1's retained Shivan Dragon"
        );
        let mut legacy_live = at_trigger;
        record_action(
            &mut legacy_live,
            &mut legacy_log,
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(dragon)),
            },
        );
        while !legacy_live.stack.is_empty() {
            let WaitingFor::Priority { player } = legacy_live.waiting_for else {
                panic!(
                    "expected priority resolving Riftsweeper trigger, got {:?}",
                    legacy_live.waiting_for
                );
            };
            record_action(
                &mut legacy_live,
                &mut legacy_log,
                player,
                GameAction::PassPriority,
            );
        }
        assert_eq!(legacy_live.objects[&dragon].zone, Zone::Library);
        assert!(legacy_live.library_of(P1).contains(&dragon));

        for version in [
            SOLVED_TRIGGER_FORMAT_VERSION,
            STACK_EXIT_EXILE_FORMAT_VERSION,
            DEPARTED_OWNED_OBJECTS_FORMAT_VERSION - 1,
        ] {
            let mut player = load_at_version(&legacy_log, version, &db);
            let after_concede = player
                .seek(concession_step)
                .expect("pre-24 replays plain continuing concession");
            assert_eq!(
                after_concede.departed_owned_objects_rules,
                DepartedOwnedObjectsRules::RetainedInExile
            );
            assert!(after_concede.players[1].is_eliminated);
            assert!(after_concede.game_end.is_none());
            assert_eq!(after_concede.objects[&dragon].zone, Zone::Exile);
            assert!(after_concede.exile.contains(&dragon));
            assert!(
                after_concede
                    .objects
                    .values()
                    .filter(|object| object.owner == P1)
                    .all(|object| object.zone == Zone::Exile),
                "format {version} keeps P1's owned objects in exile"
            );

            let end = player
                .seek(player.len())
                .expect("pre-24 replays through Riftsweeper target and resolution")
                .clone();
            assert_eq!(
                end, legacy_live,
                "format {version} preserves v0.153.0 state"
            );
            assert_eq!(end.objects[&dragon].zone, Zone::Library);

            // Backward and forward seek stay consistent across checkpoints.
            let back = player
                .seek(concession_step)
                .expect("backward seek succeeds");
            assert!(back.exile.contains(&dragon));
            let forward = player.seek(player.len()).expect("forward seek succeeds");
            assert_eq!(forward, &end);

            // Saving a replayed pre-24 state restores under today's rules.
            let saved =
                serde_json::to_string(&PersistedGameState::capture(end)).expect("save serializes");
            let restored = serde_json::from_str::<PersistedGameState>(&saved)
                .expect("save decodes")
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .expect("save prepares")
                .finalize_after_rehydration(|state| {
                    rehydrate_game_from_card_db_with_finalization(
                        state,
                        &db,
                        CardDbRehydrationFinalization::Defer,
                    );
                    Ok(())
                })
                .expect("save restores");
            assert_eq!(
                restored.departed_owned_objects_rules,
                DepartedOwnedObjectsRules::LeaveTheGame
            );
        }
    }

    /// Unaffected legacy controls: a two-player concession that ends the game (CR 800.1,
    /// `StayWhereTheGameEnded`) and a three-player game with no departure replay identically
    /// across formats 22, 23, and 24.
    #[test]
    fn unaffected_legacy_controls_replay_identically_across_format_24() {
        let db = subset_db(&[
            "Forest",
            "Lotus Petal",
            "Riftsweeper",
            "Shivan Dragon",
            "Mountain",
            "Plains",
        ]);
        let combos = ComboTable::default();

        // Control A: 2-player concession ends the game immediately.
        let header_2p = riftsweeper_header(2, &db);
        let mut live_2p =
            reconstruct_initial_state(&header_2p, Some(&db), &combos).expect("2p starts");
        let mut log_2p = ReplayLog::new(header_2p);
        keep_opening_hands_and_enter_main(&mut live_2p, &mut log_2p);
        let dragon = find_hand_card(&live_2p, 1, "Shivan Dragon").expect("P1 holds Shivan Dragon");
        record_action(
            &mut live_2p,
            &mut log_2p,
            P1,
            GameAction::Concede { player_id: P1 },
        );
        assert!(live_2p.game_end.is_some());
        assert_eq!(live_2p.objects[&dragon].zone, Zone::Hand);

        for version in [
            SOLVED_TRIGGER_FORMAT_VERSION,
            STACK_EXIT_EXILE_FORMAT_VERSION,
            REPLAY_FORMAT_VERSION,
        ] {
            let mut player = load_at_version(&log_2p, version, &db);
            let end = player.seek(player.len()).expect("2p concession replays");
            assert_eq!(
                end, &live_2p,
                "2p game-ending concession matches at format {version}"
            );
        }

        // Control B: 3-player game with no departure (Riftsweeper resolves with empty exile).
        let header_3p = riftsweeper_header(3, &db);
        let mut live_3p =
            reconstruct_initial_state(&header_3p, Some(&db), &combos).expect("3p starts");
        let mut log_3p = ReplayLog::new(header_3p);
        keep_opening_hands_and_enter_main(&mut live_3p, &mut log_3p);
        let (_, sweeper) = play_forest_petal_and_cast_riftsweeper(&mut live_3p, &mut log_3p, false);
        assert_eq!(live_3p.objects[&sweeper].zone, Zone::Battlefield);
        assert!(live_3p.eliminated_players.is_empty());

        for version in [
            SOLVED_TRIGGER_FORMAT_VERSION,
            STACK_EXIT_EXILE_FORMAT_VERSION,
            REPLAY_FORMAT_VERSION,
        ] {
            let mut player = load_at_version(&log_3p, version, &db);
            let end = player.seek(player.len()).expect("3p no-departure replays");
            assert_eq!(
                end, &live_3p,
                "3p no-departure game matches at format {version}"
            );
        }
    }

    /// Batched production replay boundary: a lethal Lightning Bolt resolved through
    /// `BeginResolveAll` + `RespondResolveAllConsent` eliminates P1 in a three-player game loaded
    /// through `ReplayPlayer::load`. Pre-24 formats retain P1's cards in exile; format 24 removes
    /// them from the game.
    #[test]
    fn batched_resolve_all_departure_preserves_pre_24_exile_and_removes_in_24() {
        let db = subset_db(&["Mountain", "Lightning Bolt", "Shivan Dragon", "Plains"]);
        let combos = ComboTable::default();
        let mut p0_deck = vec!["Mountain".to_owned(); 30];
        p0_deck.extend(std::iter::repeat_n("Lightning Bolt".to_owned(), 30));
        let mut p1_deck = vec!["Shivan Dragon".to_owned(); 30];
        p1_deck.extend(std::iter::repeat_n("Mountain".to_owned(), 30));
        let p2_deck = vec!["Plains".to_owned(); 60];
        let mut format_config = FormatConfig::free_for_all();
        format_config.starting_life = 3;
        let mut header = ReplayHeader {
            format_config,
            match_config: MatchConfig::default(),
            player_count: 3,
            first_player: Some(0),
            seed: 0,
            deck_data: Some(DeckList {
                player: PlayerDeckList {
                    main_deck: p0_deck,
                    ..Default::default()
                },
                opponent: PlayerDeckList {
                    main_deck: p1_deck,
                    ..Default::default()
                },
                ai_decks: vec![PlayerDeckList {
                    main_deck: p2_deck,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            accepted_registrations: None,
        };
        header.seed = (0..256)
            .find(|&seed| {
                header.seed = seed;
                let state =
                    reconstruct_initial_state(&header, Some(&db), &combos).expect("header starts");
                find_hand_card(&state, 0, "Mountain").is_some()
                    && find_hand_card(&state, 0, "Lightning Bolt").is_some()
                    && find_hand_card(&state, 1, "Shivan Dragon").is_some()
            })
            .expect("seed gives P0 Mountain+Bolt and P1 Shivan Dragon");

        let mut live = reconstruct_initial_state(&header, Some(&db), &combos).expect("starts");
        let mut log = ReplayLog::new(header);
        keep_opening_hands_and_enter_main(&mut live, &mut log);
        let dragon = find_hand_card(&live, 1, "Shivan Dragon").expect("P1 holds Shivan Dragon");
        let mountain = find_hand_card(&live, 0, "Mountain").expect("Mountain in hand");
        let mountain_card = live.objects[&mountain].card_id;
        record_action(
            &mut live,
            &mut log,
            P0,
            GameAction::PlayLand {
                object_id: mountain,
                card_id: mountain_card,
            },
        );
        let bolt = find_hand_card(&live, 0, "Lightning Bolt").expect("Lightning Bolt in hand");
        let bolt_card = live.objects[&bolt].card_id;
        record_action(
            &mut live,
            &mut log,
            P0,
            GameAction::CastSpell {
                object_id: bolt,
                card_id: bolt_card,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        );
        assert!(matches!(
            live.waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ));
        record_action(
            &mut live,
            &mut log,
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
        );
        record_action(
            &mut live,
            &mut log,
            P0,
            GameAction::BeginResolveAll {
                max_resolutions: 0,
                scope: ResolveAllScope::Shared,
            },
        );
        while let WaitingFor::ResolveAllConsent {
            epoch,
            representative,
        } = live.waiting_for
        {
            record_action(
                &mut live,
                &mut log,
                representative,
                GameAction::RespondResolveAllConsent {
                    epoch,
                    decision: ResolveAllConsentDecision::Grant,
                },
            );
        }
        assert!(
            live.players[1].is_eliminated,
            "reach: Resolve All killed P1"
        );
        assert!(live.game_end.is_none(), "reach: P0 and P2 keep playing");
        assert!(live.stack.is_empty());

        for version in [
            SOLVED_TRIGGER_FORMAT_VERSION,
            STACK_EXIT_EXILE_FORMAT_VERSION,
        ] {
            let mut player = load_at_version(&log, version, &db);
            let end = player
                .seek(player.len())
                .expect("pre-24 Resolve All departure replays");
            assert_eq!(
                end.departed_owned_objects_rules,
                DepartedOwnedObjectsRules::RetainedInExile
            );
            assert!(end.players[1].is_eliminated);
            assert!(end.game_end.is_none());
            assert_eq!(end.objects[&dragon].zone, Zone::Exile);
            assert!(end.exile.contains(&dragon));
            assert!(
                end.objects
                    .values()
                    .filter(|object| object.owner == P1)
                    .all(|object| object.zone == Zone::Exile),
                "format {version} keeps P1's owned objects in exile"
            );
        }

        let mut player_v24 = load_at_version(&log, REPLAY_FORMAT_VERSION, &db);
        let end_v24 = player_v24
            .seek(player_v24.len())
            .expect("format 24 Resolve All departure replays");
        assert_eq!(end_v24, &live);
        assert_eq!(
            end_v24.departed_owned_objects_rules,
            DepartedOwnedObjectsRules::LeaveTheGame
        );
        assert!(!end_v24.objects.contains_key(&dragon));
        assert!(!end_v24.exile.contains(&dragon));
        assert!(end_v24.objects.values().all(|object| object.owner != P1));
    }
}
