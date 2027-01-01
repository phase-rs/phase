//! CR 500.8 + CR 500.10a: an added combat phase follows the phase its text
//! names ("after this phase" is the phase the effect resolves in), and only an
//! effect that says a player gets the phase ("you get") is limited to that
//! player's turn. "There is / are" names no player, so the phase is added to
//! the turn in progress.
//!
//! Oracle text and rulings verified on Scryfall (Moraug, Fury of Akoum;
//! All-Out Assault; Take the Bait; Full Throttle).
//!
//! phase-rs/phase#12742: "if it's your combat phase" (Great Train Heist) and
//! "if it's a main phase" (Sokenzan, Valor's Reach) gate the added phase.

use crate::support::{assert_damage_dealt, shared_card_db};
use engine::database::synthesis::synthesize_planechase;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::planechase::{restamp_planar_objects_to_controller, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::player_has_hexproof;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, ExtraPhase, GameRng, GameState, WaitingFor};
use engine::types::identifiers::{ExtraPhaseId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::{Phase, PhaseGroup, TurnSegment};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MORAUG: &str = "Each creature you control gets +1/+0 for each time it has attacked this turn.
Landfall — Whenever a land you control enters, if it's your main phase, there's an additional combat phase after this phase. At the beginning of that combat, untap all creatures you control.";

const ALL_OUT_ASSAULT: &str = "Creatures you control get +1/+1 and have deathtouch.
When this enchantment enters, if it's your main phase, there is an additional combat phase after this phase followed by an additional main phase. When you next attack this turn, untap each creature you control.";

const TAKE_THE_BAIT: &str = "Cast this spell only during combat on an opponent's turn.
Prevent all combat damage that would be dealt to you and planeswalkers you control this turn. Untap all attacking creatures and goad them. After this phase, there is an additional combat phase.";

const FULL_THROTTLE: &str = "After this main phase, there are two additional combat phases.
At the beginning of each combat this turn, untap all creatures that attacked this turn.";

/// An unrestricted added `segment`, taken after the step `anchor` ends.
fn added(anchor: Phase, segment: TurnSegment) -> ExtraPhase {
    ExtraPhase {
        anchor,
        segment,
        attacker_restriction: None,
        attacker_restriction_source: None,
        id: ExtraPhaseId::default(),
    }
}

/// The scheduled entries with their minted `id` cleared: these tests assert
/// anchors and phases, not identities.
fn scheduled(state: &GameState) -> Vec<ExtraPhase> {
    state
        .extra_phases
        .iter()
        .map(|entry| ExtraPhase {
            id: ExtraPhaseId::default(),
            ..entry.clone()
        })
        .collect()
}

/// Passes through the turn until `done` holds, answering each declaration
/// with `attackers` (each attacking P1; empty = no attack) and no blockers.
/// Returns every step entered on the way, in order.
fn drive_until(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    done: impl Fn(&GameRunner) -> bool,
) -> Vec<Phase> {
    let mut entered = Vec::new();
    for _ in 0..300 {
        if done(runner) {
            return entered;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: attackers
                    .iter()
                    .map(|id| (*id, AttackTarget::Player(P1)))
                    .collect(),
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        let result = runner.act(action).expect("the turn advances");
        entered.extend(result.events.iter().filter_map(|event| match event {
            GameEvent::PhaseChanged { phase } => Some(*phase),
            _ => None,
        }));
    }
    panic!("the stop condition was never reached; entered {entered:?}");
}

/// The steps that begin a combat phase, a postcombat main phase or the ending
/// phase, in the order entered.
fn milestones(entered: &[Phase]) -> Vec<Phase> {
    entered
        .iter()
        .copied()
        .filter(|phase| {
            matches!(
                phase,
                Phase::BeginCombat | Phase::PostCombatMain | Phase::End
            )
        })
        .collect()
}

fn resolved_additional_phase(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::AdditionalPhase,
                ..
            }
        )
    })
}

/// Plays `land` from P0's hand and resolves Moraug's landfall trigger.
fn play_land_and_resolve(runner: &mut GameRunner, land: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&land].card_id;
    let mut events = runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land is playable")
        .events;
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("the trigger resolves")
                .events,
        );
    }
    assert!(
        runner.state().stack.is_empty(),
        "the landfall trigger resolved"
    );
    events
}

/// CR 500.8: Moraug's landfall resolving in the postcombat main phase adds a
/// combat phase after that main phase. Ruling: "if the landfall ability
/// resolves twice during your postcombat main phase, you'll get two
/// consecutive additional combat phases after your main phase … followed by
/// your ending phase."
#[test]
fn moraug_landfall_in_the_postcombat_main_phase_adds_a_combat_after_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Moraug, Fury of Akoum", 6, 6, MORAUG);
    let land = scenario.add_land_to_hand(P0, "Wastes").id();
    let mut runner = scenario.build();

    drive_until(&mut runner, &[], |r| {
        r.state().phase == Phase::PostCombatMain && r.state().stack.is_empty()
    });
    let events = play_land_and_resolve(&mut runner, land);
    assert!(
        resolved_additional_phase(&events),
        "the landfall trigger resolved its additional phase"
    );

    assert_eq!(
        scheduled(runner.state()),
        vec![added(
            Phase::PostCombatMain,
            TurnSegment::Phase(PhaseGroup::Combat)
        )],
        "the added combat follows the postcombat main phase the trigger resolved in"
    );
    let entered = drive_until(&mut runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![Phase::BeginCombat, Phase::End],
        "the added combat, then the ending phase; entered {entered:?}"
    );
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        2
    );
    assert!(runner.state().extra_phases.is_empty());
    assert!(runner.state().extra_phase_resume.is_empty());
}

/// CR 500.8: resolving in the precombat main phase, Moraug's landfall adds a
/// combat phase directly after that main phase, before the regular combat.
/// Ruling: "If the landfall ability resolves during your precombat main
/// phase, the additional combat phase will happen before your regular combat
/// phase."
#[test]
fn moraug_landfall_in_the_precombat_main_phase_adds_a_combat_before_the_regular_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Moraug, Fury of Akoum", 6, 6, MORAUG);
    let land = scenario.add_land_to_hand(P0, "Wastes").id();
    let mut runner = scenario.build();

    let events = play_land_and_resolve(&mut runner, land);
    assert!(
        resolved_additional_phase(&events),
        "the landfall trigger resolved its additional phase"
    );
    assert_eq!(
        scheduled(runner.state()),
        vec![added(
            Phase::PreCombatMain,
            TurnSegment::Phase(PhaseGroup::Combat)
        )],
        "the added combat follows the precombat main phase, so it comes first"
    );

    let entered = drive_until(&mut runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![
            Phase::BeginCombat,
            Phase::BeginCombat,
            Phase::PostCombatMain,
            Phase::End
        ],
        "the added combat, the regular combat, then the postcombat main phase; \
         entered {entered:?}"
    );
    assert!(runner.state().extra_phases.is_empty());
    assert!(runner.state().extra_phase_resume.is_empty());
}

/// CR 500.8: All-Out Assault's "after this phase followed by an additional
/// main phase" in the precombat main phase adds its combat and main phase
/// after that main phase, so they come before the regular combat.
#[test]
fn all_out_assault_in_the_precombat_main_phase_adds_its_phases_after_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let assault = scenario
        .add_spell_to_hand_from_oracle(P0, "All-Out Assault", false, ALL_OUT_ASSAULT)
        .as_enchantment()
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(assault).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        scheduled(runner.state()),
        vec![
            added(
                Phase::PreCombatMain,
                TurnSegment::Phase(PhaseGroup::PostcombatMain)
            ),
            added(Phase::PreCombatMain, TurnSegment::Phase(PhaseGroup::Combat)),
        ],
        "both added phases follow the precombat main phase"
    );

    let entered = drive_until(&mut runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![
            Phase::BeginCombat,
            Phase::PostCombatMain,
            Phase::BeginCombat,
            Phase::PostCombatMain,
            Phase::End,
        ],
        "the added combat and main phase, then the regular combat and \
         postcombat main phase; entered {entered:?}"
    );
    assert!(runner.state().extra_phases.is_empty());
    assert!(runner.state().extra_phase_resume.is_empty());
}

/// CR 500.10a: Take the Bait says "there is", not "you get", so the combat is
/// added to the turn in progress: the opponent whose turn it is gets it.
/// Ruling: "Take the Bait doesn't give the opponent whose turn it is an
/// additional main phase. They will move directly from the end of combat step
/// of one combat phase to the beginning of combat step of the next one."
#[test]
fn take_the_bait_on_an_opponents_turn_adds_a_combat_to_that_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let bait = scenario
        .add_spell_to_hand_from_oracle(P1, "Take the Bait", true, TAKE_THE_BAIT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    drive_until(&mut runner, &[attacker], |r| {
        r.state().phase == Phase::DeclareBlockers
            && matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 has priority in P0's declare blockers step"
    );

    let outcome = runner.cast(bait).resolve();
    // Reach guards: the spell resolved through its untap and goad clauses to
    // its additional-phase clause.
    assert!(
        !runner.state().objects[&attacker].tapped,
        "Take the Bait untapped the attacker"
    );
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Goad,
                ..
            }
        )),
        "the goad clause resolved"
    );
    assert!(
        resolved_additional_phase(outcome.events()),
        "the additional-phase clause resolved"
    );

    assert_eq!(
        scheduled(runner.state()),
        vec![added(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat)
        )],
        "the combat is added to P0's turn, after this combat phase"
    );
    let entered = drive_until(&mut runner, &[attacker], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![Phase::BeginCombat, Phase::PostCombatMain, Phase::End],
        "P0 moves from end of combat to the added combat, with no main phase \
         between; entered {entered:?}"
    );
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        2
    );
}

/// CR 500.10a: Full Throttle says "there are", so cast (with flash) in an
/// opponent's precombat main phase it adds two combats to that opponent's
/// turn. Ruling: "If you cast it during an opponent's main phase, there are
/// two additional combat phases, but that opponent gets to attack during those
/// combat phases, not you."
#[test]
fn full_throttle_in_an_opponents_main_phase_adds_two_combats_to_that_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let throttle = scenario
        .add_spell_to_hand_from_oracle(P1, "Full Throttle", false, FULL_THROTTLE)
        .with_mana_cost(ManaCost::generic(0))
        .with_keyword(Keyword::Flash)
        .id();
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 has priority in P0's precombat main phase"
    );
    let outcome = runner.cast(throttle).resolve();
    assert!(
        resolved_additional_phase(outcome.events()),
        "the additional-phase effect resolved"
    );
    runner.advance_until_stack_empty();

    assert_eq!(
        scheduled(runner.state()),
        vec![added(Phase::PreCombatMain, TurnSegment::Phase(PhaseGroup::Combat)); 2],
        "two combats are added to P0's turn, after this main phase"
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let entered = drive_until(&mut runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![
            Phase::BeginCombat,
            Phase::BeginCombat,
            Phase::BeginCombat,
            Phase::PostCombatMain,
            Phase::End,
        ],
        "two added combats, then P0's regular combat; entered {entered:?}"
    );
    assert_eq!(runner.state().active_player, P0);
}

const GREAT_TRAIN_HEIST: &str = "Spree (Choose one or more additional costs.)
+ {2}{R} — Untap all creatures you control. If it's your combat phase, there is an additional combat phase after this phase.
+ {2} — Creatures you control get +1/+0 and gain first strike until end of turn.
+ {R} — Choose target opponent. Whenever a creature you control deals combat damage to that player this turn, create a tapped Treasure token.";

const SOKENZAN: &str = "All creatures get +1/+1 and have haste.
Whenever chaos ensues, untap all creatures that attacked this turn. If it's a main phase, there is an additional combat phase after this phase, followed by an additional main phase.";

const VALORS_REACH: &str = "Whenever your team attacks with exactly two creatures, those creatures gain double strike until end of turn.
Whenever chaos ensues, untap up to two target creatures your team controls. If it's a main phase, there is an additional combat phase after this phase, followed by an additional main phase.";

const PATH_OF_THE_ENIGMA: &str = "Target player draws four cards.
Will of the Planeswalkers — Starting with you, each player votes for planeswalk or chaos. If planeswalk gets more votes, planeswalk. If chaos gets more votes or the vote is tied, chaos ensues.";

const LEYLINE_OF_ANTICIPATION: &str =
    "If this card is in your opening hand, you may begin the game with it on the battlefield.
You may cast spells as though they had flash.";

const P2: PlayerId = PlayerId(2);

fn tap(runner: &mut GameRunner, object: ObjectId) {
    runner.state_mut().objects.get_mut(&object).unwrap().tapped = true;
}

fn is_tapped(runner: &GameRunner, object: ObjectId) -> bool {
    runner.state().objects[&object].tapped
}

/// Whether `player` holds priority in `phase` with an empty stack.
fn has_priority_in(runner: &GameRunner, phase: Phase, player: PlayerId) -> bool {
    runner.state().phase == phase
        && runner.state().stack.is_empty()
        && matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: holder } if holder == player
        )
}

fn add_heist(scenario: &mut GameScenario, player: PlayerId) -> (ObjectId, [ObjectId; 4]) {
    let heist = scenario
        .add_spell_to_hand_from_oracle(player, "Great Train Heist", true, GREAT_TRAIN_HEIST)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mountains = std::array::from_fn(|_| scenario.add_basic_land(player, ManaColor::Red));
    (heist, mountains)
}

struct HeistBoard {
    runner: GameRunner,
    attacker: ObjectId,
    witness: ObjectId,
    heist: ObjectId,
    mountains: [ObjectId; 4],
}

/// P0's precombat main phase of a three-player game: P0 has an attacker, and
/// `caster` holds Great Train Heist, four Mountains and a tapped creature.
fn heist_board(caster: PlayerId) -> HeistBoard {
    let mut scenario = GameScenario::new_n_player(3, 12742);
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let witness = scenario.add_creature(caster, "Tapped Witness", 1, 1).id();
    let (heist, mountains) = add_heist(&mut scenario, caster);
    let mut runner = scenario.build();
    tap(&mut runner, witness);
    HeistBoard {
        runner,
        attacker,
        witness,
        heist,
        mountains,
    }
}

/// Casts the first mode and checks that it was paid for and that its untap
/// resolved.
fn cast_heist_and_resolve(board: &mut HeistBoard) {
    board.runner.cast(board.heist).modes(&[0]).resolve();
    assert!(board.runner.state().stack.is_empty(), "the Heist resolved");
    assert!(board
        .mountains
        .iter()
        .all(|land| is_tapped(&board.runner, *land)));
    assert!(
        !is_tapped(&board.runner, board.witness),
        "the Heist untapped its controller's creature"
    );
}

fn heist_combat(mountains: usize) -> (GameScenario, ObjectId, ObjectId) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new_n_player(3, 477);
    scenario.at_phase(Phase::BeginCombat);
    let heist = scenario.add_real_card(P0, "Great Train Heist", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    for _ in 0..mountains {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    (scenario, heist, bears)
}

fn resolve_treasure_mode(scenario: GameScenario, heist: ObjectId) -> GameRunner {
    let mut runner = scenario.build();
    runner.cast(heist).modes(&[2]).target_player(P1).resolve();
    assert!(has_priority_in(&runner, Phase::BeginCombat, P0));
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner
}

fn assert_treasures(runner: &GameRunner, count: usize) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let treasures: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|obj| obj.name == "Treasure Token")
        .collect();
    assert_eq!(treasures.len(), count);
    assert!(treasures
        .iter()
        .all(|obj| obj.is_token && obj.controller == P0 && obj.tapped));
}

fn unblocked_damage(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    defender: PlayerId,
    damage: i32,
) {
    let before = runner.life(defender);
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(defender)))
        .collect();
    runner.declare_attackers(&attacks).unwrap();
    drive_until(runner, &[], |r| {
        has_priority_in(r, Phase::DeclareBlockers, P0)
    });
    runner.combat_damage();
    assert!(has_priority_in(runner, Phase::EndCombat, P0));
    assert_eq!(runner.life(defender), before - damage);
}

/// CR 603.2c: simultaneous hits on the chosen player trigger separately.
#[test]
fn great_train_heist_counts_each_creature_hitting_the_chosen_opponent() {
    let (mut scenario, heist, bears) = heist_combat(2);
    let giant = scenario.add_real_card(
        P0,
        "Hill Giant",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut runner = resolve_treasure_mode(scenario, heist);
    unblocked_damage(&mut runner, &[bears, giant], P1, 5);
    assert_treasures(&runner, 2);
}

#[test]
fn great_train_heist_ignores_noncombat_damage_and_the_other_opponent() {
    let (mut scenario, heist, bears) = heist_combat(2);
    let pinger = scenario.add_real_card(
        P0,
        "Prodigal Pyromancer",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut runner = resolve_treasure_mode(scenario, heist);
    let ping = runner.activate(pinger, 0).target_player(P1).resolve();
    assert_damage_dealt(ping.events(), pinger, TargetRef::Player(P1), 1, false);
    assert_treasures(&runner, 0);
    unblocked_damage(&mut runner, &[bears], P2, 2);
    assert_treasures(&runner, 0);
}

#[test]
fn great_train_heist_ignores_damage_to_the_chosen_opponents_blocker() {
    let (mut scenario, heist, bears) = heist_combat(2);
    let giant = scenario.add_real_card(
        P1,
        "Hill Giant",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut runner = resolve_treasure_mode(scenario, heist);
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .unwrap();
    drive_until(&mut runner, &[], |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        )
    });
    runner.declare_blockers(&[(giant, bears)]).unwrap();
    let combat = runner.combat_damage();
    assert_damage_dealt(combat.events(), bears, TargetRef::Object(giant), 2, true);
    assert!(has_priority_in(&runner, Phase::EndCombat, P0));
    assert_treasures(&runner, 0);
}

/// CR 603.7b: the watch lasts through the extra combat and expires this turn.
#[test]
fn great_train_heist_watches_both_combats_but_not_the_next_turn() {
    let (mut scenario, heist, bears) = heist_combat(5);
    for player in [P0, P1, P2] {
        scenario.add_real_card(
            player,
            "Grizzly Bears",
            Zone::Library,
            shared_card_db().unwrap(),
        );
    }
    let mut runner = scenario.build();
    drive_until(&mut runner, &[bears], |r| {
        has_priority_in(r, Phase::DeclareBlockers, P0)
    });
    assert!(is_tapped(&runner, bears));
    runner
        .cast(heist)
        .modes(&[0, 2])
        .target_player(P1)
        .resolve();
    assert!(has_priority_in(&runner, Phase::DeclareBlockers, P0));
    assert!(!is_tapped(&runner, bears));
    let turn = runner.state().turn_number;
    runner.combat_damage().assert_life_delta(P1, -2);
    assert_treasures(&runner, 1);
    drive_until(&mut runner, &[], |r| {
        has_priority_in(r, Phase::BeginCombat, P0)
    });
    assert_eq!(runner.state().turn_number, turn);
    unblocked_damage(&mut runner, &[bears], P1, 2);
    assert_treasures(&runner, 2);

    drive_until(&mut runner, &[], |r| r.state().turn_number > turn);
    assert!(runner.state().delayed_triggers.is_empty());
    drive_until(&mut runner, &[], |r| {
        r.state().active_player == P0 && has_priority_in(r, Phase::BeginCombat, P0)
    });
    unblocked_damage(&mut runner, &[bears], P1, 2);
    assert_eq!(
        runner
            .battlefield_names()
            .iter()
            .filter(|name| *name == "Treasure Token")
            .count(),
        2
    );
}

/// CR 608.2c + CR 700.2c: one target, with modes in printed order.
#[test]
fn great_train_heist_all_modes_keep_the_opponent_bound() {
    let (mut scenario, heist, bears) = heist_combat(7);
    let giant = scenario.add_real_card(
        P0,
        "Hill Giant",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut runner = scenario.build();
    tap(&mut runner, bears);
    let cast = runner
        .cast(heist)
        .modes(&[2, 1, 0])
        .target_player(P2)
        .commit();
    let root = cast.state().stack.back().unwrap().ability().unwrap();
    assert_eq!(declared_targets_in_chain(root), [TargetRef::Player(P2)]);
    let instructions: Vec<_> =
        std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
            .map(|node| EffectKind::from(&node.effect))
            .collect();
    assert_eq!(
        instructions,
        [
            EffectKind::UntapAll,
            EffectKind::AdditionalPhase,
            EffectKind::GenericEffect,
            EffectKind::TargetOnly,
            EffectKind::CreateDelayedTrigger
        ]
    );
    cast.resolve();
    assert!(has_priority_in(&runner, Phase::BeginCombat, P0));
    assert!(!is_tapped(&runner, bears));
    assert_eq!(runner.state().extra_phases.len(), 1);
    assert!(runner.state().objects[&bears].has_keyword(&Keyword::FirstStrike));
    // The Bears hit the chosen opponent and the Giant hits the other one.
    let (chosen, other) = (runner.life(P2), runner.life(P1));
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P2)),
            (giant, AttackTarget::Player(P1)),
        ])
        .unwrap();
    drive_until(&mut runner, &[], |r| {
        has_priority_in(r, Phase::DeclareBlockers, P0)
    });
    runner.combat_damage();
    assert!(has_priority_in(&runner, Phase::EndCombat, P0));
    assert_eq!(runner.life(P2), chosen - 3);
    assert_eq!(runner.life(P1), other - 4);
    assert_treasures(&runner, 1);
}

/// CR 702.11c + CR 608.2b: hexproof makes the sole target illegal.
#[test]
fn great_train_heist_illegal_opponent_stops_every_mode() {
    let (mut scenario, heist, bears) = heist_combat(7);
    let db = shared_card_db().unwrap();
    let witness = scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let calm = scenario.add_real_card(P1, "Blossoming Calm", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::White);
    let mut runner = scenario.build();
    tap(&mut runner, witness);
    runner
        .cast(heist)
        .modes(&[0, 1, 2])
        .target_player(P1)
        .commit();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    runner.cast(calm).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert!(player_has_hexproof(runner.state(), P1));
    runner.resolve_top();
    assert!(has_priority_in(&runner, Phase::BeginCombat, P0));
    assert_eq!(runner.state().objects[&heist].zone, Zone::Graveyard);
    assert!(is_tapped(&runner, witness));
    assert!(runner.state().extra_phases.is_empty());
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(2)
    );
    assert!(!runner.state().objects[&bears].has_keyword(&Keyword::FirstStrike));
    unblocked_damage(&mut runner, &[bears], P1, 2);
    assert_treasures(&runner, 0);
}

/// CR 500.8 + CR 506.1: in every step of its controller's combat phase, Great
/// Train Heist adds a combat phase after that phase. Ruling: "you will move
/// directly from the end of combat step of one combat phase to the beginning of
/// combat step of the next one."
#[test]
fn great_train_heist_adds_a_combat_in_each_step_of_its_controllers_combat() {
    for step in PhaseGroup::Combat.steps() {
        let step = *step;
        let mut board = heist_board(P0);
        let attacker = board.attacker;
        drive_until(&mut board.runner, &[attacker], |r| {
            has_priority_in(r, step, P0)
        });
        cast_heist_and_resolve(&mut board);

        assert_eq!(
            scheduled(board.runner.state()),
            vec![added(
                Phase::EndCombat,
                TurnSegment::Phase(PhaseGroup::Combat)
            )],
            "cast in {step:?}"
        );
        let entered = drive_until(&mut board.runner, &[], |r| r.state().phase == Phase::End);
        assert_eq!(
            milestones(&entered),
            vec![Phase::BeginCombat, Phase::PostCombatMain, Phase::End],
            "cast in {step:?}; entered {entered:?}"
        );
    }
}

/// CR 608.2c: outside a combat phase the Heist untaps but adds nothing.
#[test]
fn great_train_heist_outside_a_combat_phase_adds_nothing() {
    for phase in [Phase::PreCombatMain, Phase::PostCombatMain, Phase::End] {
        let mut board = heist_board(P0);
        drive_until(&mut board.runner, &[], |r| has_priority_in(r, phase, P0));
        cast_heist_and_resolve(&mut board);

        assert!(
            board.runner.state().extra_phases.is_empty(),
            "cast in {phase:?}"
        );
        drive_until(&mut board.runner, &[], |r| r.state().phase == Phase::End);
        assert_eq!(
            board
                .runner
                .state()
                .steps_started_this_turn
                .count(Phase::BeginCombat),
            1,
            "cast in {phase:?}"
        );
    }
}

/// CR 109.5 + CR 102.1: in an opponent's combat phase it is not "your combat
/// phase".
#[test]
fn great_train_heist_in_an_opponents_combat_adds_nothing() {
    let mut board = heist_board(P1);
    let attacker = board.attacker;
    drive_until(&mut board.runner, &[attacker], |r| {
        has_priority_in(r, Phase::DeclareBlockers, P0)
    });
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("P0 passes");
    assert!(has_priority_in(&board.runner, Phase::DeclareBlockers, P1));
    cast_heist_and_resolve(&mut board);

    assert!(board.runner.state().extra_phases.is_empty());
    let entered = drive_until(&mut board.runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![Phase::PostCombatMain, Phase::End],
        "entered {entered:?}"
    );
}

/// Passes a Two-Headed Giant turn until the active team has priority in its
/// declare blockers step, with `attacker` attacking P2.
fn drive_team_to_declare_blockers(runner: &mut GameRunner, attacker: ObjectId) {
    for _ in 0..20 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().phase == Phase::DeclareBlockers => return,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the team passes");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![(attacker, AttackTarget::Player(P2))],
                        bands: vec![],
                    })
                    .expect("the attack is legal");
            }
            ref other => panic!("unexpected prompt before declare blockers: {other:?}"),
        }
    }
    panic!("the declare blockers step was never reached");
}

/// CR 805.4 + CR 805.4a: a shared team turn belongs to the whole team, so the
/// active player's teammate is in "your combat phase"; an opposing player is
/// not.
#[test]
fn great_train_heist_cast_by_a_teammate_adds_a_combat_to_the_team_turn() {
    for (caster, on_active_team) in [(P1, true), (P2, false)] {
        let mut scenario =
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 12742);
        scenario.at_phase(Phase::PreCombatMain);
        let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
        let witness = scenario.add_creature(caster, "Tapped Witness", 1, 1).id();
        let (heist, mountains) = add_heist(&mut scenario, caster);
        let mut runner = scenario.build();
        tap(&mut runner, witness);

        drive_team_to_declare_blockers(&mut runner, attacker);
        if !on_active_team {
            runner.pass_holding_team().expect("the active team passes");
        }
        assert_eq!(runner.state().phase, Phase::DeclareBlockers);
        assert_eq!(runner.state().active_player, P0);

        let card_id = runner.state().objects[&heist].card_id;
        apply(
            runner.state_mut(),
            caster,
            GameAction::CastSpell {
                object_id: heist,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the caster's team has priority");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModeChoice { player, .. } if player == caster
        ));
        runner
            .act(GameAction::SelectModes { indices: vec![0] })
            .expect("the first mode is legal");
        assert_eq!(runner.state().stack.len(), 1);
        assert!(mountains.iter().all(|land| is_tapped(&runner, *land)));
        runner.resolve_top();
        assert!(runner.state().stack.is_empty(), "the Heist resolved");
        assert!(!is_tapped(&runner, witness));

        let expected = if on_active_team {
            vec![added(
                Phase::EndCombat,
                TurnSegment::Phase(PhaseGroup::Combat),
            )]
        } else {
            Vec::new()
        };
        assert_eq!(scheduled(runner.state()), expected, "cast by {caster:?}");
    }
}

/// Puts the plane `name` face up with P0 as planar controller.
fn install_plane(runner: &mut GameRunner, name: &str, oracle_text: &str) {
    let parsed = parse_oracle_text(oracle_text, name, &[], &["Plane".to_string()], &[]);
    let mut face = CardFace {
        name: name.to_string(),
        card_type: CardType {
            core_types: vec![CoreType::Plane],
            ..Default::default()
        },
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        ..CardFace::default()
    };
    synthesize_planechase(&mut face);

    let state = runner.state_mut();
    let plane = create_planar_deck_card(state, &face, P0);
    state.planar_deck.retain(|id| *id != plane);
    state.objects.get_mut(&plane).unwrap().face_down = false;
    state.command_zone.push_back(plane);
    state.planar_controller = Some(P0);
    restamp_planar_objects_to_controller(state);
    engine::game::layers::mark_layers_full(state);
}

struct PlaneBoard {
    runner: GameRunner,
    attacker: ObjectId,
    witness: ObjectId,
    path: ObjectId,
    islands: [ObjectId; 5],
}

/// P0's precombat main phase of a three-player Planechase game on `plane`. P0
/// has an attacker, a tapped creature, Leyline of Anticipation, Path of the
/// Enigma and five Islands.
fn plane_board(plane: &str, oracle_text: &str) -> PlaneBoard {
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 3, 12742);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Filler"; 8]);
    }
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let witness = scenario.add_creature(P0, "Tapped Witness", 1, 1).id();
    scenario.add_enchantment_from_oracle(P0, "Leyline of Anticipation", LEYLINE_OF_ANTICIPATION);
    let path = scenario
        .add_spell_to_hand_from_oracle(P0, "Path of the Enigma", false, PATH_OF_THE_ENIGMA)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 4,
        })
        .id();
    let islands = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::Blue));
    let mut runner = scenario.build();
    install_plane(&mut runner, plane, oracle_text);
    tap(&mut runner, witness);
    PlaneBoard {
        runner,
        attacker,
        witness,
        path,
        islands,
    }
}

/// CR 901.9: `player` rolls the planar die and gets chaos, using a seed found
/// on a cloned game.
fn roll_chaos(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    let rolled_chaos = |events: &[GameEvent]| {
        events.iter().any(|event| {
            matches!(event, GameEvent::PlanarDieRolled { player_id, face }
                if *player_id == player && *face == PlanarDieFace::Chaos)
        })
    };
    let seed = (0..512)
        .find(|seed| {
            let mut probe = GameRunner::from_state(runner.state().clone());
            probe.state_mut().rng = GameRng::seed_from_u64(*seed);
            probe
                .act(GameAction::RollPlanarDie)
                .is_ok_and(|result| rolled_chaos(&result.events))
        })
        .expect("some seed rolls chaos");
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    let events = runner
        .act(GameAction::RollPlanarDie)
        .expect("the planar die roll is legal")
        .events;
    assert!(rolled_chaos(&events));
    events
}

fn chaos_ensued(events: &[GameEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::ChaosEnsued { .. }))
}

/// Resolves the stack, voting "chaos" and choosing `targets` in order.
/// Returns the events and the number of votes cast.
fn resolve_chaos(runner: &mut GameRunner, targets: &[ObjectId]) -> (Vec<GameEvent>, usize) {
    let mut targets = targets.iter();
    let mut events = Vec::new();
    let mut votes = 0;
    for _ in 0..40 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert!(targets.next().is_none(), "every target was asked for");
                return (events, votes);
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::VoteChoice { .. } => {
                votes += 1;
                GameAction::ChooseOption {
                    choice: "chaos".to_string(),
                }
            }
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(
                    *targets.next().expect("a declared target"),
                )),
            },
            ref other => panic!("unexpected prompt while resolving: {other:?}"),
        };
        events.extend(runner.act(action).expect("the action is legal").events);
    }
    panic!("the stack never emptied");
}

/// CR 901.9b: casts Path of the Enigma in `step` and wins the vote for chaos.
fn cast_path_and_resolve(board: &mut PlaneBoard, step: Phase, targets: &[ObjectId]) {
    let attacker = board.attacker;
    drive_until(&mut board.runner, &[attacker], |r| {
        has_priority_in(r, step, P0)
    });
    assert!(is_tapped(&board.runner, attacker), "the attacker attacked");
    board.runner.cast(board.path).target_player(P0).commit();
    assert!(board
        .islands
        .iter()
        .all(|land| is_tapped(&board.runner, *land)));
    let (events, votes) = resolve_chaos(&mut board.runner, targets);
    assert_eq!(votes, 3, "each player voted");
    assert!(chaos_ensued(&events));
    assert!(!is_tapped(&board.runner, attacker));
}

fn main_phase_pair(anchor: Phase) -> Vec<ExtraPhase> {
    vec![
        added(anchor, TurnSegment::Phase(PhaseGroup::PostcombatMain)),
        added(anchor, TurnSegment::Phase(PhaseGroup::Combat)),
    ]
}

/// CR 505.1: Sokenzan's chaos ability in the first main phase adds both phases.
#[test]
fn sokenzan_chaos_in_the_first_main_phase_adds_a_combat_and_a_main_phase() {
    let mut board = plane_board("Sokenzan", SOKENZAN);
    let mut events = roll_chaos(&mut board.runner, P0);
    events.extend(resolve_chaos(&mut board.runner, &[]).0);
    assert!(chaos_ensued(&events));
    assert_eq!(
        scheduled(board.runner.state()),
        main_phase_pair(Phase::PreCombatMain)
    );
}

/// CR 505.1 + CR 505.1a: the second main phase is a main phase too.
#[test]
fn sokenzan_chaos_in_the_second_main_phase_adds_a_combat_and_a_main_phase() {
    let mut board = plane_board("Sokenzan", SOKENZAN);
    let attacker = board.attacker;
    drive_until(&mut board.runner, &[attacker], |r| {
        has_priority_in(r, Phase::PostCombatMain, P0)
    });
    assert!(is_tapped(&board.runner, attacker));
    let mut events = roll_chaos(&mut board.runner, P0);
    events.extend(resolve_chaos(&mut board.runner, &[]).0);
    assert!(chaos_ensued(&events));
    assert!(!is_tapped(&board.runner, attacker));
    assert_eq!(
        scheduled(board.runner.state()),
        main_phase_pair(Phase::PostCombatMain)
    );
    let entered = drive_until(&mut board.runner, &[], |r| r.state().phase == Phase::End);
    assert_eq!(
        milestones(&entered),
        vec![Phase::BeginCombat, Phase::PostCombatMain, Phase::End],
        "entered {entered:?}"
    );
}

/// CR 311.5: the planar controller follows the active player, and "a main
/// phase" is any player's.
#[test]
fn sokenzan_chaos_in_another_players_main_phase_adds_to_that_turn() {
    let mut board = plane_board("Sokenzan", SOKENZAN);
    drive_until(&mut board.runner, &[], |r| {
        r.state().active_player == P1 && has_priority_in(r, Phase::PreCombatMain, P1)
    });
    assert_eq!(board.runner.state().planar_controller, Some(P1));
    let mut events = roll_chaos(&mut board.runner, P1);
    events.extend(resolve_chaos(&mut board.runner, &[]).0);
    assert!(chaos_ensued(&events));
    assert_eq!(
        scheduled(board.runner.state()),
        main_phase_pair(Phase::PreCombatMain)
    );
}

/// CR 608.2c: chaos outside a main phase untaps but adds no phase.
#[test]
fn sokenzan_chaos_outside_a_main_phase_adds_nothing() {
    for step in [Phase::DeclareAttackers, Phase::End] {
        let mut board = plane_board("Sokenzan", SOKENZAN);
        cast_path_and_resolve(&mut board, step, &[]);
        assert!(
            board.runner.state().extra_phases.is_empty(),
            "chaos in {step:?}"
        );
    }
}

/// CR 505.1a: Valor's Reach in the second main phase untaps its targets and
/// adds both phases.
#[test]
fn valors_reach_chaos_in_the_second_main_phase_adds_a_combat_and_a_main_phase() {
    let mut board = plane_board("Valor's Reach", VALORS_REACH);
    let (attacker, witness) = (board.attacker, board.witness);
    drive_until(&mut board.runner, &[attacker], |r| {
        has_priority_in(r, Phase::PostCombatMain, P0)
    });
    assert!(is_tapped(&board.runner, attacker));
    let mut events = roll_chaos(&mut board.runner, P0);
    events.extend(resolve_chaos(&mut board.runner, &[attacker, witness]).0);
    assert!(chaos_ensued(&events));
    assert!(!is_tapped(&board.runner, attacker));
    assert!(!is_tapped(&board.runner, witness));
    assert_eq!(
        scheduled(board.runner.state()),
        main_phase_pair(Phase::PostCombatMain)
    );
}

/// CR 608.2c: Valor's Reach outside a main phase untaps but adds no phase.
#[test]
fn valors_reach_chaos_outside_a_main_phase_adds_nothing() {
    let mut board = plane_board("Valor's Reach", VALORS_REACH);
    let targets = [board.attacker, board.witness];
    cast_path_and_resolve(&mut board, Phase::DeclareAttackers, &targets);
    assert!(!is_tapped(&board.runner, board.witness));
    assert!(board.runner.state().extra_phases.is_empty());
}
