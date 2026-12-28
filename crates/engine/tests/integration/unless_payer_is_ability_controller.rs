//! Who is asked to pay an "unless" cost.
//!
//! CR 109.5: "you" is the ability's controller, so "unless you pay" asks that
//! player on any player's turn (Flash, Rotting Giant, Faerie Impostor).
//! CR 603.2b + CR 102.1: "at the beginning of each player's upkeep, that player
//! ... unless they ..." asks the player whose upkeep began (Blood Clock, Mogis).
//! CR 805.4d: on a shared team upkeep, Blood Clock triggers for each active player
//! and Mogis for each active opponent. Each trigger asks that player.
//! CR 707.10: a copy of an ability asks the player who put the copy on the stack
//! (Rotting Giant's trigger copied by Return the Favor), and every other "you" of
//! the copy is that player too (Springjack Shepherd's trigger).
//! CR 113.8 + CR 702.59a: recover asks the trigger's controller, who is the player
//! whose graveyard the card is in (Grim Harvest). A copy asks its own controller, as
//! above.
//!
//! Three stored payer values are involved:
//! - `OriginalController`: "you", the ability's controller.
//! - `TriggeringPlayer`: "that player" of an upkeep trigger.
//! - `Controller`: written only by earlier versions, in card-data exports and in
//!   saved games, for both of the above. It asks the active seat. For Blood Clock and
//!   Mogis, that preserves the upkeep payer on individual turns. On shared team
//!   turns, it still asks the same seat for every firing.
//!
//! Every card comes from the card fixture, so its Oracle text is the printed one:
//! - Flash: "You may put a creature card from your hand onto the battlefield. If
//!   you do, sacrifice it unless you pay its mana cost reduced by {2}."
//! - Mana Leak: "Counter target spell unless its controller pays {3}."
//! - Blood Clock: "At the beginning of each player's upkeep, that player returns
//!   a permanent they control to its owner's hand unless they pay 2 life."
//! - Mogis, God of Slaughter: "At the beginning of each opponent's upkeep, Mogis
//!   deals 2 damage to that player unless they sacrifice a creature of their
//!   choice."
//! - Rotting Giant: "Whenever this creature attacks or blocks, sacrifice it
//!   unless you exile a card from your graveyard."
//! - Faerie Impostor: "When this creature enters, sacrifice it unless you return
//!   another creature you control to its owner's hand."
//! - Return the Favor: "+ {1} — Copy target instant spell, sorcery spell,
//!   activated ability, or triggered ability. You may choose new targets for the
//!   copy."
//! - Springjack Shepherd: "Chroma — When this creature enters, create a 0/1 white
//!   Goat creature token for each white mana symbol in the mana costs of permanents
//!   you control."
//! - Grim Harvest: "Return target creature card from your graveyard to your hand.
//!   Recover {2}{B} (When a creature is put into your graveyard from the
//!   battlefield, you may pay {2}{B}. If you do, return this card from your
//!   graveyard to your hand. Otherwise, exile this card.)"

use std::collections::BTreeSet;
use std::io::Write;
use std::sync::Arc;

use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::types::ability::{AbilityCost, QuantityExpr, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

use crate::support::shared_card_db;

/// The third and fourth seats: P0 and P1 against P2 and P3 in Two-Headed Giant.
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Exactly Flash's {1}{U}, so every other payment has to come from lands.
fn flash_mana() -> Vec<ManaUnit> {
    [ManaType::Blue, ManaType::Colorless]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect()
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

/// The player and cost of the unless prompt the game is waiting on.
fn unless_prompt(runner: &GameRunner) -> (PlayerId, AbilityCost) {
    match &runner.state().waiting_for {
        WaitingFor::UnlessPayment { player, cost, .. } => (*player, cost.clone()),
        other => panic!("expected an unless payment prompt, got {other:?}"),
    }
}

fn answer_unless(runner: &mut GameRunner, pay: bool) {
    runner
        .act(GameAction::PayUnlessCost { pay })
        .expect("the unless prompt is answered");
}

/// CR 117.3b: nothing is left to resolve and the active player has priority.
fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0's priority, got {:?}",
        runner.state().waiting_for
    );
}

struct FlashGame {
    runner: GameRunner,
    /// The creature card Flash puts onto the battlefield.
    put: ObjectId,
    /// A second creature card in the caster's hand, never chosen.
    decoy: ObjectId,
    /// One untapped basic of each player, able to pay `put`'s reduced cost.
    lands: [ObjectId; 2],
    /// One Grizzly Bears of each player.
    bears: [ObjectId; 2],
}

/// P0's main phase: `caster` casts Flash and puts the card named `put` onto the
/// battlefield. Stops at Flash's unless prompt.
fn flash_put(caster: PlayerId, put: &str, color: ManaColor) -> Option<FlashGame> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lands = [P0, P1].map(|player| scenario.add_basic_land(player, color));
    let bears = [P0, P1]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains", "Plains"]);
    }
    let flash = scenario.add_real_card(caster, "Flash", Zone::Hand, db);
    let put = scenario.add_real_card(caster, put, Zone::Hand, db);
    let decoy = scenario.add_real_card(caster, "Grizzly Bears", Zone::Hand, db);
    scenario.with_mana_pool(caster, flash_mana());

    let mut runner = scenario.build();
    if caster != P0 {
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
    }
    runner.cast(flash).commit();
    runner.advance_until_stack_empty();

    let WaitingFor::OptionalEffectChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "expected Flash's \"you may\", got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, caster);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the caster puts a creature card onto the battlefield");
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the choice of a creature card, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, caster);
    assert!(cards.contains(&put) && cards.contains(&decoy));
    runner
        .act(GameAction::SelectCards { cards: vec![put] })
        .expect("the creature card is chosen");

    Some(FlashGame {
        runner,
        put,
        decoy,
        lands,
        bears,
    })
}

/// Flash with Elvish Visionary ({1}{G}, "When this creature enters, draw a
/// card."), up to the unless prompt, which must ask `caster` for {G}.
fn flash_visionary(caster: PlayerId) -> Option<FlashGame> {
    let game = flash_put(caster, "Elvish Visionary", ManaColor::Green)?;
    // CR 118.7a: only the generic part of {1}{G} is reduced.
    assert_eq!(
        unless_prompt(&game.runner),
        (
            caster,
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 0,
                },
            }
        ),
        "Flash's \"you\" is its controller"
    );
    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    assert_eq!(
        hand_size(&game.runner, caster),
        1,
        "the enters trigger waits until Flash has finished resolving"
    );
    Some(game)
}

fn assert_flash_paid(caster: PlayerId) {
    let Some(mut game) = flash_visionary(caster) else {
        return;
    };
    answer_unless(&mut game.runner, true);
    game.runner.advance_until_stack_empty();

    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    for (player, land) in [P0, P1].into_iter().zip(game.lands) {
        assert_eq!(
            game.runner.state().objects[&land].tapped,
            player == caster,
            "only the caster's Forest pays"
        );
    }
    assert_eq!(zone(&game.runner, game.decoy), Zone::Hand);
    assert_eq!(hand_size(&game.runner, caster), 2, "Visionary drew a card");
    assert_settled(&game.runner);
}

fn assert_flash_declined(caster: PlayerId) {
    let Some(mut game) = flash_visionary(caster) else {
        return;
    };
    answer_unless(&mut game.runner, false);

    // Flash ruling: "If you choose not to pay, the creature is sacrificed
    // immediately. No player will get priority in between".
    assert_eq!(zone(&game.runner, game.put), Zone::Graveyard);
    assert_eq!(hand_size(&game.runner, caster), 1);
    // Flash ruling: "it will trigger enters-the-battlefield abilities even if
    // you choose not to pay."
    game.runner.advance_until_stack_empty();
    assert_eq!(hand_size(&game.runner, caster), 2, "Visionary drew a card");
    assert_eq!(zone(&game.runner, game.decoy), Zone::Hand);
    for land in game.lands {
        assert!(!game.runner.state().objects[&land].tapped);
    }
    assert_settled(&game.runner);
}

#[test]
fn flash_on_the_opponents_turn_asks_its_controller_who_pays() {
    assert_flash_paid(P1);
}

#[test]
fn flash_on_the_opponents_turn_asks_its_controller_who_declines() {
    assert_flash_declined(P1);
}

/// Control: on the caster's own turn the controller is also the active player.
#[test]
fn flash_on_its_controllers_turn_asks_that_player() {
    assert_flash_paid(P0);
    assert_flash_declined(P0);
}

/// Control: "unless its controller pays" asks the targeted spell's controller,
/// here neither Mana Leak's controller nor the active player.
#[test]
fn mana_leak_asks_the_targeted_spells_controller() {
    for pay in [true, false] {
        let Some(db) = shared_card_db() else {
            return;
        };
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let islands = [(); 3].map(|()| scenario.add_basic_land(P1, ManaColor::Blue));
        let flash = scenario.add_real_card(P1, "Flash", Zone::Hand, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
        let leak = scenario.add_real_card(P0, "Mana Leak", Zone::Hand, db);
        for player in [P0, P1] {
            scenario.with_mana_pool(player, flash_mana());
        }
        let mut runner = scenario.build();
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        runner.cast(flash).commit();
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority");
        runner.cast(leak).target_object(flash).commit();
        runner.advance_until_stack_empty();

        assert_eq!(
            unless_prompt(&runner),
            (
                P1,
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![],
                        generic: 3,
                    },
                }
            )
        );
        answer_unless(&mut runner, pay);
        if pay {
            assert_eq!(zone(&runner, flash), Zone::Stack);
        } else {
            assert_eq!(zone(&runner, flash), Zone::Graveyard);
        }
        for island in islands {
            assert_eq!(runner.state().objects[&island].tapped, pay);
        }
        runner.advance_until_stack_empty();
        if pay {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P1, .. }
                ),
                "Flash resolves, got {:?}",
                runner.state().waiting_for
            );
        } else {
            assert_settled(&runner);
        }
    }
}

const BLOOD_CLOCK: &str = "Blood Clock";
const MOGIS: &str = "Mogis, God of Slaughter";

/// P0's upkeep with the trigger of P1's permanent alone on the stack.
struct UpkeepGame {
    runner: GameRunner,
    /// Blood Clock or Mogis, controlled by P1.
    source: ObjectId,
    /// One Grizzly Bears of each player.
    bears: [ObjectId; 2],
}

fn p0s_upkeep(name: &str, db: &CardDatabase) -> UpkeepGame {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let source = scenario.add_real_card(P1, name, Zone::Battlefield, db);
    let bears = [P0, P1]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    let state = runner.state();
    assert_eq!((state.phase, state.active_player), (Phase::Upkeep, P0));
    assert_eq!(state.stack.len(), 1);
    assert_eq!(
        (state.stack[0].source_id, state.stack[0].controller),
        (source, P1)
    );
    UpkeepGame {
        runner,
        source,
        bears,
    }
}

/// Each player's upkeep: P0 is asked although P1 controls Blood Clock. P0 has one
/// permanent, so declining leaves no choice of permanent.
fn assert_blood_clock_asks_p0(game: UpkeepGame, pay: bool) {
    let UpkeepGame {
        mut runner,
        source: clock,
        bears,
    } = game;
    runner.advance_until_stack_empty();
    assert_eq!(
        unless_prompt(&runner),
        (
            P0,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            }
        )
    );
    answer_unless(&mut runner, pay);
    runner.advance_until_stack_empty();

    let (life, bears_zone) = if pay {
        (18, Zone::Battlefield)
    } else {
        (20, Zone::Hand)
    };
    assert_eq!(runner.life(P0), life);
    assert_eq!(zone(&runner, bears[0]), bears_zone);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(zone(&runner, bears[1]), Zone::Battlefield);
    assert_eq!(zone(&runner, clock), Zone::Battlefield);
    assert_settled(&runner);
}

/// Each opponent's upkeep: P0 is asked although P1 controls Mogis, and only P0's
/// creature can be sacrificed.
fn assert_mogis_asks_p0(game: UpkeepGame, pay: bool) {
    let UpkeepGame {
        mut runner,
        source: mogis,
        bears,
    } = game;
    runner.advance_until_stack_empty();
    let (player, cost) = unless_prompt(&runner);
    assert_eq!(player, P0);
    assert!(matches!(cost, AbilityCost::Sacrifice(_)), "got {cost:?}");
    answer_unless(&mut runner, pay);
    if pay {
        let WaitingFor::WardSacrificeChoice {
            player, permanents, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected the sacrifice choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!((*player, permanents.as_slice()), (P0, &bears[..1]));
        runner
            .act(GameAction::SelectCards {
                cards: vec![bears[0]],
            })
            .expect("P0 sacrifices its Bears");
    }
    runner.advance_until_stack_empty();

    let (life, bears_zone) = if pay {
        (20, Zone::Graveyard)
    } else {
        (18, Zone::Battlefield)
    };
    assert_eq!(runner.life(P0), life);
    assert_eq!(zone(&runner, bears[0]), bears_zone);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(zone(&runner, bears[1]), Zone::Battlefield);
    assert_eq!(zone(&runner, mogis), Zone::Battlefield);
    assert_settled(&runner);
}

type UpkeepCase = (&'static str, fn(UpkeepGame, bool));

const UPKEEP_CASES: [UpkeepCase; 2] = [
    (BLOOD_CLOCK, assert_blood_clock_asks_p0),
    (MOGIS, assert_mogis_asks_p0),
];

#[test]
fn the_player_whose_upkeep_it_is_is_asked() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for (name, assert_asks_p0) in UPKEEP_CASES {
        for pay in [true, false] {
            assert_asks_p0(p0s_upkeep(name, db), pay);
        }
    }
}

/// The shared upkeep of P0 and P1 in a Two-Headed Giant game, with the two triggers
/// of P2's permanent on the stack.
struct SharedUpkeep {
    runner: GameRunner,
    /// Blood Clock or Mogis, controlled by P2.
    source: ObjectId,
    /// One Grizzly Bears of each player.
    bears: [ObjectId; 4],
    /// Whose upkeep each trigger is for, in the order the triggers resolve.
    firings: Vec<PlayerId>,
    /// Each player's life before the first trigger resolves.
    life: [i32; 4],
}

fn shared_upkeep(name: &str, db: &CardDatabase) -> SharedUpkeep {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::Untap);
    let source = scenario.add_real_card(P2, name, Zone::Battlefield, db);
    let bears = [P0, P1, P2, P3]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    // CR 805.7 + CR 603.3b: a team orders its triggers; P2 answers for theirs.
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!((*player, triggers.len()), (P2, 2));
        runner
            .act(GameAction::OrderTriggers { order: vec![0, 1] })
            .expect("P2 orders the triggers");
    }

    let state = runner.state();
    assert_eq!((state.phase, state.active_player), (Phase::Upkeep, P0));
    let firings: Vec<_> = state
        .stack
        .iter()
        .rev()
        .map(|entry| {
            assert_eq!((entry.source_id, entry.controller), (source, P2));
            match &entry.kind {
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::PhaseChangedFor { player, .. }),
                    ..
                } => *player,
                other => panic!("expected one teammate's upkeep trigger, got {other:?}"),
            }
        })
        .collect();
    // CR 805.4d: one trigger for each player of the active team.
    assert_eq!(firings.len(), 2);
    assert_eq!(
        BTreeSet::from_iter(firings.clone()),
        BTreeSet::from([P0, P1])
    );
    let life = [P0, P1, P2, P3].map(|player| runner.life(player));
    SharedUpkeep {
        runner,
        source,
        bears,
        firings,
        life,
    }
}

/// Resolves both triggers of `name` on the shared upkeep: each must ask the teammate
/// it is for. `payer` pays and the other teammate declines. Returns what became
/// of the payer and the other teammate: the change of their life and where their Bears
/// are.
fn resolve_shared_upkeep(
    name: &str,
    db: &CardDatabase,
    payer: PlayerId,
) -> [(PlayerId, i32, Zone); 2] {
    let SharedUpkeep {
        mut runner,
        source,
        bears,
        firings,
        life,
    } = shared_upkeep(name, db);
    for asked in firings {
        runner.advance_until_stack_empty();
        assert_eq!(unless_prompt(&runner).0, asked, "{name}, {payer:?} pays");
        answer_unless(&mut runner, asked == payer);
        if let WaitingFor::WardSacrificeChoice {
            player, permanents, ..
        } = &runner.state().waiting_for
        {
            let own = bears[payer.0 as usize];
            assert_eq!((*player, permanents.as_slice()), (payer, &[own][..]));
            runner
                .act(GameAction::SelectCards { cards: vec![own] })
                .expect("the payer sacrifices their own Bears");
        }
    }
    runner.advance_until_stack_empty();
    assert_settled(&runner);

    // The other team loses nothing.
    for player in [P2, P3] {
        assert_eq!(runner.life(player), life[player.0 as usize]);
        assert_eq!(zone(&runner, bears[player.0 as usize]), Zone::Battlefield);
    }
    assert_eq!(zone(&runner, source), Zone::Battlefield);
    let other = if payer == P0 { P1 } else { P0 };
    [payer, other].map(|player| {
        let seat = player.0 as usize;
        (
            player,
            runner.life(player) - life[seat],
            zone(&runner, bears[seat]),
        )
    })
}

/// CR 805.4d: P0 and P1 share the upkeep and only P0 is the active seat. Each is asked
/// for their own trigger and pays with their own life, or returns their own permanent.
#[test]
fn blood_clock_on_a_shared_upkeep_asks_each_teammate() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for (payer, other) in [(P0, P1), (P1, P0)] {
        assert_eq!(
            resolve_shared_upkeep(BLOOD_CLOCK, db, payer),
            [(payer, -2, Zone::Battlefield), (other, 0, Zone::Hand)]
        );
    }
}

/// CR 805.4d: as above. Each teammate sacrifices their own creature or takes the damage.
#[test]
fn mogis_on_a_shared_upkeep_asks_each_teammate() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for (payer, other) in [(P0, P1), (P1, P0)] {
        assert_eq!(
            resolve_shared_upkeep(MOGIS, db, payer),
            [(payer, 0, Zone::Graveyard), (other, -2, Zone::Battlefield)]
        );
    }
}

/// A card-data export with the current records of `name` and Grizzly Bears.
fn export_with(name: &str, db: &CardDatabase) -> String {
    let names = BTreeSet::from([name.to_string(), "Grizzly Bears".to_string()]);
    db.export_subset_json(&names)
}

/// Turns the payer of a current upkeep trigger into the one earlier versions
/// stored for it.
fn store_legacy_payer(payer: &mut Value) {
    assert_eq!(*payer, json!({ "type": "TriggeringPlayer" }));
    *payer = json!({ "type": "Controller" });
}

/// The payer of the only trigger of `name` with an unless cost.
fn printed_payer(name: &str, db: &CardDatabase) -> TargetFilter {
    let face = db.get_face_by_name(name).expect("the card is in the data");
    let payers: Vec<_> = face
        .triggers
        .iter()
        .filter_map(|trigger| trigger.unless_pay.as_ref())
        .map(|modifier| modifier.payer.clone())
        .collect();
    assert_eq!(payers.len(), 1, "{name} has one unless cost");
    payers[0].clone()
}

/// Card data exported by an earlier version still asks the player whose upkeep it
/// is, through the native loader (a file) and the browser loader (bytes).
#[test]
fn an_export_with_the_legacy_payer_asks_the_player_whose_upkeep_it_is() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for (name, assert_asks_p0) in UPKEEP_CASES {
        let mut export: Value =
            serde_json::from_str(&export_with(name, db)).expect("the export is JSON");
        let mut replaced = 0;
        for trigger in export[name.to_lowercase()]["triggers"]
            .as_array_mut()
            .expect("the card has triggers")
        {
            if let Some(payer) = trigger.pointer_mut("/unless_pay/payer") {
                store_legacy_payer(payer);
                replaced += 1;
            }
        }
        assert_eq!(replaced, 1, "{name} has one unless cost");
        let bytes = serde_json::to_vec(&export).expect("the export serializes");

        let mut file = tempfile::NamedTempFile::new().expect("create the export file");
        file.write_all(&bytes).expect("write the export file");
        let native = CardDatabase::from_export(file.path()).expect("the export file loads");
        let browser = CardDatabase::from_export_bytes(bytes).expect("the export bytes load");
        for db in [native, browser] {
            assert_eq!(printed_payer(name, &db), TargetFilter::Controller);
            for pay in [true, false] {
                assert_asks_p0(p0s_upkeep(name, &db), pay);
            }
        }
    }
}

/// The payer of the only object on the stack, an upkeep trigger.
fn stacked_payer(runner: &GameRunner) -> &TargetFilter {
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1);
    let StackEntryKind::TriggeredAbility { ability, .. } = &stack[0].kind else {
        panic!("expected the upkeep trigger, got {:?}", stack[0].kind);
    };
    &ability
        .unless_pay
        .as_ref()
        .expect("the trigger has an unless cost")
        .payer
}

/// Restores `saved` with the card data `db`, the way the server and the browser do.
fn restore(saved: &Value, db: &Arc<CardDatabase>) -> GameRunner {
    let encoded = serde_json::to_vec(saved).expect("the save serializes");
    let persisted: PersistedGameState =
        serde_json::from_slice(&encoded).expect("the save deserializes");
    let state = persisted
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save is accepted")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db));
            Ok(())
        })
        .expect("the restore finishes");
    GameRunner::from_state(state)
}

/// A game saved by an earlier version with the upkeep trigger on the stack keeps
/// the stored payer after a restore with current card data, and still asks the
/// player whose upkeep it is.
#[test]
fn a_save_with_the_legacy_payer_on_the_stack_asks_the_player_whose_upkeep_it_is() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for (name, assert_asks_p0) in UPKEEP_CASES {
        let current = Arc::new(
            CardDatabase::from_json_str(&export_with(name, db)).expect("the current data loads"),
        );
        assert_eq!(
            printed_payer(name, &current),
            TargetFilter::TriggeringPlayer
        );
        for pay in [true, false] {
            let game = p0s_upkeep(name, &current);
            assert_eq!(stacked_payer(&game.runner), &TargetFilter::TriggeringPlayer);
            let mut saved =
                serde_json::to_value(PersistedGameState::capture(game.runner.state().clone()))
                    .expect("the game is saved");
            store_legacy_payer(
                saved
                    .pointer_mut("/state/stack/0/kind/data/ability/unless_pay/payer")
                    .expect("the saved trigger has an unless payer"),
            );

            let runner = restore(&saved, &current);
            assert_eq!(stacked_payer(&runner), &TargetFilter::Controller);
            assert_asks_p0(UpkeepGame { runner, ..game }, pay);
        }
    }
}

#[test]
fn mogis_has_no_coverage_gaps() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let face = db
        .get_face_by_name(MOGIS)
        .expect("Mogis is in the card fixture");
    assert_eq!(face.triggers.len(), 1, "the upkeep trigger is parsed");
    let gaps = card_face_gaps(face);
    assert!(gaps.is_empty(), "Mogis has coverage gaps: {gaps:?}");
}

/// P0's declare blockers step: P1's Rotting Giant blocked P0's Grizzly Bears and
/// its trigger is alone on the stack.
struct GiantGame {
    runner: GameRunner,
    giant: ObjectId,
    /// One card in each player's graveyard, able to pay the trigger's cost.
    graveyard_cards: [ObjectId; 2],
    /// Return the Favor in P0's hand, castable with one mode.
    favor: ObjectId,
}

fn rotting_giant_blocks() -> Option<GiantGame> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P1, "Rotting Giant", Zone::Battlefield, db);
    let graveyard_cards =
        [P0, P1].map(|player| scenario.add_real_card(player, "Mana Leak", Zone::Graveyard, db));
    let favor = scenario.add_real_card(P0, "Return the Favor", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks P1");
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    runner
        .declare_blockers(&[(giant, attacker)])
        .expect("Rotting Giant blocks");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!((stack[0].source_id, stack[0].controller), (giant, P1));
    Some(GiantGame {
        runner,
        giant,
        graveyard_cards,
        favor,
    })
}

/// The player Rotting Giant's trigger asks to exile a card from their graveyard.
fn exile_prompt(runner: &GameRunner) -> PlayerId {
    let (player, cost) = unless_prompt(runner);
    assert!(
        matches!(
            cost,
            AbilityCost::Exile {
                zone: Some(Zone::Graveyard),
                ..
            }
        ),
        "got {cost:?}"
    );
    player
}

impl GiantGame {
    /// Declining sacrificed Rotting Giant and exiled nothing.
    fn assert_giant_sacrificed(&self) {
        let runner = &self.runner;
        assert_eq!(zone(runner, self.giant), Zone::Graveyard);
        assert!(runner.state().players[1].graveyard.contains(&self.giant));
        for card in self.graveyard_cards {
            assert_eq!(zone(runner, card), Zone::Graveyard);
        }
        assert!(runner.state().exile.is_empty(), "nothing is exiled");
        assert_settled(runner);
    }
}

/// A triggered ability on another player's turn: P1's Rotting Giant blocks during
/// P0's combat, and P1 is asked for a card from P1's graveyard.
#[test]
fn rotting_giant_blocking_asks_its_controller_not_the_attacking_player() {
    let Some(mut game) = rotting_giant_blocks() else {
        return;
    };
    game.runner.advance_until_stack_empty();
    assert_eq!(
        exile_prompt(&game.runner),
        P1,
        "\"you\" is Rotting Giant's controller"
    );
    assert_eq!(game.runner.state().phase, Phase::DeclareBlockers);

    answer_unless(&mut game.runner, false);
    game.runner.advance_until_stack_empty();
    game.assert_giant_sacrificed();
}

/// CR 707.10: P0 copies P1's trigger with Return the Favor, so the copy asks P0
/// and the original asks P1. CR 701.21a: P0 can't sacrifice a permanent P1
/// controls, so declining the copy's cost leaves Rotting Giant alone.
#[test]
fn a_copy_of_rotting_giants_trigger_asks_the_player_who_copied_it() {
    let Some(mut game) = rotting_giant_blocks() else {
        return;
    };
    let runner = &mut game.runner;
    let trigger = runner.state().stack[0].id;
    runner
        .cast(game.favor)
        .modes(&[0])
        .target_object(trigger)
        .commit();
    runner.pass_both_players();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the trigger has no targets to choose, got {:?}",
        runner.state().waiting_for
    );
    let controllers: Vec<_> = runner
        .state()
        .stack
        .iter()
        .map(|entry| {
            assert!(matches!(
                entry.kind,
                StackEntryKind::TriggeredAbility { .. }
            ));
            (entry.source_id, entry.controller)
        })
        .collect();
    assert_eq!(controllers, [(game.giant, P1), (game.giant, P0)]);

    runner.advance_until_stack_empty();
    assert_eq!(exile_prompt(runner), P0, "\"you\" is the copy's controller");
    answer_unless(runner, false);
    assert_eq!(zone(runner, game.giant), Zone::Battlefield);

    runner.advance_until_stack_empty();
    assert_eq!(exile_prompt(runner), P1, "the original still asks P1");
    answer_unless(runner, false);
    runner.advance_until_stack_empty();
    game.assert_giant_sacrificed();
}

/// CR 109.5 + CR 707.10: P1 copies the trigger of P0's Springjack Shepherd. The copy
/// counts the white mana symbols of P1's permanents (two Shepherds, {3}{W} each) and
/// the original those of P0's (one Shepherd).
#[test]
fn a_copy_of_springjack_shepherds_trigger_counts_the_permanents_of_the_player_who_copied_it() {
    const SHEPHERD: &str = "Springjack Shepherd";
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    for _ in 0..2 {
        scenario.add_real_card(P1, SHEPHERD, Zone::Battlefield, db);
    }
    let shepherd = scenario.add_real_card(P0, SHEPHERD, Zone::Hand, db);
    let favor = scenario.add_real_card(P1, "Return the Favor", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(shepherd).commit();
    runner.pass_both_players();
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!((stack[0].source_id, stack[0].controller), (shepherd, P0));
    let trigger = stack[0].id;

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .cast(favor)
        .modes(&[0])
        .target_object(trigger)
        .commit();
    runner.pass_both_players();
    let controllers: Vec<_> = runner
        .state()
        .stack
        .iter()
        .map(|entry| (entry.source_id, entry.controller))
        .collect();
    assert_eq!(controllers, [(shepherd, P0), (shepherd, P1)]);

    let goats = |runner: &GameRunner| {
        [P0, P1].map(|player| {
            runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.controller == player)
                .count()
        })
    };
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "the copy resolved");
    assert_eq!(goats(&runner), [0, 2]);
    runner.advance_until_stack_empty();
    assert_eq!(goats(&runner), [1, 2]);
    assert_settled(&runner);
}

/// CR 702.59a + CR 113.8: on P0's turn P0's Doom Blade destroys P1's Grizzly Bears
/// with Grim Harvest in P1's graveyard. P1 is asked, although P0 could pay too.
/// Paying returns Grim Harvest to P1's hand and declining exiles it.
#[test]
fn recover_on_the_opponents_turn_asks_the_player_with_the_card() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for pay in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..5 {
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let p1_lands = [(); 3].map(|()| scenario.add_basic_land(P1, ManaColor::Black));
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let harvest = scenario.add_real_card(P1, "Grim Harvest", Zone::Graveyard, db);
        let blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(blade).target_object(bears).commit();
        runner.advance_until_stack_empty();

        assert_eq!(runner.state().active_player, P0);
        assert_eq!(zone(&runner, bears), Zone::Graveyard);
        assert_eq!(zone(&runner, harvest), Zone::Graveyard);
        assert_eq!(
            unless_prompt(&runner),
            (
                P1,
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::Black],
                        generic: 2,
                    },
                }
            )
        );
        answer_unless(&mut runner, pay);
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(state.players[1].hand.contains(&harvest), pay);
        assert_eq!(state.exile.contains(&harvest), !pay);
        assert_eq!(
            zone(&runner, harvest),
            if pay { Zone::Hand } else { Zone::Exile }
        );
        assert_eq!(zone(&runner, bears), Zone::Graveyard);
        for land in p1_lands {
            assert_eq!(state.objects[&land].tapped, pay);
        }
        assert_settled(&runner);
    }
}

/// The same class, paid: on P0's turn P1's Faerie Impostor enters through Flash,
/// and P1 is asked for another creature P1 controls.
#[test]
fn faerie_impostor_entering_on_the_opponents_turn_asks_its_controller() {
    let Some(mut game) = flash_put(P1, "Faerie Impostor", ManaColor::Blue) else {
        return;
    };
    assert_eq!(unless_prompt(&game.runner).0, P1);
    answer_unless(&mut game.runner, true);
    game.runner.advance_until_stack_empty();

    let (player, cost) = unless_prompt(&game.runner);
    assert_eq!(player, P1, "\"you\" is Faerie Impostor's controller");
    assert!(
        matches!(cost, AbilityCost::ReturnToHand { .. }),
        "got {cost:?}"
    );
    answer_unless(&mut game.runner, true);
    let WaitingFor::UnlessBounceChoice {
        player, permanents, ..
    } = &game.runner.state().waiting_for
    else {
        panic!(
            "expected the creature to return, got {:?}",
            game.runner.state().waiting_for
        );
    };
    let [p0_bears, p1_bears] = game.bears;
    assert_eq!((*player, permanents.as_slice()), (P1, &[p1_bears][..]));
    game.runner
        .act(GameAction::SelectCards {
            cards: vec![p1_bears],
        })
        .expect("P1 returns its Bears");
    game.runner.advance_until_stack_empty();

    assert_eq!(zone(&game.runner, p1_bears), Zone::Hand);
    assert!(game.runner.state().players[1].hand.contains(&p1_bears));
    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    assert_eq!(zone(&game.runner, p0_bears), Zone::Battlefield);
    assert_settled(&game.runner);
}
