//! Runtime coverage for targeted and described `Effect::TurnFaceUp` selection:
//! literal-target turn-up builds one stack target slot (runtime rows for Kaust,
//! Break Open, and Skirk Alarmist's chained delayed sacrifice; the parser shape
//! tests cover Expose the Culprit and Ixidor too); described untargeted forms
//! choose one eligible face-down object at resolution (Bustle, Zimone);
//! context-ref forms stay slotless and Yarus forwards its returned card to the
//! turn-up instruction.

use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, EffectKind, TargetChoiceTiming, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreError, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON 5.3.0+20261218) for every real card used below.
const ORACLE_KAUST: &str = "Whenever a creature you control that was turned face up this turn deals combat damage to a player, draw a card.\n{T}: Turn target face-down attacking creature you control face up.";
const ORACLE_SAGU_ARCHER: &str = "Reach (This creature can block creatures with flying.)\nMorph {4}{G} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const ORACLE_GLACIAL_STALKER: &str = "Morph {4}{U} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const ORACLE_WITNESS_OF_THE_AGES: &str = "Morph {5} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const ORACLE_GRIZZLY_BEARS: &str = "";
const ORACLE_HILL_GIANT: &str = "";
const ORACLE_KARLOV_WATCHDOG: &str = "Vigilance\nPermanents your opponents control can't be turned face up during your turn.\nWhenever you attack with three or more creatures, creatures you control get +1/+1 until end of turn.";
const ORACLE_EXPLORATION: &str = "You may play an additional land on each of your turns.";
const ORACLE_BREAK_OPEN: &str = "Turn target face-down creature an opponent controls face up.";
const ORACLE_SKIRK_ALARMIST: &str = "Haste\n{T}: Turn target face-down creature you control face up. At the beginning of the next end step, sacrifice it.";
const ORACLE_BUSTLE: &str = "Creatures you control get +2/+2 and gain trample until end of turn. You may turn a creature you control face up.";
const ORACLE_VEDALKEN_ORRERY: &str = "You may cast spells as though they had flash.";
const ORACLE_FIST_OF_SUNS: &str =
    "You may pay {W}{U}{B}{R}{G} rather than pay the mana cost for spells you cast.";
const ORACLE_ZIMONE: &str = "Landfall — Whenever a land you control enters, manifest dread if this is the first time this ability has resolved this turn. Otherwise, you may turn a permanent you control face up. (To manifest dread, look at the top two cards of your library. Put one onto the battlefield face down as a 2/2 creature and the other into your graveyard. Turn it face up any time for its mana cost if it's a creature card.)";
const ORACLE_YARUS: &str = "Other creatures you control have haste.\nWhenever one or more face-down creatures you control deal combat damage to a player, draw a card.\nWhenever a face-down creature you control dies, return it to the battlefield face down under its owner's control if it's a permanent card, then turn it face up.";
const ORACLE_MURDER: &str = "Destroy target creature.";

fn mana_units(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn sorted_ids(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_by_key(|id| id.0);
    ids
}

/// Stage a hand card onto the battlefield face down through the production
/// face-down entry, and model a pre-existing fixture board (not summoning sick,
/// entered on a prior turn) so combat declarations exercise attack targeting
/// rather than the summoning-sickness rule.
fn stage_face_down_preexisting(runner: &mut GameRunner, player: PlayerId, card: ObjectId) {
    let mut events = Vec::new();
    engine::game::morph::play_face_down(runner.state_mut(), player, card, &mut events)
        .expect("face-down production entry accepts the hand card");
    let turn = runner.state().turn_number;
    let obj = runner
        .state_mut()
        .objects
        .get_mut(&card)
        .expect("staged card exists");
    obj.summoning_sick = false;
    obj.entered_battlefield_turn = Some(turn.saturating_sub(1));
    assert!(
        runner.state().objects[&card].face_down,
        "staging leaves the permanent face down"
    );
}

fn assert_clean_priority(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty, got {:?}",
        runner.state().stack
    );
    assert!(
        runner.state().resolution_stack.is_empty(),
        "resolution stack must be empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Drive any composed triggers/priorities to a clean empty-stack Priority
/// window, returning the events emitted while settling.
fn drive_to_priority(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        let waiting = runner.state().waiting_for.clone();
        if matches!(waiting, WaitingFor::Priority { .. }) {
            if runner.state().stack.is_empty() {
                return events;
            }
            events.extend(runner.pass_holding_team().expect("pass priority"));
            continue;
        }
        if let WaitingFor::OrderTriggers { triggers, .. } = waiting {
            runner
                .act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .expect("order triggers");
            continue;
        }
        panic!("unexpected prompt while settling: {waiting:?}");
    }
    panic!("resolution did not settle to a clean Priority window");
}

/// Pass priority through a non-empty stack until the next actual prompt
/// (e.g. an optional resolution choice) or a clean Priority window.
fn resolve_stack_until_prompt(runner: &mut GameRunner) {
    for _ in 0..64 {
        let waiting = runner.state().waiting_for.clone();
        if matches!(waiting, WaitingFor::Priority { .. }) && !runner.state().stack.is_empty() {
            runner.pass_holding_team().expect("pass priority");
            continue;
        }
        if let WaitingFor::OrderTriggers { triggers, .. } = waiting {
            runner
                .act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .expect("order triggers");
            continue;
        }
        return;
    }
    panic!("stack resolution did not reach the next prompt");
}

fn sole_target_slot_legal_objects(runner: &GameRunner) -> (PlayerId, Vec<ObjectId>) {
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        target_slots.len(),
        1,
        "expected exactly one target slot, got {:?}",
        target_slots
    );
    let ids = target_slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Player(_) => None,
            TargetRef::Object(id) => Some(*id),
        })
        .collect();
    (player, sorted_ids(ids))
}

fn unlocked_events(events: &[GameEvent]) -> Vec<ObjectId> {
    let mut ids = Vec::new();
    for event in events {
        if let GameEvent::TurnedFaceUp {
            object_id,
            zone: Some(Zone::Battlefield),
            ..
        } = event
        {
            ids.push(*object_id);
        }
    }
    sorted_ids(ids)
}

fn announce_spell(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("spell announcement reaches target selection");
}

fn bustle_spell(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Bustle", false, ORACLE_BUSTLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::RedGreen, ManaCostShard::RedGreen],
        })
        .id()
}

fn break_open_spell(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Break Open", true, ORACLE_BREAK_OPEN)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .id()
}

/// CR 115.1 + CR 115.1c + CR 608.2b + CR 708.7: Kaust's literal-target `{T}`
/// activation builds one stack target slot holding exactly the face-down
/// attacking creatures controlled by Kaust's controller, and turns up only the
/// chosen target.
#[test]
fn kaust_activation_targets_chosen_face_down_attacker_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaust = scenario
        .add_creature_from_oracle(P0, "Kaust, Eyes of the Glade", 2, 2, ORACLE_KAUST)
        .id();
    let grizzly = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let witness = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Witness of the Ages",
            4,
            4,
            ORACLE_WITNESS_OF_THE_AGES,
        )
        .id();
    let opponent_hidden = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, glacial);
    stage_face_down_preexisting(&mut runner, P0, sagu);
    stage_face_down_preexisting(&mut runner, P0, witness);
    stage_face_down_preexisting(&mut runner, P1, opponent_hidden);

    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "expected DeclareAttackers, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[
            (glacial, AttackTarget::Player(P1)),
            (sagu, AttackTarget::Player(P1)),
            (grizzly, AttackTarget::Player(P1)),
        ])
        .expect("reach-guard: declare the three attackers");
    assert!(
        !runner.state().objects[&kaust].tapped,
        "reach-guard: Kaust is untapped before activating"
    );

    let ability_index = runner.state().objects[&kaust]
        .abilities
        .iter()
        .position(|ability| matches!(&*ability.effect, Effect::TurnFaceUp { .. }))
        .expect("Kaust must have an activated turn-face-up ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: kaust,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("reach-guard: activation is accepted and pays {{T}}");

    let (chooser, legal) = sole_target_slot_legal_objects(&runner);
    assert_eq!(chooser, P0);
    assert_eq!(
        legal,
        sorted_ids(vec![glacial, sagu]),
        "only face-down attacking creatures controlled by P0 are legal targets"
    );
    assert!(
        !legal.contains(&grizzly),
        "a face-up attacker is not a legal target"
    );
    assert!(
        !legal.contains(&witness),
        "a non-attacking face-down creature is not a legal target"
    );
    assert!(
        !legal.contains(&opponent_hidden),
        "an opponent's non-attacking face-down creature is not a legal target"
    );

    let mut events = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(glacial)),
        })
        .expect("choose the Glacial Stalker target")
        .events;
    events.extend(drive_to_priority(&mut runner));

    assert!(
        !runner.state().objects[&glacial].face_down,
        "chosen target turns face up"
    );
    assert!(
        runner.state().objects[&sagu].face_down,
        "other face-down attacker stays face down"
    );
    assert!(
        runner.state().objects[&witness].face_down,
        "non-attacking face-down creature stays face down"
    );
    assert!(
        runner.state().objects[&opponent_hidden].face_down,
        "opponent's face-down creature stays face down"
    );
    assert!(
        !runner.state().objects[&kaust].face_down,
        "Kaust is already face up"
    );
    assert!(
        !runner.state().objects[&grizzly].face_down,
        "Grizzly Bears is already face up"
    );
    assert!(
        runner.state().objects[&kaust].tapped,
        "Kaust's {{T}} cost was paid"
    );
    assert_eq!(unlocked_events(&events), vec![glacial]);
    assert_clean_priority(&runner);
}

/// CR 115.1 + CR 115.1a + CR 608.2b: Break Open's literal-target clause builds
/// one stack slot of opponent-controlled face-down creatures and turns up only
/// the chosen one, without charging a morph cost.
#[test]
fn break_open_targets_chosen_opponent_face_down_creature_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let break_open = break_open_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Red, 2));
    let p1_glacial = scenario
        .add_creature_to_hand_from_oracle(P1, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let p1_sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let p0_witness = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Witness of the Ages",
            4,
            4,
            ORACLE_WITNESS_OF_THE_AGES,
        )
        .id();
    let p1_grizzly = scenario
        .add_creature_from_oracle(P1, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P1, p1_glacial);
    stage_face_down_preexisting(&mut runner, P1, p1_sagu);
    stage_face_down_preexisting(&mut runner, P0, p0_witness);

    announce_spell(&mut runner, break_open);
    let (chooser, legal) = sole_target_slot_legal_objects(&runner);
    assert_eq!(chooser, P0);
    assert_eq!(
        legal,
        sorted_ids(vec![p1_glacial, p1_sagu]),
        "only opponent-controlled face-down creatures are legal targets"
    );
    assert!(
        !legal.contains(&p0_witness),
        "own face-down creature is excluded"
    );
    assert!(
        !legal.contains(&p1_grizzly),
        "face-up opponent creature is excluded"
    );

    let mut events = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(p1_glacial)),
        })
        .expect("choose the opponent's Glacial Stalker")
        .events;
    events.extend(drive_to_priority(&mut runner));

    assert!(
        !runner.state().objects[&p1_glacial].face_down,
        "chosen target turns face up"
    );
    assert!(
        runner.state().objects[&p1_sagu].face_down,
        "other opponent face-down creature stays face down"
    );
    assert!(
        runner.state().objects[&p0_witness].face_down,
        "P0's face-down creature stays face down"
    );
    assert!(
        !runner.state().objects[&p1_grizzly].face_down,
        "Grizzly Bears is already face up"
    );
    assert_eq!(unlocked_events(&events), vec![p1_glacial]);
    assert_eq!(runner.state().objects[&break_open].zone, Zone::Graveyard);
    assert_clean_priority(&runner);
}

/// CR 115.10a + CR 608.2d: Bustle's described "You may turn a creature you
/// control face up" builds no stack target slot, accepts the optional, offers
/// exactly the eligible face-down controlled creatures, and turns up only the
/// chosen one.
#[test]
fn bustle_described_choice_turns_up_chosen_creature_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bustle = bustle_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Green, 6));
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let grizzly = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
        .id();
    let opponent_witness = scenario
        .add_creature_to_hand_from_oracle(
            P1,
            "Witness of the Ages",
            4,
            4,
            ORACLE_WITNESS_OF_THE_AGES,
        )
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, glacial);
    stage_face_down_preexisting(&mut runner, P0, sagu);
    stage_face_down_preexisting(&mut runner, P1, opponent_witness);

    // CR 115.10a + CR 608.2d: Bustle's described form is Resolution-timed, so commit
    // reaches the stack without a TargetSelection prompt.
    let outcome = runner.cast(bustle).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "reach-guard: cast stops at P0's optional turn-up, got {:?}",
        outcome.final_waiting_for()
    );

    let accepted = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional turn-up");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(count, 1);
    assert!(!up_to);
    assert_eq!(
        sorted_ids(cards),
        sorted_ids(vec![glacial, sagu]),
        "only face-down creatures controlled by P0 are eligible"
    );

    let mut events = accepted.events;
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![glacial],
            })
            .expect("select the Glacial Stalker")
            .events,
    );
    events.extend(drive_to_priority(&mut runner));

    assert!(
        !runner.state().objects[&glacial].face_down,
        "chosen creature turns face up"
    );
    assert!(
        runner.state().objects[&sagu].face_down,
        "unchosen candidate stays face down"
    );
    assert!(
        !runner.state().objects[&grizzly].face_down,
        "face-up creature stays face up"
    );
    assert!(
        runner.state().objects[&opponent_witness].face_down,
        "opponent's face-down creature stays face down"
    );
    assert_eq!(
        unlocked_events(&events),
        vec![glacial],
        "only the chosen creature turns face up"
    );
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&grizzly].power(Reader::Outside),
        Some(4),
        "reach-guard: Bustle's pump effect resolved"
    );
    assert_clean_priority(&runner);
}

/// CR 608.2d: declining Bustle's optional described turn-up leaves every
/// face-down permanent face down and opens no choice prompt, while the pump
/// effect still resolves.
#[test]
fn bustle_decline_keeps_face_down_and_no_choice_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bustle = bustle_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Green, 6));
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let grizzly = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, glacial);
    stage_face_down_preexisting(&mut runner, P0, sagu);

    let outcome = runner.cast(bustle).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "reach-guard: P0 is offered the optional turn-up, got {:?}",
        outcome.final_waiting_for()
    );

    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the optional turn-up")
        .events;
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "a declined optional opens no choice prompt, got {:?}",
        runner.state().waiting_for
    );
    events.extend(drive_to_priority(&mut runner));

    assert!(runner.state().objects[&glacial].face_down);
    assert!(runner.state().objects[&sagu].face_down);
    assert!(!runner.state().objects[&grizzly].face_down);
    assert!(unlocked_events(&events).is_empty());
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&grizzly].power(Reader::Outside),
        Some(4),
        "reach-guard: the pump effect still resolved after declining"
    );
    assert_clean_priority(&runner);
}

/// CR 608.2d: a described turn-up with a single eligible candidate auto-binds
/// with no prompt; with zero eligible candidates it is a no-op that still
/// resolves and settles.
#[test]
fn bustle_single_candidate_auto_binds_and_zero_candidate_no_ops() {
    // Single candidate: one P0 face-down Glacial Stalker; face-up P0 Grizzly
    // Bears and opponent face-down Witness are excluded.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bustle = bustle_spell(&mut scenario);
        scenario.with_mana_pool(P0, mana_units(ManaType::Green, 6));
        let glacial = scenario
            .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
            .id();
        let grizzly = scenario
            .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
            .id();
        let opponent_witness = scenario
            .add_creature_to_hand_from_oracle(
                P1,
                "Witness of the Ages",
                4,
                4,
                ORACLE_WITNESS_OF_THE_AGES,
            )
            .id();
        let mut runner = scenario.build();

        stage_face_down_preexisting(&mut runner, P0, glacial);
        stage_face_down_preexisting(&mut runner, P1, opponent_witness);

        let outcome = runner.cast(bustle).commit().stop_at_optional().resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
            ),
            "reach-guard: cast reaches the optional turn-up, got {:?}",
            outcome.final_waiting_for()
        );
        let mut events = runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the lone-candidate turn-up")
            .events;
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseFromZoneChoice { .. }
            ),
            "a lone candidate auto-binds with no prompt, got {:?}",
            runner.state().waiting_for
        );
        events.extend(drive_to_priority(&mut runner));

        assert!(
            !runner.state().objects[&glacial].face_down,
            "the lone candidate turns face up"
        );
        assert!(!runner.state().objects[&grizzly].face_down);
        assert!(runner.state().objects[&opponent_witness].face_down);
        assert_eq!(unlocked_events(&events), vec![glacial]);
        evaluate_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&grizzly].power(Reader::Outside),
            Some(4)
        );
        assert_clean_priority(&runner);
    }

    // Zero candidates: no P0 face-down creatures; only a face-up P0 Grizzly
    // Bears and an opponent-controlled face-down Witness exist. CR 608.2d: the
    // optional described turn-up is impossible and must not be offered.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bustle = bustle_spell(&mut scenario);
        scenario.with_mana_pool(P0, mana_units(ManaType::Green, 6));
        let grizzly = scenario
            .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
            .id();
        let opponent_witness = scenario
            .add_creature_to_hand_from_oracle(
                P1,
                "Witness of the Ages",
                4,
                4,
                ORACLE_WITNESS_OF_THE_AGES,
            )
            .id();
        let mut runner = scenario.build();

        stage_face_down_preexisting(&mut runner, P1, opponent_witness);

        let outcome = runner.cast(bustle).commit().stop_at_optional().resolve();
        assert!(
            matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
            "CR 608.2d: no optional prompt is offered when no face-down object can be chosen, got {:?}",
            outcome.final_waiting_for()
        );
        assert!(
            !matches!(
                outcome.final_waiting_for(),
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "zero-candidate optional turn-up must not prompt"
        );
        assert!(
            !outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::TurnFaceUp,
                    ..
                }
            )),
            "the impossible turn-up instruction must be skipped"
        );
        assert_clean_priority(&runner);
        assert!(!runner.state().objects[&grizzly].face_down);
        assert!(runner.state().objects[&opponent_witness].face_down);
        evaluate_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&grizzly].power(Reader::Outside),
            Some(4),
            "reach-guard: Bustle's pump effect still resolved"
        );
    }
}

/// CR 115.1d + CR 608.2d + CR 116.2b + CR 708.7: Zimone's landfall otherwise
/// branch builds no stack target slot and chooses one of the eligible
/// face-down permanents you control.
#[test]
fn zimone_landfall_otherwise_selects_one_face_down_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _zimone = scenario
        .add_creature_from_oracle(P0, "Zimone, Mystery Unraveler", 3, 3, ORACLE_ZIMONE)
        .id();
    let _exploration = scenario
        .add_enchantment_from_oracle(P0, "Exploration", ORACLE_EXPLORATION)
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let witness = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Witness of the Ages",
            4,
            4,
            ORACLE_WITNESS_OF_THE_AGES,
        )
        .id();
    let grizzly = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, ORACLE_GRIZZLY_BEARS)
        .id();
    let opponent_sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let hill_giant = scenario
        .add_creature_to_library_top(P0, "Hill Giant", 3, 3)
        .from_oracle_text(ORACLE_HILL_GIANT)
        .id();
    let land_one = scenario
        .add_land_to_hand(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let land_two = scenario
        .add_land_to_hand(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, glacial);
    stage_face_down_preexisting(&mut runner, P0, sagu);
    stage_face_down_preexisting(&mut runner, P0, witness);
    stage_face_down_preexisting(&mut runner, P1, opponent_sagu);

    let first_card_id = runner.state().objects[&land_one].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_one,
            card_id: first_card_id,
        })
        .expect("reach-guard: first land play is accepted");
    drive_to_priority(&mut runner);
    assert!(
        runner.state().objects[&hill_giant].zone == Zone::Battlefield
            && runner.state().objects[&hill_giant].face_down,
        "reach-guard: first landfall manifested the one-card library face down (CR 701.62a)"
    );

    let second_card_id = runner.state().objects[&land_two].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_two,
            card_id: second_card_id,
        })
        .expect("CR 305.2a: Exploration makes the second land play legal");
    resolve_stack_until_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "reach-guard: second landfall reaches the otherwise optional turn-up, got {:?}",
        runner.state().waiting_for
    );

    let accepted = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Zimone's otherwise turn-up");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(count, 1);
    assert!(!up_to);
    assert_eq!(
        sorted_ids(cards),
        sorted_ids(vec![glacial, sagu, witness, hill_giant]),
        "exactly the four face-down permanents P0 controls are eligible; \
         face-up Grizzly Bears/Exploration and opponent Sagu Archer are excluded"
    );

    let mut events = accepted.events;
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![glacial],
            })
            .expect("select the Glacial Stalker")
            .events,
    );
    events.extend(drive_to_priority(&mut runner));

    assert!(
        !runner.state().objects[&glacial].face_down,
        "chosen permanent turns face up"
    );
    assert!(runner.state().objects[&sagu].face_down);
    assert!(runner.state().objects[&witness].face_down);
    assert!(runner.state().objects[&hill_giant].face_down);
    assert!(!runner.state().objects[&grizzly].face_down);
    assert!(runner.state().objects[&opponent_sagu].face_down);
    assert_eq!(unlocked_events(&events), vec![glacial]);
    evaluate_layers(runner.state_mut());
    assert!(
        runner.state().objects[&glacial].name == "Glacial Stalker",
        "reach-guard: the chosen permanent restored its real face"
    );
    assert_clean_priority(&runner);
}

/// CR 115.10a + CR 608.2d + persisted restore: a save written while Zimone's
/// second landfall trigger (carrying the described `else` turn-up) is on the
/// stack restores and offers only face-down permanents. A legacy v0.147.1 save
/// whose `else` turn-up still carries stack timing with no recorded target is
/// refused instead of prompting with illegal face-up choices.
#[test]
fn zimone_save_with_second_landfall_trigger_restores_and_legacy_branch_is_refused() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Zimone, Mystery Unraveler", 3, 3, ORACLE_ZIMONE)
        .id();
    scenario
        .add_enchantment_from_oracle(P0, "Exploration", ORACLE_EXPLORATION)
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_library_top(P0, "Sagu Archer", 2, 5)
        .from_oracle_text(ORACLE_SAGU_ARCHER)
        .id();
    let land_one = scenario
        .add_land_to_hand(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let land_two = scenario
        .add_land_to_hand(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, glacial);
    let first_card_id = runner.state().objects[&land_one].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_one,
            card_id: first_card_id,
        })
        .expect("first land play is accepted");
    drive_to_priority(&mut runner);
    assert!(
        runner.state().objects[&sagu].zone == Zone::Battlefield
            && runner.state().objects[&sagu].face_down,
        "reach-guard: first landfall manifested Sagu Archer face down"
    );

    let second_card_id = runner.state().objects[&land_two].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_two,
            card_id: second_card_id,
        })
        .expect("Exploration makes the second land play legal");
    assert!(
        runner.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { ability, .. }
                if ability_contains_targeted_turn_face_up(ability)
        )),
        "reach-guard: Zimone's second landfall trigger is on the stack, waiting_for={:?}",
        runner.state().waiting_for
    );

    // A save written by this build round-trips through the wire form and
    // resumes with only face-down permanents as turn-up choices.
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("current save serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("current save decodes")
        .into_game_state()
        .expect("a save written by this build must still restore");
    let mut resumed = GameRunner::from_state(restored);
    resolve_stack_until_prompt(&mut resumed);
    assert!(
        matches!(
            resumed.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "restored save reaches Zimone's optional turn-up, got {:?}",
        resumed.state().waiting_for
    );
    resumed
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional turn-up");
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = resumed.state().waiting_for.clone() else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            resumed.state().waiting_for
        );
    };
    assert_eq!(
        sorted_ids(cards),
        sorted_ids(vec![glacial, sagu]),
        "the restored described choice offers only face-down permanents"
    );

    // The released v0.147.1 shape omits `target_choice_timing` (defaulting to
    // Stack) with no recorded target, so the same trigger would build an
    // illegal target slot from the `else` branch.
    fn make_legacy_stack_timed(node: &mut engine::types::ability::ResolvedAbility) -> bool {
        if matches!(
            &node.effect,
            Effect::TurnFaceUp { target } if !target.is_context_ref()
        ) {
            assert_eq!(
                node.target_choice_timing,
                TargetChoiceTiming::Resolution,
                "reach-guard: this build stamps the described turn-up resolution-timed"
            );
            node.target_choice_timing = TargetChoiceTiming::Stack;
            node.targets.clear();
            return true;
        }
        node.child_links_mut()
            .any(|(_, child)| make_legacy_stack_timed(child))
    }

    let mut legacy = runner.state().clone();
    let entry = legacy.stack.back_mut().expect("second landfall trigger");
    let ability = entry.ability_mut().expect("triggered ability on the stack");
    assert!(
        make_legacy_stack_timed(ability),
        "reach-guard: the trigger carries a targeted TurnFaceUp branch"
    );
    let legacy_json = serde_json::to_string(&PersistedGameState::capture(legacy))
        .expect("legacy save serializes");
    let error = serde_json::from_str::<PersistedGameState>(&legacy_json)
        .expect("legacy save decodes")
        .into_game_state()
        .expect_err("a legacy save whose Zimone else branch lost its target must be refused");
    assert_eq!(
        error,
        PersistedRestoreError::UnsupportedStackObject(
            "RESTORE_INCOMPATIBLE_TURN_FACE_UP_TARGET: targeted TurnFaceUp stack object is missing its recorded target"
        )
    );
}

fn ability_contains_targeted_turn_face_up(
    ability: &engine::types::ability::ResolvedAbility,
) -> bool {
    matches!(
        &ability.effect,
        Effect::TurnFaceUp { target } if !target.is_context_ref()
    ) || ability
        .child_links()
        .any(|(_, child)| ability_contains_targeted_turn_face_up(child))
}

/// CR 608.2d + CR 116.2b + CR 708.7: real Karlov Watchdog ("Permanents your
/// opponents control can't be turned face up during your turn.") removes a
/// described turn-up choice. P0 is active and controls Watchdog; P1 casts Bustle
/// through Vedalken Orrery, and P1's face-down creatures are blocked candidates.
/// The printed single-permanent counterpart Unable to Scream ("As long as
/// enchanted creature is face down, it can't be turned face up.") currently
/// parses to a static with no effect — a parser gap this PR does not change.
fn p1_flash_bustle_board(
    with_watchdog: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if with_watchdog {
        scenario
            .add_creature_from_oracle(P0, "Karlov Watchdog", 3, 2, ORACLE_KARLOV_WATCHDOG)
            .id();
    }
    scenario
        .add_artifact_from_oracle(P1, "Vedalken Orrery", ORACLE_VEDALKEN_ORRERY)
        .id();
    scenario.with_mana_pool(P1, mana_units(ManaType::Green, 6));
    let bustle = scenario
        .add_spell_to_hand_from_oracle(P1, "Bustle", false, ORACLE_BUSTLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::RedGreen, ManaCostShard::RedGreen],
        })
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P1, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let witness = scenario
        .add_creature_to_hand_from_oracle(
            P1,
            "Witness of the Ages",
            4,
            4,
            ORACLE_WITNESS_OF_THE_AGES,
        )
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P1, glacial);
    stage_face_down_preexisting(&mut runner, P1, sagu);
    stage_face_down_preexisting(&mut runner, P1, witness);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority in their own precombat main to P1");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach-guard: P1 has priority during P0's turn for Orrery flash, got {:?}",
        runner.state().waiting_for
    );
    (runner, bustle, glacial, sagu, witness)
}

#[test]
fn bustle_resolution_choice_excludes_cant_be_turned_face_up_candidate() {
    // Printed Karlov Watchdog blocks P1's candidate, so the optional turn-up is
    // impossible and is not offered; the pump still resolves.
    let (mut blocked_runner, bustle, _glacial, _sagu, _witness) = p1_flash_bustle_board(true);
    let outcome = blocked_runner
        .cast(bustle)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "CR 608.2d: Watchdog removes the only candidates, so no optional prompt opens, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::TurnFaceUp,
                ..
            }
        )),
        "the blocked optional turn-up must decline rather than resolve"
    );
    assert_clean_priority(&blocked_runner);
    evaluate_layers(blocked_runner.state_mut());
    let face_down_powers: Vec<_> = blocked_runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Battlefield && obj.face_down && obj.controller == P1)
        .map(|obj| obj.power(Reader::Outside))
        .collect();
    assert!(
        !face_down_powers.is_empty() && face_down_powers.iter().all(|power| *power == Some(4)),
        "reach-guard: Bustle's +2/+2 still applied to P1's face-down creatures, got {face_down_powers:?}"
    );

    // Positive control without Watchdog: the prompt offers all three P1
    // face-down creatures and the chosen one turns face up.
    let (mut allowed_runner, bustle, glacial, _sagu, witness) = p1_flash_bustle_board(false);
    let outcome = allowed_runner
        .cast(bustle)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P1
        ),
        "reach-guard: without Watchdog P1 is offered the optional turn-up, got {:?}",
        outcome.final_waiting_for()
    );
    allowed_runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional turn-up");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = allowed_runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            allowed_runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert_eq!(count, 1);
    assert!(!up_to);
    let expected_cards: Vec<ObjectId> = allowed_runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Battlefield && obj.face_down && obj.controller == P1)
        .map(|obj| obj.id)
        .collect();
    assert_eq!(expected_cards.len(), 3, "three face-down P1 creatures");
    assert_eq!(
        sorted_ids(cards),
        sorted_ids(expected_cards),
        "all three face-down P1 creatures are offered without Watchdog"
    );
    let mut events = allowed_runner
        .act(GameAction::SelectCards {
            cards: vec![witness],
        })
        .expect("select the Witness of the Ages")
        .events;
    events.extend(drive_to_priority(&mut allowed_runner));
    assert!(!allowed_runner.state().objects[&witness].face_down);
    assert!(allowed_runner.state().objects[&glacial].face_down);
    assert_eq!(unlocked_events(&events), vec![witness]);
    assert_clean_priority(&allowed_runner);
}

/// CR 115.1 + CR 608.2b + CR 116.2b + CR 708.7: a targeted turn-up aimed at a
/// face-down permanent that can't be turned face up this turn keeps its legal
/// target slot, resolves without flipping, and settles to Priority.
#[test]
fn break_open_blocked_target_stays_face_down_and_settles() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let break_open = break_open_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Red, 2));
    let _watchdog = scenario
        .add_creature_from_oracle(P0, "Karlov Watchdog", 3, 2, ORACLE_KARLOV_WATCHDOG)
        .id();
    let p1_glacial = scenario
        .add_creature_to_hand_from_oracle(P1, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P1, p1_glacial);

    announce_spell(&mut runner, break_open);
    // The engine auto-selects a sole legal target combination when the spell is
    // announced (CR 601.2c), so this one-candidate board goes straight to the
    // stack with Glacial Stalker already chosen. That selection is the public
    // reach guard that the targeted TurnFaceUp accessor built a legal slot and
    // accepted the blocked face-down creature as a target.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "a sole legal target is auto-selected and the cast commits, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1, "Break Open is on the stack");
    let entry = runner
        .state()
        .stack
        .back()
        .expect("Break Open is on the stack");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        panic!("expected a spell stack entry, got {:?}", entry.kind);
    };
    assert_eq!(
        ability.targets,
        vec![TargetRef::Object(p1_glacial)],
        "reach-guard: the auto-selected sole target is the blocked face-down creature (CR 608.2b)"
    );

    let events = drive_to_priority(&mut runner);

    assert!(
        runner.state().objects[&p1_glacial].face_down,
        "the CantBeTurnedFaceUp static keeps the target face down"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::TurnedFaceUp { object_id, .. } if *object_id == p1_glacial
        )),
        "no TurnedFaceUp event for the blocked target"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::TurnFaceUp,
                ..
            }
        )),
        "reach-guard: the blocked-target spell resolved its TurnFaceUp effect rather than fizzling"
    );
    assert_eq!(
        runner.state().objects[&break_open].zone,
        Zone::Graveyard,
        "Break Open resolved and went to the graveyard"
    );
    assert_clean_priority(&runner);
}

/// CR 115.1 + CR 115.1c + CR 608.2c: Skirk Alarmist's chained delayed clause
/// ("sacrifice it") must bind the chosen target through the declared slot, not
/// the source or nothing. The parser numbers the Stack-timed TurnFaceUp slot
/// and the delayed trigger sacrifices the selected face-down creature at end
/// step.
#[test]
fn skirk_alarmist_delayed_sacrifice_binds_chosen_turn_face_up_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skirk = scenario
        .add_creature_from_oracle(P0, "Skirk Alarmist", 1, 1, ORACLE_SKIRK_ALARMIST)
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P0, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, sagu);
    stage_face_down_preexisting(&mut runner, P0, glacial);

    let ability_index = runner.state().objects[&skirk]
        .abilities
        .iter()
        .position(|ability| matches!(&*ability.effect, Effect::TurnFaceUp { .. }))
        .expect("Skirk Alarmist must have an activated turn-face-up ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: skirk,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Skirk Alarmist");

    let (chooser, legal) = sole_target_slot_legal_objects(&runner);
    assert_eq!(chooser, P0);
    assert_eq!(
        legal,
        sorted_ids(vec![sagu, glacial]),
        "both face-down creatures you control are legal targets"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(sagu)),
        })
        .expect("choose Sagu Archer");
    drive_to_priority(&mut runner);
    assert!(
        !runner.state().objects[&sagu].face_down,
        "Sagu turns face up"
    );
    assert!(
        runner.state().objects[&glacial].face_down,
        "the unchosen Glacial Stalker stays face down"
    );

    advance_to_end_step_for_test(&mut runner);
    drive_to_priority(&mut runner);

    assert_eq!(
        runner.state().objects[&sagu].zone,
        Zone::Graveyard,
        "the delayed 'sacrifice it' clause must sacrifice the chosen target"
    );
    assert_eq!(
        runner.state().objects[&glacial].zone,
        Zone::Battlefield,
        "the unchosen creature is not sacrificed"
    );
    assert!(
        runner.state().objects[&glacial].face_down,
        "the unchosen creature remains face down"
    );
    assert_eq!(
        runner.state().objects[&skirk].zone,
        Zone::Battlefield,
        "Skirk Alarmist is not sacrificed"
    );
    assert_clean_priority(&runner);
}

fn advance_to_end_step_for_test(runner: &mut GameRunner) {
    for _ in 0..200 {
        if runner.state().phase == Phase::End {
            return;
        }
        let waiting = runner.state().waiting_for.clone();
        if matches!(waiting, WaitingFor::Priority { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority while advancing to end step");
            continue;
        }
        if matches!(waiting, WaitingFor::DeclareAttackers { .. }) {
            runner
                .act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("declare no attackers");
            continue;
        }
        if matches!(waiting, WaitingFor::DeclareBlockers { .. }) {
            runner
                .act(GameAction::DeclareBlockers {
                    assignments: vec![],
                })
                .expect("declare no blockers");
            continue;
        }
        if matches!(waiting, WaitingFor::OrderTriggers { .. }) {
            runner.advance_until_stack_empty();
            continue;
        }
        panic!("unexpected prompt while advancing to end step: {waiting:?}");
    }
    panic!("failed to reach end step");
}

/// CR 115.10a + CR 608.2d: a described optional turn-up with an "If you do"
/// rider must decline cleanly when there is no eligible face-down object, so
/// its performed signal cannot fire the rider. No printed card prints this
/// untargeted optional with an if-you-do rider; nearest printed card is Bustle
/// (the untargeted optional turn-up). This synthetic fixture isolates the
/// optional-performed gate; the paired positive case proves the optional and
/// rider are actually parsed and can fire when a candidate is accepted.
#[test]
fn described_turn_up_if_you_do_rider_stays_gated_without_candidates() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Optional Turn-Up Test",
            false,
            "You may turn a creature you control face up. If you do, draw a card.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    let outcome = runner.cast(spell).commit().stop_at_optional().resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "no optional prompt or if-you-do rider may run without candidates, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::TurnFaceUp,
                ..
            }
        )),
        "the impossible optional turn-up must decline, not resolve"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before - 1,
        "the cast spell left hand and the if-you-do draw rider stayed gated"
    );
    assert_clean_priority(&runner);

    // Positive reach-guard: with one eligible face-down creature the optional
    // turn-up is offered, accepting turns it up, and the parsed if-you-do draw
    // rider fires.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Optional Turn-Up Test",
            false,
            "You may turn a creature you control face up. If you do, draw a card.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P0, "Library Card");
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P0, sagu);
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    let outcome = runner.cast(spell).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "a candidate opens the optional prompt, got {:?}",
        outcome.final_waiting_for()
    );
    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional turn-up")
        .events;
    events.extend(drive_to_priority(&mut runner));
    assert!(!runner.state().objects[&sagu].face_down);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::TurnFaceUp,
                ..
            }
        )),
        "the accepted optional turn-up resolved"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before,
        "the spell left hand and the if-you-do draw rider drew a replacement card"
    );
    assert_clean_priority(&runner);
}

/// CR 608.2b + persisted-stack admission: a v0.147.1 save whose targeted
/// TurnFaceUp spell is on the stack with no recorded target is refused instead
/// of loading and silently fizzling at resolution. A save written by this head
/// (with the target recorded) still loads.
#[test]
fn legacy_turn_face_up_stack_entry_without_target_is_refused_and_current_save_loads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let break_open = break_open_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Red, 2));
    let p1_sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P1, p1_sagu);
    announce_spell(&mut runner, break_open);
    assert_eq!(runner.state().stack.len(), 1);

    PersistedGameState::capture(runner.state().clone())
        .into_game_state()
        .expect("a save with the recorded TurnFaceUp target must still load");

    let mut legacy = runner.state().clone();
    let entry = legacy.stack.back_mut().expect("Break Open on the stack");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &mut entry.kind
    else {
        panic!("expected a spell stack entry, got {:?}", entry.kind);
    };
    assert!(
        !ability.targets.is_empty(),
        "reach-guard: current save recorded the chosen target"
    );
    ability.targets.clear();
    let error = PersistedGameState::capture(legacy)
        .into_game_state()
        .expect_err("legacy save with no recorded TurnFaceUp target must be refused");
    assert_eq!(
        error,
        PersistedRestoreError::UnsupportedStackObject(
            "RESTORE_INCOMPATIBLE_TURN_FACE_UP_TARGET: targeted TurnFaceUp stack object is missing its recorded target"
        )
    );
}

/// CR 601.2c + CR 601.2h + persisted restore: a current Break Open save stopped
/// at target selection still loads; after choosing the target, a current save
/// at manual mana payment restores and finishes turning it face up. A released
/// v0.147.1 save paused at that same payment step has no recorded target on its
/// pending cast and is refused before the player spends mana on it.
#[test]
fn break_open_pending_cast_during_manual_payment_refuses_legacy_targetless_save() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let break_open = break_open_spell(&mut scenario);
    scenario.with_mana_pool(P0, mana_units(ManaType::Red, 2));
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let glacial = scenario
        .add_creature_to_hand_from_oracle(P1, "Glacial Stalker", 4, 5, ORACLE_GLACIAL_STALKER)
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P1, sagu);
    stage_face_down_preexisting(&mut runner, P1, glacial);

    let card_id = runner.state().objects[&break_open].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: break_open,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual cast reaches target selection");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach-guard: two legal targets pause before declaration, got {:?}",
        runner.state().waiting_for
    );

    let target_save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("target-prompt save serializes");
    let restored_target = serde_json::from_str::<PersistedGameState>(&target_save)
        .expect("target-prompt save decodes")
        .into_game_state()
        .expect("a current save stopped at target selection must still load");
    let mut runner = GameRunner::from_state(restored_target);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(sagu)),
        })
        .expect("the restored target prompt accepts the Sagu Archer choice");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach-guard: manual payment pauses after target declaration, got {:?}",
        runner.state().waiting_for
    );

    let payment_save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("payment-prompt save serializes");
    let restored_payment = serde_json::from_str::<PersistedGameState>(&payment_save)
        .expect("payment-prompt save decodes")
        .into_game_state()
        .expect("a current save at manual payment must still load");
    let mut resumed = GameRunner::from_state(restored_payment);
    resumed
        .act(GameAction::PassPriority)
        .expect("confirm manual payment");
    resolve_stack_until_prompt(&mut resumed);
    assert!(
        !resumed.state().objects[&sagu].face_down,
        "the restored Break Open turned the chosen target face up"
    );
    assert!(
        resumed.state().objects[&glacial].face_down,
        "only the chosen Sagu Archer turns face up; the other target stays face down"
    );
    assert!(resumed.state().pending_cast.is_none());
    assert_clean_priority(&resumed);

    let mut legacy = runner.state().clone();
    let pending = legacy
        .pending_cast
        .as_mut()
        .expect("manual payment owns the pending cast");
    assert!(
        ability_contains_targeted_turn_face_up(&pending.ability),
        "reach-guard: pending cast carries the TurnFaceUp instruction"
    );
    assert!(
        !pending.ability.targets.is_empty(),
        "reach-guard: this build recorded the chosen target before payment"
    );
    pending.ability.targets.clear();
    pending.ability.target_pins.clear();
    let legacy_save = serde_json::to_string(&PersistedGameState::capture(legacy))
        .expect("legacy save serializes");
    let error = serde_json::from_str::<PersistedGameState>(&legacy_save)
        .expect("legacy save decodes")
        .into_game_state()
        .expect_err("a legacy save paused at Break Open payment without a target must be refused");
    assert_eq!(
        error,
        PersistedRestoreError::UnsupportedStackObject(
            "RESTORE_INCOMPATIBLE_TURN_FACE_UP_TARGET: targeted TurnFaceUp stack object is missing its recorded target"
        )
    );
}

/// CR 601.2c + CR 601.2h + persisted restore: the engine's existing prompt order
/// offers Fist of Suns' alternative cost after Break Open's target declaration
/// (CR 601.2b announces alternative costs before targets; that order predates
/// this test and is not what it checks). A current save at
/// that post-target optional-cost prompt restores and finishes the turn-up; a
/// released v0.147.1 save paused there without a recorded target is refused.
#[test]
fn break_open_post_target_optional_cost_choice_refuses_legacy_targetless_save() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_artifact_from_oracle(P0, "Fist of Suns", ORACLE_FIST_OF_SUNS)
        .id();
    let break_open = break_open_spell(&mut scenario);
    let mut mana = mana_units(ManaType::Red, 2);
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Green,
    ] {
        mana.extend(mana_units(color, 1));
    }
    scenario.with_mana_pool(P0, mana);
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P1, sagu);

    let card_id = runner.state().objects[&break_open].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: break_open,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Fist of Suns offers its alternative cost after target declaration");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "reach-guard: post-target Fist of Suns prompt, got {:?}",
        runner.state().waiting_for
    );
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &runner.state().waiting_for else {
        unreachable!()
    };
    assert!(
        !pending_cast.deferred_target_selection,
        "reach-guard: the Fist of Suns offer comes after target declaration"
    );
    assert!(ability_contains_targeted_turn_face_up(
        &pending_cast.ability
    ));
    assert!(
        !pending_cast.ability.targets.is_empty(),
        "reach-guard: this build recorded Break Open's target before the prompt"
    );

    let current_save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("post-target optional-cost save serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&current_save)
        .expect("post-target optional-cost save decodes")
        .into_game_state()
        .expect("a current save at a post-target optional-cost prompt must load");
    let mut resumed = GameRunner::from_state(restored);
    resumed
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("decline Fist of Suns' alternative cost");
    resolve_stack_until_prompt(&mut resumed);
    assert!(
        !resumed.state().objects[&sagu].face_down,
        "the restored Break Open resolved and turned the chosen target face up"
    );
    assert_clean_priority(&resumed);

    let mut legacy = runner.state().clone();
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &mut legacy.waiting_for else {
        panic!("expected post-target OptionalCostChoice");
    };
    pending_cast.ability.targets.clear();
    pending_cast.ability.target_pins.clear();
    let legacy_save = serde_json::to_string(&PersistedGameState::capture(legacy))
        .expect("legacy save serializes");
    let error = serde_json::from_str::<PersistedGameState>(&legacy_save)
        .expect("legacy save decodes")
        .into_game_state()
        .expect_err(
            "a legacy save paused at a post-target optional-cost prompt without a target must be refused",
        );
    assert_eq!(
        error,
        PersistedRestoreError::UnsupportedStackObject(
            "RESTORE_INCOMPATIBLE_TURN_FACE_UP_TARGET: targeted TurnFaceUp stack object is missing its recorded target"
        )
    );
}

/// CR 601.2b + CR 601.2c + CR 702.48b + persisted restore: a pre-target optional
/// cost (Offering) pauses before Break Open's targets are declared. A current save at
/// that prompt still loads and resumes into target declaration, payment, and a
/// successful turn-up. Synthetic: Break Open has no Offering; the Spirit offering
/// grant below only supplies a pre-target cost prompt to probe the restore guard's
/// deferral exemption. The nearest printed Offering card is Patron of the Kitsune
/// ("Fox offering").
#[test]
fn break_open_pre_target_cost_prompt_save_loads_and_resumes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let break_open = scenario
        .add_spell_to_hand_from_oracle(P0, "Break Open", true, ORACLE_BREAK_OPEN)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .with_keyword(Keyword::Offering("Spirit".into()))
        .id();
    scenario.with_mana_pool(P0, mana_units(ManaType::Red, 2));
    scenario
        .add_creature(P0, "Spirit Fodder", 2, 2)
        .with_subtypes(vec!["Spirit"])
        .id();
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P1, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();
    stage_face_down_preexisting(&mut runner, P1, sagu);

    let card_id = runner.state().objects[&break_open].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: break_open,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast reaches the pre-target Offering prompt");
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &runner.state().waiting_for else {
        panic!(
            "expected pre-target OptionalCostChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        pending_cast.deferred_target_selection,
        "reach-guard: Offering precedes Break Open's target declaration"
    );
    assert!(
        pending_cast.ability.targets.is_empty(),
        "reach-guard: targets have not been declared at the pre-target prompt"
    );

    let current_save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("pre-target cost save serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&current_save)
        .expect("pre-target cost save decodes")
        .into_game_state()
        .expect("a current save at a pre-target cost prompt must load");
    let mut resumed = GameRunner::from_state(restored);
    resumed
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("decline the Offering sacrifice");
    resolve_stack_until_prompt(&mut resumed);
    assert!(
        !resumed.state().objects[&sagu].face_down,
        "the restored pre-target cast declared its target and turned it face up"
    );
    assert_clean_priority(&resumed);
}

/// CR 701.40g + CR 608.2d + CR 708.7: Zimone's landfall manifests Murder as a
/// face-down permanent; the otherwise turn-up reveals it and leaves it face
/// down with no TurnedFaceUp event instead of putting an instant face up on the
/// battlefield.
#[test]
fn zimone_reveals_manifested_instant_and_leaves_it_face_down() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Zimone, Mystery Unraveler", 3, 3, ORACLE_ZIMONE)
        .id();
    scenario
        .add_enchantment_from_oracle(P0, "Exploration", ORACLE_EXPLORATION)
        .id();
    let murder = scenario
        .add_spell_to_library_top(P0, "Murder", true)
        .from_oracle_text(ORACLE_MURDER)
        .id();
    let land_one = scenario
        .add_land_to_hand(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let land_two = scenario
        .add_land_to_hand(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    let mut runner = scenario.build();

    let first_card_id = runner.state().objects[&land_one].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_one,
            card_id: first_card_id,
        })
        .expect("first land play is accepted");
    drive_to_priority(&mut runner);
    assert_eq!(runner.state().objects[&murder].zone, Zone::Battlefield);
    assert!(
        runner.state().objects[&murder].face_down,
        "reach-guard: first landfall manifested Murder face down"
    );

    let second_card_id = runner.state().objects[&land_two].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land_two,
            card_id: second_card_id,
        })
        .expect("Exploration makes the second land play legal");
    resolve_stack_until_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "second landfall reaches the optional turn-up, got {:?}",
        runner.state().waiting_for
    );
    // Murder is the sole eligible face-down permanent, so accepting the
    // optional turn-up auto-binds it (CR 608.2d) and resolves immediately.
    let accepted = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Zimone's turn-up");
    let mut events = accepted.events;
    events.extend(drive_to_priority(&mut runner));

    assert!(
        runner.state().objects[&murder].face_down,
        "CR 701.40g: a manifested instant must remain face down after being revealed"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { card_ids, card_names, .. }
                if card_ids.contains(&murder) && card_names.iter().any(|n| n == "Murder")
        )),
        "its controller reveals the manifested instant; events={events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::TurnedFaceUp { object_id, .. } if *object_id == murder
        )),
        "no TurnedFaceUp event may fire for a manifested instant"
    );
    assert_clean_priority(&runner);
}

/// CR 400.7j + CR 608.2c: Yarus's dies trigger returns the face-down creature
/// to the battlefield face down and forwards the returned card to the "then
/// turn it face up" sub-ability.
#[test]
fn yarus_dies_return_forwards_result_to_turn_face_up() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Yarus, Roar of the Old Gods", 4, 4, ORACLE_YARUS)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, ORACLE_MURDER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    scenario.with_mana_pool(P0, mana_units(ManaType::Black, 3));
    let sagu = scenario
        .add_creature_to_hand_from_oracle(P0, "Sagu Archer", 2, 5, ORACLE_SAGU_ARCHER)
        .id();
    let mut runner = scenario.build();

    stage_face_down_preexisting(&mut runner, P0, sagu);

    let outcome = runner.cast(murder).target_object(sagu).resolve();
    let returned_at = outcome
        .events()
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                } if *object_id == sagu
            )
        })
        .expect(
            "reach-guard: Yarus's dies trigger returned the face-down creature to the battlefield",
        );
    let turned_up_at = outcome
        .events()
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::TurnedFaceUp {
                    object_id,
                    zone: Some(Zone::Battlefield),
                    ..
                } if *object_id == sagu
            )
        })
        .expect("the returned permanent was turned face up");
    assert!(
        returned_at < turned_up_at,
        "the return must precede the forwarded turn-face-up instruction"
    );

    let returned = &runner.state().objects[&sagu];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(!returned.face_down, "returned Sagu Archer is face up");
    assert_eq!(returned.name, "Sagu Archer", "real face is restored");
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert_clean_priority(&runner);
}
