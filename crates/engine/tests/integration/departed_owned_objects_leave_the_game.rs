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
                target: Some(TargetRef::Object(goblin)),
            },
            WaitingFor::PhyrexianPayment { shards, .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana; shards.len()],
            },
            other => panic!("unexpected prompt while casting Act of Aggression: {other:?}"),
        };
        runner.act(action).expect("the answer is legal");
    }
    let stolen = &runner.state().objects[&goblin];
    assert_eq!((stolen.owner, stolen.controller), (P1, P0), "reach");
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

/// CR 800.4a + CR 701.68a: Soul Immolation costs "blight X". Vorinclex and Winding Constrictor
/// both change how many counters P0 puts, and P0 is choosing which comes first when the spell's
/// owner leaves. The payment goes with the spell: no counter is put. Vedalken Orrery ("You may cast
/// spells as though they had flash.") allows it in P2's turn too.
#[test]
fn an_abandoned_spells_blight_puts_no_counters() {
    for turn in [P0, P2] {
        let (mut runner, soul, permanents, _) = p0_may_cast_p1s_card(
            "Soul Immolation",
            turn,
            &[
                "Vorinclex, Monstrous Raider",
                "Winding Constrictor",
                "Vedalken Orrery",
            ],
            &[],
        );
        announce(&mut runner, soul, CastPaymentMode::Auto);
        let vorinclex = permanents[0];
        runner
            .act(GameAction::ChooseX { value: 1 })
            .expect("X can be 1");
        runner
            .act(GameAction::SelectCards {
                cards: vec![vorinclex],
            })
            .expect("P0 may blight Vorinclex");
        let events = p1_leaves_while_p0_pays(&mut runner, soul);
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

/// P0 sacrifices the Bear to P1's Village Rites, and P1 leaves. The sacrifice was made, so what the
/// replacement effects do with it outlives the spell.
fn p1_leaves_while_p2_orders_their_tokens(runner: &mut GameRunner, bear: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .expect("P0 may sacrifice the Bear");
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P2, .. }
        ),
        "P2 is still asked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Exile, "reach");
}

fn p2s_tokens(state: &GameState) -> usize {
    state
        .objects
        .values()
        .filter(|object| object.is_token && object.controller == P2)
        .count()
}

/// CR 608.2g: Etali's ability goes on once P2 has the tokens.
#[test]
fn the_offer_goes_on_after_a_replacement_effect_is_done() {
    let EtalisOffer {
        mut runner,
        spell: rites,
        dragon,
        permanents,
    } = etali_offers(3, "Village Rites", &["Runeclaw Bear"], P2S_TOKENS);
    runner
        .act(cast_offered(rites))
        .expect("P0 may cast Village Rites");
    p1_leaves_while_p2_orders_their_tokens(&mut runner, permanents[0]);
    let mut runner = saved_and_restored(&runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P2 orders the replacement effects");
    assert_eq!(p2s_tokens(runner.state()), 2);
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

/// CR 117.3c: P0 cast P1's card from priority in P2's turn. After whatever outlived the cast, P0
/// has priority again, not the active player.
#[test]
fn p0_has_priority_after_what_outlived_the_cast() {
    let (mut runner, rites, permanents, _) =
        p0_may_cast_p1s_card("Village Rites", P2, &["Runeclaw Bear"], P2S_TOKENS);
    announce(&mut runner, rites, CastPaymentMode::Auto);
    p1_leaves_while_p2_orders_their_tokens(&mut runner, permanents[0]);
    let mut runner = saved_and_restored(&runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P2 orders the replacement effects");
    assert_eq!(p2s_tokens(runner.state()), 2);
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.priority_player, P0);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 has priority");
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
