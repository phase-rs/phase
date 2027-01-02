//! CR 603.2 (#9179 A, #8124, #6921): the "during <window>" qualifier of a
//! event-trigger head is part of the trigger event. It gates the
//! trigger when the event happens and is never rechecked on resolution
//! (CR 603.4 rechecks only an intervening "if").
//!
//! Cards are built from their verbatim MTGJSON `AtomicCards` Oracle text and
//! driven through `GameScenario` / `GameRunner` (`apply()`), so every assertion
//! is a game-state delta, not a re-read of the parse.
//!
//! Base behavior that flips: the window was dropped (`condition: null`), so
//! Mongrel Pack made Dogs on a main-phase death, Vogar counted deaths on a
//! turn that was not its controller's, The Blue Spirit drew for main-phase
//! entries, Noctis attached outside combat, Foe-liage counted lands on an
//! opponent's turn and Jenova drew on an opponent's turn.
//!
//! "Not your turn" is staged by splitting control — the gated permanent is
//! controlled by P1 while P0 is the active player — so no test writes
//! `active_player` or `waiting_for` through `state_mut()`.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;
use serde_json::{json, Value};

const BROTHERHOOD_SCRIBE: &str = "Metalcraft — {T}: You get {E} (an energy counter). Activate only if you control three or more artifacts.\nWhenever you get one or more {E} during your turn, creatures you control get +1/+1 until end of turn.";
const THE_NINTH_DOCTOR: &str = "Haste\nInto the TARDIS — Whenever The Ninth Doctor becomes untapped during your untap step, you get an additional upkeep step after this step.";
const THE_WATCHER_IN_THE_WATER: &str = "The Watcher in the Water enters tapped with nine stun counters on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)\nWhenever you draw a card during an opponent's turn, create a 1/1 blue Tentacle creature token.\nWhenever a Tentacle you control dies, untap up to one target Kraken and put a stun counter on up to one target nonland permanent.";
const VAMPIRE_SCRIVENER: &str = "Flying\nWhenever you gain life during your turn, put a +1/+1 counter on this creature.\nWhenever you lose life during your turn, put a +1/+1 counter on this creature.";
const ZUKO: &str = "First strike\nFirebending X, where X is the number of experience counters you have. (Whenever this creature attacks, add X {R}. This mana lasts until end of combat.)\nWhenever you cast a spell during combat, you get an experience counter.";
const MURDER: &str = "Destroy target creature.";
const MONGREL_PACK: &str =
    "When this creature dies during combat, create four 1/1 green Dog creature tokens.";
const VOGAR: &str = "Menace\nWhenever another creature dies during your turn, put a +1/+1 counter on Vogar.\nWhen Vogar dies, draw a card for each +1/+1 counter on it.";
const BLUE_SPIRIT: &str = "You may cast the first creature spell you cast each turn as though it had flash.\nWhenever a nontoken creature you control enters during combat, draw a card.";
const NOCTIS: &str = "Whenever a creature you control enters during combat, you may attach target Equipment you control to target creature you control.\nWarp-Strike — {3}: Exile Noctis. Return it to the battlefield under its owner's control tapped and attacking at the beginning of that player's next declare attackers step. It can't be blocked that combat.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const FOE_LIAGE: &str =
    "Whenever a land enters during your turn, put a +1/+1 counter on this creature.";
const JENOVA: &str = "At the beginning of combat on your turn, put a number of +1/+1 counters equal to Jenova's power on up to one other target creature. That creature becomes a Mutant in addition to its other types.\nWhenever a Mutant you control dies during your turn, you draw cards equal to its power.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

const LIBRARY: [&str; 6] = ["Island", "Island", "Island", "Island", "Island", "Island"];

fn dogs_controlled_by(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|obj| obj.name == "Dog Token" && obj.controller == player)
        .count()
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|obj| obj.counters(Reader::Outside).get(&CounterType::Plus1Plus1))
        .copied()
        .unwrap_or(0)
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Move from precombat main to the declare-attackers step through the real
/// turn structure and declare `attacks` (CR 507 → CR 508.1).
fn declare_attackers(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.pass_both_players();
    runner
        .declare_attackers(attacks)
        .expect("the attack declaration is legal");
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
}

/// Pass priority until the stack holds exactly `names` (bounded).
fn pass_until_stack_is(runner: &mut GameRunner, names: &[&str]) {
    for _ in 0..10 {
        if runner.stack_names() == names {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    assert_eq!(runner.stack_names(), names);
}

// ---------------------------------------------------------------------------
// Mongrel Pack — "dies during combat"
// ---------------------------------------------------------------------------

/// R1: a main-phase death is outside the window — no Dogs.
#[test]
fn mongrel_pack_destroyed_in_main_phase_makes_no_dogs() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pack = scenario
        .add_creature_from_oracle(P0, "Mongrel Pack", 4, 1, MONGREL_PACK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    runner.cast(murder).target_object(pack).resolve();
    runner.advance_until_stack_empty();

    // Reach guard: the Pack really died (the trigger event happened).
    assert_eq!(zone_of(&runner, pack), Zone::Graveyard);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        dogs_controlled_by(&runner, P0),
        0,
        "CR 603.2: a main-phase death does not match 'dies during combat'"
    );
}

/// R2: a combat-damage death is inside the window — four Dogs.
#[test]
fn mongrel_pack_dying_to_combat_damage_makes_four_dogs() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pack = scenario
        .add_creature_from_oracle(P0, "Mongrel Pack", 4, 1, MONGREL_PACK)
        .id();
    let blocker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();

    declare_attackers(&mut runner, &[(pack, AttackTarget::Player(P1))]);
    runner.pass_both_players();
    runner
        .declare_blockers(&[(blocker, pack)])
        .expect("the block is legal");
    runner.combat_damage();
    runner.advance_until_stack_empty();

    assert_eq!(zone_of(&runner, pack), Zone::Graveyard);
    assert_eq!(dogs_controlled_by(&runner, P0), 4);
}

/// R3 (ruling 2011-06-01 / 2004-10-04): the gate is the phase, not the
/// cause — an instant that destroys the Pack during the declare attackers
/// step triggers it.
#[test]
fn mongrel_pack_destroyed_by_a_spell_during_combat_makes_four_dogs() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pack = scenario
        .add_creature_from_oracle(P0, "Mongrel Pack", 4, 1, MONGREL_PACK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    declare_attackers(&mut runner, &[(pack, AttackTarget::Player(P1))]);
    runner.cast(murder).target_object(pack).commit();
    pass_until_stack_is(&mut runner, &["Mongrel Pack"]);
    assert_eq!(zone_of(&runner, pack), Zone::Graveyard);

    runner.resolve_top();
    runner.advance_until_stack_empty();
    assert_eq!(dogs_controlled_by(&runner, P0), 4);
}

/// R4 (CR 603.2 + CR 603.4): the window is read at the event and never
/// rechecked — the stacked trigger carries no resolution condition, and it
/// still resolves when the game has left combat by the time it resolves.
///
/// SYNTHETIC: the phase write models CR 725.2f. Mandate of Peace is
/// implemented (`Effect::EndCombatPhase`), but it exiles every stack object
/// (CR 725.2b). Only a death during the 725.2 process itself would put a
/// "during combat" trigger on the stack in postcombat main, and no fixture
/// produces one, so the mutation is labelled synthetic. Green at base by
/// construction (base had no gate at all); it guards the design — a bare,
/// rechecked window condition fails it.
#[test]
fn mongrel_pack_trigger_is_not_rechecked_after_combat_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pack = scenario
        .add_creature_from_oracle(P0, "Mongrel Pack", 4, 1, MONGREL_PACK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    declare_attackers(&mut runner, &[(pack, AttackTarget::Player(P1))]);
    runner.cast(murder).target_object(pack).commit();
    pass_until_stack_is(&mut runner, &["Mongrel Pack"]);

    let entry = runner.state().stack.last().expect("the dies trigger");
    assert!(
        matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility {
                condition: None,
                ..
            }
        ),
        "CR 603.4: the event window must not become a resolution recheck: {:?}",
        entry.kind
    );

    // SYNTHETIC (CR 725.2f model, see doc comment).
    runner.state_mut().phase = Phase::PostCombatMain;
    runner.resolve_top();
    runner.advance_until_stack_empty();
    assert_eq!(
        dogs_controlled_by(&runner, P0),
        4,
        "a trigger that fired during combat resolves after combat"
    );
}

/// R5 (ruling 2004-10-04): the Pack need not be an attacker or blocker, and
/// "during combat" is not scoped to its controller's turn — P1's Pack dies to
/// P0's instant during P0's combat while a different creature attacks.
#[test]
fn mongrel_pack_outside_the_fight_on_another_players_combat_makes_dogs() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let pack = scenario
        .add_creature_from_oracle(P1, "Mongrel Pack", 4, 1, MONGREL_PACK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    declare_attackers(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    runner.cast(murder).target_object(pack).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(zone_of(&runner, pack), Zone::Graveyard);
    assert_eq!(dogs_controlled_by(&runner, P1), 4);
}

// ---------------------------------------------------------------------------
// Vogar, Necropolis Tyrant — "dies during your turn"
// ---------------------------------------------------------------------------

/// R6 (CR 102.1): "your turn" is relative to the trigger's controller. On
/// P0's turn a death counts for P0's Vogar but not for P1's Vogar.
#[test]
fn vogar_counts_deaths_only_on_its_controllers_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario
        .add_creature_from_oracle(P0, "Vogar, Necropolis Tyrant", 4, 4, VOGAR)
        .id();
    let theirs = scenario
        .add_creature_from_oracle(P1, "Vogar, Necropolis Tyrant", 4, 4, VOGAR)
        .id();
    let victim = scenario.add_vanilla(P1, 2, 2);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    runner.cast(murder).target_object(victim).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(zone_of(&runner, victim), Zone::Graveyard);
    assert_eq!(
        plus_one_counters(&runner, mine),
        1,
        "positive reach guard: the active player's Vogar counts the death"
    );
    assert_eq!(
        plus_one_counters(&runner, theirs),
        0,
        "CR 102.1: it is not P1's turn, so P1's Vogar does not count it"
    );
}

// ---------------------------------------------------------------------------
// The Blue Spirit — "enters during combat"
// ---------------------------------------------------------------------------

fn blue_spirit_draws_for_flash_creature(phase: Phase) -> usize {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario.add_creature_from_oracle(P0, "The Blue Spirit", 2, 4, BLUE_SPIRIT);
    let bear = scenario.add_creature_to_hand(P0, "Bear", 2, 2).flash().id();
    scenario.with_library_top(P0, &LIBRARY);
    let mut runner = scenario.build();

    let hand_before = hand_size(&runner, P0);
    runner.cast(bear).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, bear), Zone::Battlefield);
    // The Bear left the hand; anything above that is a draw.
    hand_size(&runner, P0) + 1 - hand_before
}

/// R7: a nontoken creature entering in the main phase draws nothing; the same
/// creature entering during combat draws one card.
#[test]
fn blue_spirit_draws_only_for_entries_during_combat() {
    assert_eq!(
        blue_spirit_draws_for_flash_creature(Phase::PreCombatMain),
        0,
        "CR 603.2: a main-phase entry does not match 'enters during combat'"
    );
    assert_eq!(
        blue_spirit_draws_for_flash_creature(Phase::BeginCombat),
        1,
        "positive reach guard: a combat entry draws"
    );
}

/// R7 sibling: tokens entering during combat do not draw (the existing
/// nontoken subject filter still composes with the window).
#[test]
fn blue_spirit_ignores_tokens_entering_during_combat() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::BeginCombat);
    scenario.add_creature_from_oracle(P0, "The Blue Spirit", 2, 4, BLUE_SPIRIT);
    let alarm = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    scenario.with_library_top(P0, &LIBRARY);
    let mut runner = scenario.build();

    let hand_before = hand_size(&runner, P0);
    runner.cast(alarm).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner
            .battlefield_names()
            .iter()
            .filter(|name| name.as_str() == "Soldier Token")
            .count(),
        2,
        "reach guard: the tokens entered during combat"
    );
    assert_eq!(
        hand_size(&runner, P0) + 1,
        hand_before,
        "no draw for tokens"
    );
}

// ---------------------------------------------------------------------------
// Noctis, Heir Apparent — "enters during combat"
// ---------------------------------------------------------------------------

/// Cast a flash creature in `phase` with Noctis and an unattached Equipment
/// on the battlefield, declaring the Equipment and `host` for the trigger's
/// targets and accepting the optional attach. Returns `(host, the object the
/// Equipment is attached to, final stack size)`.
fn noctis_attach_after_entry(phase: Phase) -> (ObjectId, Option<ObjectId>, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario.add_creature_from_oracle(P0, "Noctis, Heir Apparent", 2, 3, NOCTIS);
    let host = scenario.add_vanilla(P0, 2, 2);
    let equipment = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = scenario.add_creature_to_hand(P0, "Bear", 2, 2).flash().id();
    let mut runner = scenario.build();

    runner
        .cast(bear)
        .target_objects(&[equipment, host])
        .accept_optional()
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, bear), Zone::Battlefield);
    let attached = runner.state().objects[&equipment]
        .attached_to
        .as_ref()
        .and_then(|target| target.as_object());
    (host, attached, runner.state().stack.len())
}

/// R8: the optional attach happens for a combat entry and not for a
/// main-phase entry.
#[test]
fn noctis_attaches_only_for_entries_during_combat() {
    let (host, attached, stack_len) = noctis_attach_after_entry(Phase::BeginCombat);
    assert_eq!(
        attached,
        Some(host),
        "positive reach guard: a combat entry attaches the Equipment"
    );
    assert_eq!(stack_len, 0);

    let (_, attached, stack_len) = noctis_attach_after_entry(Phase::PreCombatMain);
    assert_eq!(
        attached, None,
        "CR 603.2: a main-phase entry does not trigger Noctis"
    );
    assert_eq!(stack_len, 0);
}

// ---------------------------------------------------------------------------
// Foe-liage — "a land enters during your turn"
// ---------------------------------------------------------------------------

/// R9 (CR 102.1): P0's land play on P0's turn grows P0's Foe-liage and not
/// P1's Foe-liage.
#[test]
fn foe_liage_counts_lands_only_on_its_controllers_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario
        .add_creature_from_oracle(P0, "Foe-liage", 3, 3, FOE_LIAGE)
        .id();
    let theirs = scenario
        .add_creature_from_oracle(P1, "Foe-liage", 3, 3, FOE_LIAGE)
        .id();
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("the land is playable");
    runner.advance_until_stack_empty();

    assert_eq!(zone_of(&runner, forest), Zone::Battlefield);
    assert_eq!(
        plus_one_counters(&runner, mine),
        1,
        "positive reach guard: the active player's Foe-liage grows"
    );
    assert_eq!(
        plus_one_counters(&runner, theirs),
        0,
        "CR 102.1: it is not P1's turn, so P1's Foe-liage does not grow"
    );
}

// ---------------------------------------------------------------------------
// Jenova, Ancient Calamity — "a Mutant you control dies during your turn"
// ---------------------------------------------------------------------------

/// R10 (CR 102.1): P1's Jenova does not draw for P1's Mutant dying on P0's
/// turn; P0's Jenova draws the dying Mutant's power on P0's turn.
#[test]
fn jenova_draws_only_for_mutants_dying_on_its_controllers_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Jenova, Ancient Calamity", 1, 5, JENOVA);
    scenario.add_creature_from_oracle(P1, "Jenova, Ancient Calamity", 1, 5, JENOVA);
    let my_mutant = scenario
        .add_creature(P0, "Mutant Brute", 3, 3)
        .with_subtypes(vec!["Mutant"])
        .id();
    let their_mutant = scenario
        .add_creature(P1, "Mutant Grunt", 2, 2)
        .with_subtypes(vec!["Mutant"])
        .id();
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    let mut runner = scenario.build();

    let p1_hand = hand_size(&runner, P1);
    runner.cast(first).target_object(their_mutant).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, their_mutant), Zone::Graveyard);
    assert_eq!(
        hand_size(&runner, P1),
        p1_hand,
        "CR 102.1: it is not P1's turn, so P1's Jenova draws nothing"
    );

    let p0_hand = hand_size(&runner, P0);
    runner.cast(second).target_object(my_mutant).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, my_mutant), Zone::Graveyard);
    assert_eq!(
        hand_size(&runner, P0) + 1,
        p0_hand + 3,
        "positive reach guard: P0's Jenova draws the Mutant's power (3)"
    );
    assert_eq!(hand_size(&runner, P1), p1_hand);
}

fn assert_clear(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.stack_names()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn resolve_window_stack(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert_clear(runner);
}

/// CR 603.2: a printed limit must leave the turn qualifier on the event.
#[test]
fn printed_window_tolls_of_war_sacrifices() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &LIBRARY);
    }
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let tolls = scenario.add_enchantment_to_hand_from_oracle(P0, "Tolls of War",
        "When this enchantment enters, create a Clue token. (It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")\nWhenever you sacrifice a permanent during your turn, create a 1/1 white Ally creature token. This ability triggers only once each turn.").id();
    let inspectors = [(); 2].map(|_| scenario.add_creature_to_hand_from_oracle(P0, "Thraben Inspector", 1, 2,
        "When this creature enters, investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")").id());
    let mut runner = scenario.build();
    for spell in [tolls, inspectors[0], inspectors[1]] {
        runner.cast(spell).resolve();
        resolve_window_stack(&mut runner);
    }
    let clues: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Clue Token")
        .collect();
    assert_eq!(clues.len(), 3);

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.act(GameAction::PassPriority).unwrap();
    for (i, clue) in clues.into_iter().enumerate() {
        if i == 1 {
            for _ in 0..32 {
                if runner.state().active_player == P0
                    && runner.state().phase == Phase::PreCombatMain
                {
                    break;
                }
                match runner.state().waiting_for {
                    WaitingFor::DeclareAttackers { .. } => {
                        runner.declare_attackers(&[]).unwrap();
                    }
                    WaitingFor::Priority { .. } => {
                        runner.act(GameAction::PassPriority).unwrap();
                    }
                    ref other => panic!("unexpected turn prompt: {other:?}"),
                }
            }
        }
        assert_eq!(runner.state().active_player, if i == 0 { P1 } else { P0 });
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        let before = hand_size(&runner, P0);
        runner
            .act(GameAction::ActivateAbility {
                source_id: clue,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("pay two and sacrifice the Clue");
        assert!(!runner.state().battlefield.contains(&clue));
        resolve_window_stack(&mut runner);
        assert_eq!(hand_size(&runner, P0), before + 1);
        let allies: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|obj| obj.name == "Ally Token")
            .collect();
        assert_eq!(allies.len(), usize::from(i != 0), "sacrifice {i}");
        for ally in allies {
            assert!(ally.is_token && ally.card_types.subtypes.iter().any(|s| s == "Ally"));
            assert_eq!(ally.controller, P0);
            assert_eq!(ally.color, [ManaColor::White]);
            assert_eq!(ally.power(Reader::Outside), Some(1));
            assert_eq!(ally.toughness(Reader::Outside), Some(1));
        }
    }
}

/// CR 702.122a + CR 603.2e: the tap happens while paying for crew.
#[test]
fn printed_window_interface_ace_crews() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End).with_library_top(P1, &LIBRARY);
    let ace = scenario.add_creature(P1, "Interface Ace", 0, 4)
        .as_artifact_creature().with_subtypes(vec!["Robot", "Pilot"])
        .from_oracle_text("This creature saddles Mounts and crews Vehicles using its toughness rather than its power.\nWhenever this creature becomes tapped during your turn, untap it. This ability triggers only once each turn.").id();
    let [car, other] = [(); 2].map(|_| scenario.add_creature(P1, "Getaway Car", 4, 3)
        .as_artifact().with_subtypes(vec!["Vehicle"])
        .from_oracle_text("Haste\nWhenever this Vehicle attacks or blocks, return up to one target creature that crewed it this turn to its owner's hand.\nCrew 1").id());
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).unwrap();
    for (active, vehicle_id, untaps) in [(P0, car, false), (P1, car, true), (P1, other, false)] {
        if active != runner.state().active_player {
            runner.advance_to_phase(Phase::PreCombatMain);
            assert_eq!(runner.state().phase, Phase::PreCombatMain);
        }
        assert_eq!(runner.state().active_player, active);
        assert!(!runner.state().objects[&ace].tapped);
        for creature_ids in [vec![], vec![ace]] {
            runner
                .act(GameAction::CrewVehicle {
                    vehicle_id,
                    creature_ids,
                })
                .unwrap();
        }
        assert!(runner.state().objects[&ace].tapped);
        assert!(engine::game::engine::crew_pending_on_stack(
            runner.state(),
            vehicle_id
        ));
        resolve_window_stack(&mut runner);
        assert_eq!(
            !runner.state().objects[&ace].tapped,
            untaps,
            "active {active:?}"
        );
    }
}

/// CR 603.2 + CR 603.4: only the opponent's cast qualifies and no window survives to resolution.
#[test]
fn printed_window_sprites_checks_opponents_turn_only_at_cast() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [(_, first), (sprites, second)] = [P0, P1].map(|player| {
        let source = scenario.add_creature_from_oracle(player, "Thoughtsteal Sprites", 2, 1,
            "Flying\nDouble team\nWhenever you cast a spell during an opponent's turn, draft a card from Thoughtsteal Sprites's spellbook, then discard a card. This ability triggers only once each turn.").id();
        let bolt = scenario.add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, "Lightning Bolt deals 3 damage to any target.").id();
        (source, bolt)
    });
    let mut runner = scenario.build();
    runner.cast(first).target_player(P1).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(second).target_player(P0).commit();
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        runner.stack_names(),
        ["Lightning Bolt", "Lightning Bolt", "Thoughtsteal Sprites"]
    );
    let trigger = runner.state().stack.last().unwrap();
    assert_eq!(trigger.source_id, sprites);
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility {
            condition: None,
            ..
        }
    ));
}

/// CR 603.2b + CR 603.4: only the tapped-state intervening if is rechecked.
#[test]
fn printed_window_cheerleader_rechecks_tapped_on_resolution() {
    use engine::types::ability::TriggerCondition;
    use engine::types::keywords::KeywordKind;

    for respond in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 28);
        scenario.at_phase(Phase::EndCombat);
        let [mine, theirs, untapped] = [P0, P1, P0].map(|player| scenario.add_creature_from_oracle(player, "Acrobatic Cheerleader", 2, 2,
            "Survival — At the beginning of your second main phase, if this creature is tapped, put a flying counter on it. This ability triggers only once.").id());
        let vitalize = scenario
            .add_spell_to_hand_from_oracle(P0, "Vitalize", true, "Untap all creatures you control.")
            .id();
        let mut runner = scenario.build();
        for id in [mine, theirs] {
            runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        }
        runner.advance_to_phase(Phase::PostCombatMain);
        assert_eq!(runner.state().phase, Phase::PostCombatMain);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.stack_names(), ["Acrobatic Cheerleader"]);
        let trigger = &runner.state().stack[0];
        assert_eq!(trigger.source_id, mine);
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility {
                condition: Some(TriggerCondition::SourceIsTapped),
                ..
            }
        ));
        if respond {
            runner.cast(vitalize).commit();
            pass_until_stack_is(&mut runner, &["Acrobatic Cheerleader"]);
            assert!(!runner.state().objects[&mine].tapped);
        }
        resolve_window_stack(&mut runner);
        for id in [mine, theirs, untapped] {
            let count = runner.state().objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Keyword(KeywordKind::Flying))
                .copied()
                .unwrap_or(0);
            assert_eq!(count, u32::from(id == mine && !respond));
        }
    }
}

fn window_scenario(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(phase)
        .with_library_top(P0, &LIBRARY)
        .with_library_top(P1, &LIBRARY);
    scenario
}

/// CR 603.2 + CR 603.4: The admitted trigger has no resolution check.
fn assert_window_trigger(runner: &GameRunner, source: ObjectId) -> &GameEvent {
    let entry = runner.state().stack.last().expect("window trigger");
    assert_eq!(entry.controller, runner.state().objects[&source].controller);
    let StackEntryKind::TriggeredAbility {
        source_id,
        condition: None,
        trigger_event: Some(event),
        ..
    } = &entry.kind
    else {
        panic!("expected an unconditional trigger over the event");
    };
    assert_eq!(*source_id, source);
    event
}

fn advance_empty_to(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..80 {
        if runner.state().active_player == player && runner.state().phase == phase {
            return;
        }
        assert!(
            runner.state().stack.is_empty(),
            "{:?}",
            runner.stack_names()
        );
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            ref other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).unwrap();
    }
    panic!("failed to reach {player:?} {phase:?}");
}

/// CR 506.1 + CR 603.2: Combat on either turn, only the controller's spells.
#[test]
fn zuko_window_on_both_players_combat_steps() {
    let mut scenario = window_scenario(Phase::PreCombatMain);
    let zuko = scenario
        .add_creature_from_oracle(P0, "Zuko, Firebending Master", 2, 2, ZUKO)
        .id();
    let spells = [P0, P0, P0, P1].map(|player| {
        scenario.add_basic_land(player, ManaColor::Red);
        crate::support::bolt(&mut scenario, player)
    });
    let mut runner = scenario.build();
    for (spell, active, phase, caster, fires, total) in [
        (spells[0], P0, Phase::PreCombatMain, P0, false, 0),
        (spells[1], P0, Phase::BeginCombat, P0, true, 1),
        (spells[2], P1, Phase::BeginCombat, P0, true, 2),
        (spells[3], P1, Phase::BeginCombat, P1, false, 2),
    ] {
        advance_empty_to(&mut runner, active, phase);
        if runner.state().priority_player != caster {
            runner.act(GameAction::PassPriority).unwrap();
        }
        runner.cast(spell).target_player(P1).commit();
        assert!(matches!(
            runner.state().stack[0].kind,
            StackEntryKind::Spell { .. }
        ));
        assert_eq!(
            runner.state().stack.len(),
            1 + usize::from(fires),
            "{active:?} {phase:?}"
        );
        if fires {
            assert!(
                matches!(assert_window_trigger(&runner, zuko), GameEvent::SpellCast { controller: P0, object_id, .. } if *object_id == spell)
            );
        }
        resolve_window_stack(&mut runner);
        assert_eq!(
            runner.state().players[0].player_counter(&PlayerCounterKind::Experience),
            total
        );
    }
}

/// CR 119.9 + CR 121.1 + CR 603.2: A single gain and draw in opposite windows.
#[test]
fn scrivener_and_watcher_windows_on_revitalize() {
    let mut scenario = window_scenario(Phase::End);
    let scrivener = scenario
        .add_creature_from_oracle(P1, "Vampire Scrivener", 2, 2, VAMPIRE_SCRIVENER)
        .id();
    let watcher = scenario
        .add_creature_from_oracle(
            P1,
            "The Watcher in the Water",
            9,
            9,
            THE_WATCHER_IN_THE_WATER,
        )
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::White);
    }
    let spells = [(); 2].map(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P1, "Revitalize", true, "You gain 3 life.\nDraw a card.")
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
            .id()
    });
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).unwrap();
    let tentacles = |runner: &GameRunner| {
        runner
            .state()
            .battlefield
            .iter()
            .filter(|id| {
                let obj = &runner.state().objects[*id];
                obj.controller == P1 && obj.name == "Tentacle Token"
            })
            .count()
    };
    for (spell, source, counters) in [(spells[0], watcher, 0), (spells[1], scrivener, 1)] {
        let life = runner.life(P1);
        let library = runner.state().players[1].library.len();
        runner.cast(spell).commit();
        runner.pass_both_players();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.life(P1), life + 3);
        assert_eq!(runner.state().players[1].library.len(), library - 1);
        let event = assert_window_trigger(&runner, source);
        if source == watcher {
            assert!(matches!(event, GameEvent::CardDrawn { player_id: P1, .. }));
        } else {
            assert!(matches!(
                event,
                GameEvent::LifeChanged {
                    player_id: P1,
                    amount: 3,
                    ..
                }
            ));
        }
        runner.resolve_top();
        assert_clear(&runner);
        assert_eq!(tentacles(&runner), 1);
        assert_eq!(plus_one_counters(&runner, scrivener), counters);
        if source == watcher {
            advance_empty_to(&mut runner, P1, Phase::PreCombatMain);
            assert_clear(&runner);
            assert_eq!(runner.state().players[1].library.len(), library - 2);
            assert_eq!(tentacles(&runner), 1);
        }
    }
}

/// CR 107.14 + CR 603.2 + CR 514.2: Only the on-turn energy gain pumps.
#[test]
fn brotherhood_scribe_window_on_energy_gain() {
    let mut scenario = window_scenario(Phase::End);
    let scribe = scenario
        .add_creature_from_oracle(P1, "Brotherhood Scribe", 1, 3, BROTHERHOOD_SCRIBE)
        .id();
    let thopters =
        [P1, P1, P1, P0].map(|player| crate::support::ornithopter(&mut scenario, player));
    let mut runner = scenario.build();
    let check_stats = |runner: &GameRunner, bonus: i32| {
        for (id, p, t) in [
            (scribe, 1, 3),
            (thopters[0], 0, 2),
            (thopters[1], 0, 2),
            (thopters[2], 0, 2),
            (thopters[3], 0, 2),
        ] {
            let obj = &runner.state().objects[&id];
            let pump = if id == thopters[3] { 0 } else { bonus };
            assert_eq!(
                (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
                (Some(p + pump), Some(t + pump))
            );
        }
    };
    runner.act(GameAction::PassPriority).unwrap();
    for (energy, bonus) in [(1, 0), (2, 1)] {
        assert!(!runner.state().objects[&scribe].tapped);
        runner
            .act(GameAction::ActivateAbility {
                source_id: scribe,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        assert!(runner.state().objects[&scribe].tapped);
        runner.pass_both_players();
        assert_eq!(runner.state().players[1].energy, energy);
        if bonus == 1 {
            assert_eq!(runner.state().stack.len(), 1);
            assert!(matches!(
                assert_window_trigger(&runner, scribe),
                GameEvent::EnergyChanged {
                    player: P1,
                    delta: 1
                }
            ));
            runner.resolve_top();
        }
        assert_clear(&runner);
        check_stats(&runner, bonus);
        if bonus == 0 {
            advance_empty_to(&mut runner, P1, Phase::PreCombatMain);
        }
    }
    advance_empty_to(&mut runner, P0, Phase::Upkeep);
    check_stats(&runner, 0);
}

/// CR 502.4 + CR 603.3 + CR 500.9: Resolve in upkeep and insert one more.
#[test]
fn ninth_doctor_window_holds_the_trigger_until_upkeep() {
    let mut scenario = window_scenario(Phase::PreCombatMain);
    let doctor = scenario
        .add_creature_from_oracle(P0, "The Ninth Doctor", 2, 4, THE_NINTH_DOCTOR)
        .id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let vitalize = scenario
        .add_spell_to_hand_from_oracle(P0, "Vitalize", true, "Untap all creatures you control.")
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&doctor).unwrap().tapped = true;
    runner.cast(vitalize).commit();
    runner.pass_both_players();
    assert!(!runner.state().objects[&doctor].tapped);
    assert_clear(&runner);
    assert!(runner.state().extra_phases.is_empty());
    declare_attackers(&mut runner, &[(doctor, AttackTarget::Player(P1))]);
    assert!(runner.state().objects[&doctor].tapped);
    advance_empty_to(&mut runner, P1, Phase::Upkeep);
    advance_empty_to(&mut runner, P0, Phase::Upkeep);
    assert!(!runner.state().objects[&doctor].tapped);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        matches!(assert_window_trigger(&runner, doctor), GameEvent::PermanentUntapped { object_id } if *object_id == doctor)
    );
    runner.resolve_top();
    assert_clear(&runner);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    runner.pass_both_players();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_clear(&runner);
    runner.pass_both_players();
    assert_eq!(runner.state().phase, Phase::Draw);
}

/// CR 113.6k + CR 603.2: the first gain counts even before the Knight dies.
#[test]
fn deathless_knight_returns_only_on_next_turns_first_life_gain() {
    let db = shared_card_db().unwrap();
    let mut s = window_scenario(Phase::PreCombatMain);
    for _ in 0..6 {
        s.add_basic_land(P0, ManaColor::White);
    }
    for _ in 0..3 {
        s.add_basic_land(P1, ManaColor::Black);
    }
    let knight = s.add_creature(P0, "Deathless Knight", 4, 2)
        .from_oracle_text_with_keywords(&["Haste"], "Haste\nWhen you gain life for the first time each turn, return this card from your graveyard to your hand.").id();
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db);
    let [first, later, next] = [(); 3].map(|_| s.add_real_card(P0, "Revitalize", Zone::Hand, db));
    let mut r = s.build();
    r.cast(first).commit();
    resolve_window_stack(&mut r);
    assert_eq!(r.life(P0), 23);
    assert_eq!(zone_of(&r, knight), Zone::Battlefield);
    r.act(GameAction::PassPriority).unwrap();
    r.cast(murder).target_object(knight).commit();
    resolve_window_stack(&mut r);
    assert_eq!(zone_of(&r, knight), Zone::Graveyard);
    r.cast(later).commit();
    resolve_window_stack(&mut r);
    assert_eq!(r.life(P0), 26);
    assert_eq!(zone_of(&r, knight), Zone::Graveyard);
    advance_empty_to(&mut r, P1, Phase::PreCombatMain);
    r.act(GameAction::PassPriority).unwrap();
    r.cast(next).commit();
    resolve_window_stack(&mut r);
    assert_eq!(r.life(P0), 29);
    assert_eq!(zone_of(&r, knight), Zone::Hand);
}

/// P0 gains life, copies P1's `add_original` card and saves. The copy's life trigger
/// is stored the way older releases wrote it, with `old_constraint` and no occurrence.
fn legacy_life_token_save(
    old_constraint: Value,
    add_original: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, [ObjectId; 3]) {
    let db = shared_card_db().unwrap();
    let mut s = window_scenario(Phase::PreCombatMain);
    for _ in 0..10 {
        s.add_basic_land(P0, ManaColor::White);
    }
    for _ in 0..4 {
        s.add_basic_land(P0, ManaColor::Blue);
    }
    let original = add_original(&mut s);
    let [first, spells @ ..] = [(); 4].map(|_| s.add_real_card(P0, "Revitalize", Zone::Hand, db));
    let rite = s.add_real_card(P0, "Rite of Replication", Zone::Hand, db);
    let mut r = s.build();
    r.cast(first).commit();
    resolve_window_stack(&mut r);
    assert_eq!(r.life(P0), 23);
    r.cast(rite)
        .target_object(original)
        .decline_optional()
        .commit();
    resolve_window_stack(&mut r);
    let tokens: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .filter_map(|id| {
            let obj = &r.state().objects[id];
            (obj.is_token && obj.controller == P0 && obj.name == r.state().objects[&original].name)
                .then_some(*id)
        })
        .collect();
    let [token] = tokens.as_slice() else {
        panic!("expected one copy, got {tokens:?}")
    };
    let mut save = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    let copy = &mut save["state"]["objects"][token.0.to_string()];
    let store_old = |triggers: &mut Value, definition: fn(&mut Value) -> &mut Value| {
        let mut life = triggers
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .map(definition)
            .filter(|def| def["mode"] == "LifeGained");
        let def = life.next().expect("stored life trigger");
        assert!(life.next().is_none());
        def.as_object_mut()
            .unwrap()
            .remove("zone_change_occurrence");
        def["constraint"] = old_constraint.clone();
    };
    store_old(&mut copy["base_trigger_definitions"], |def| def);
    store_old(&mut copy["trigger_definitions"], |entry| {
        &mut entry["definition"]
    });
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .unwrap()
        .into_game_state()
        .unwrap();
    (GameRunner::from_state(restored), spells)
}

/// CR 603.2: The copy missed the first gain of the turn.
#[test]
fn legacy_first_life_gain_healer_copy_waits_until_next_turn() {
    let (mut r, [later, next, _]) = legacy_life_token_save(json!({"type":"OncePerTurn"}), |s| {
        s.add_real_card(
            P1,
            "Attended Healer",
            Zone::Battlefield,
            shared_card_db().unwrap(),
        )
    });
    for (spell, life, cats) in [(later, 26, 0), (next, 29, 1)] {
        if spell == next {
            advance_empty_to(&mut r, P1, Phase::PreCombatMain);
            r.act(GameAction::PassPriority).unwrap();
        }
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
        assert_eq!(r.life(P0), life);
        assert_eq!(
            r.battlefield_names()
                .iter()
                .filter(|name| *name == "Cat Token")
                .count(),
            cats
        );
    }
}

/// CR 603.2 + CR 707.2: before v0.147.1 the copy's trigger was stored with no limit.
/// It waits for the first gain of its controller's next turn.
#[test]
fn legacy_first_life_gain_cat_collector_copy_waits_for_its_controllers_next_turn() {
    let (mut r, [later, opponents_turn, next]) = legacy_life_token_save(Value::Null, |s| {
        s.add_real_card(
            P1,
            "Cat Collector",
            Zone::Battlefield,
            shared_card_db().unwrap(),
        )
    });
    for (spell, turn, life, cats) in [
        (later, P0, 26, 0),
        (opponents_turn, P1, 29, 0),
        (next, P0, 32, 1),
    ] {
        advance_empty_to(&mut r, turn, Phase::PreCombatMain);
        if turn == P1 {
            r.act(GameAction::PassPriority).unwrap();
        }
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
        assert_eq!(r.life(P0), life);
        let names = r.battlefield_names();
        assert_eq!(
            names.iter().filter(|name| *name == "Cat Token").count(),
            cats
        );
    }
}

/// CR 603.2: The copy can still trigger once after an earlier gain.
#[test]
fn legacy_life_gain_bloombrute_copy_keeps_printed_limit() {
    let (mut r, [later, last, _]) = legacy_life_token_save(json!({"type":"OncePerTurn"}), |s| {
        s.add_creature_from_oracle(P1, "Bloombrute", 4, 4,
            "Whenever you gain life, draw a card. This ability triggers only once each turn.\n{4}{G}{W}: Target creature gains trample and lifelink until end of turn.").id()
    });
    for (spell, life, draws) in [(later, 26, 2), (last, 29, 1)] {
        let hand = hand_size(&r, P0);
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
        assert_eq!(r.life(P0), life);
        assert_eq!(hand_size(&r, P0), hand - 1 + draws);
    }
}

/// CR 603.2: A late source misses the first gain but can still use a printed limit.
#[test]
fn life_gain_before_entry_and_once_each_turn() {
    let mut s = window_scenario(Phase::PreCombatMain);
    s.with_library_top(P0, &["Island"; 8]);
    for _ in 0..8 {
        s.add_basic_land(P0, ManaColor::White);
        s.add_basic_land(P0, ManaColor::Green);
    }
    let db = shared_card_db().unwrap();
    let [first, later, last, next] =
        [(); 4].map(|_| s.add_real_card(P0, "Revitalize", Zone::Hand, db));
    let healer = s.add_real_card(P0, "Attended Healer", Zone::Hand, db);
    let brute = s.add_creature_to_hand_from_oracle(P0, "Bloombrute", 4, 4,
        "Whenever you gain life, draw a card. This ability triggers only once each turn.\n{4}{G}{W}: Target creature gains trample and lifelink until end of turn.")
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}{W}")).id();
    let mut r = s.build();
    for spell in [first, healer, brute] {
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
    }
    assert_eq!(r.life(P0), 23);
    for (spell, draws, cats) in [(later, 2, 0), (last, 1, 0), (next, 2, 1)] {
        if spell == next {
            advance_empty_to(&mut r, P1, Phase::PreCombatMain);
            advance_empty_to(&mut r, P0, Phase::PreCombatMain);
        }
        let hand = hand_size(&r, P0);
        let life = r.life(P0);
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
        assert_eq!(r.life(P0), life + 3);
        assert_eq!(hand_size(&r, P0), hand - 1 + draws);
        assert_eq!(
            r.battlefield_names()
                .iter()
                .filter(|n| *n == "Cat Token")
                .count(),
            cats
        );
    }
}

/// CR 603.2: A level gained after the first gain waits for the next turn.
#[test]
fn life_gain_before_gourmands_talent_reaches_level_two() {
    let db = shared_card_db().unwrap();
    let mut s = window_scenario(Phase::PreCombatMain);
    for _ in 0..4 {
        s.add_basic_land(P0, ManaColor::White);
        s.add_basic_land(P0, ManaColor::Green);
    }
    let talent = s.add_real_card(P0, "Gourmand's Talent", Zone::Battlefield, db);
    let [first, later, next] = [(); 3].map(|_| s.add_real_card(P0, "Revitalize", Zone::Hand, db));
    let mut r = s.build();
    r.cast(first).commit();
    resolve_window_stack(&mut r);
    r.activate(talent, 0).resolve();
    assert_eq!(r.state().objects[&talent].class_level, Some(2));
    for (spell, life, raccoons) in [(later, 26, 0), (next, 29, 1)] {
        if spell == next {
            advance_empty_to(&mut r, P1, Phase::PreCombatMain);
            advance_empty_to(&mut r, P0, Phase::PreCombatMain);
        }
        r.cast(spell).commit();
        resolve_window_stack(&mut r);
        assert_eq!(r.life(P0), life);
        let names = r.battlefield_names();
        assert_eq!(
            names.iter().filter(|n| *n == "Raccoon Token").count(),
            raccoons
        );
    }
}

/// CR 603.2: A loss before entry counts on the losing player’s turn.
#[test]
fn life_loss_valgavoth_late_entry_and_triggering_player_window() {
    let db = shared_card_db().unwrap();
    let owner = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let [a, b] = [P0, P1].map(|player| {
        s.with_library_top(player, &LIBRARY);
        for _ in 0..3 {
            s.add_basic_land(player, ManaColor::Black);
        }
        s.add_real_card(player, "Greed", Zone::Battlefield, db)
    });
    s.with_library_top(owner, &LIBRARY);
    s.add_basic_land(owner, ManaColor::Red);
    for _ in 0..3 {
        s.add_basic_land(owner, ManaColor::Black);
    }
    s.add_real_card(owner, "Vedalken Orrery", Zone::Battlefield, db);
    let demon = s.add_creature_to_hand_from_oracle(owner, "Valgavoth, Harrower of Souls", 4, 4,
        "Flying\nWard—Pay 2 life.\nWhenever an opponent loses life for the first time during each of their turns, put a +1/+1 counter on Valgavoth and draw a card.")
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{R}")).id();
    let mut r = s.build();
    for (turn, payer, greed, fires) in [
        (P0, P0, a, false),
        (P0, P0, a, false),
        (P1, P0, a, false),
        (P1, P1, b, true),
    ] {
        advance_empty_to(&mut r, turn, Phase::PreCombatMain);
        for _ in 0..2 {
            if r.state().priority_player == payer {
                break;
            }
            r.act(GameAction::PassPriority).unwrap();
        }
        let life = r.life(payer);
        let hand = hand_size(&r, payer);
        let before = hand_size(&r, owner);
        r.act(GameAction::ActivateAbility {
            source_id: greed,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert_eq!(r.life(payer), life - 2);
        assert_eq!(r.state().stack.len(), 1 + usize::from(fires));
        if fires {
            assert!(matches!(
                assert_window_trigger(&r, demon),
                GameEvent::LifeChanged {
                    player_id: P1,
                    amount: -2,
                    ..
                }
            ));
        }
        resolve_window_stack(&mut r);
        assert_eq!(hand_size(&r, payer), hand + 1);
        assert_eq!(hand_size(&r, owner), before + usize::from(fires));
        assert_eq!(plus_one_counters(&r, demon), u32::from(fires));
        if zone_of(&r, demon) == Zone::Hand {
            for _ in 0..2 {
                r.act(GameAction::PassPriority).unwrap();
            }
            r.cast(demon).commit();
            resolve_window_stack(&mut r);
            assert_eq!(zone_of(&r, demon), Zone::Battlefield);
        }
    }
}
