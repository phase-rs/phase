//! "Whenever … casts a spell of the chosen color": the cast trigger must read the
//! colour recorded by the source's linked as-enters choice (CR 607.2d, CR 105.4).
//! The qualifier used to be dropped, so the colour of the spell was ignored.
//!
//! The tests cast the source for real, answer its one colour prompt, then cast
//! textless filler spells that differ only in colour and caster. The rest cover a
//! second stored colour, a gained trigger, copies, merged permanents, and games
//! saved before the linked answer was recorded (CR 607.2d, CR 607.5a, CR 707.6).

use crate::support::shared_card_db;
use engine::analysis::repetition_delta::repetition_state_diff;
use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::effects::token::apply_resolved_token_creation;
use engine::game::game_object::GameObject;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization};
use engine::parser::oracle_trigger::parse_trigger_line;
use engine::types::ability::{
    AbilityCost, AbilityKind, CharacteristicSetRef, ChosenAttribute, ContinuousModification,
    Effect, TargetRef, TriggerDefinitionOccurrenceRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastingVariant, GameState, ManaChoice, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, EQUIP_NUMBERING_FORMAT_VERSION, PLACED_COPY_COLOR_FORMAT_VERSION,
    REPLAY_FORMAT_VERSION,
};
use engine::types::resolution::FrameKind;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const PRISM_RING: &str = "As this artifact enters, choose a color.\n\
Whenever you cast a spell of the chosen color, you gain 1 life.";
const DIAMOND_MARE: &str = "As this creature enters, choose a color.\n\
Whenever you cast a spell of the chosen color, you gain 1 life.";
const DIAMOND_KNIGHT: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\n\
As this creature enters, choose a color.\n\
Whenever you cast a spell of the chosen color, put a +1/+1 counter on this creature.";
const PARADISE_PLUME: &str = "As this artifact enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, you may gain 1 life.\n\
{T}: Add one mana of the chosen color.";
const JEWELED_TORQUE: &str = "As this artifact enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, you may pay {2}. If you do, you gain 2 life.";
const CURSE_OF_WIZARDRY: &str = "As this enchantment enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, that player loses 1 life.";

const AGATHAS_SOUL_CAULDRON: &str =
    "You may spend mana as though it were mana of any color to activate abilities of creatures \
     you control.\n\
     Creatures you control with +1/+1 counters on them have all activated abilities of all \
     creature cards exiled with Agatha's Soul Cauldron.\n\
     {T}: Exile target card from a graveyard. When a creature card is exiled this way, put a \
     +1/+1 counter on target creature you control.";
const KNIGHT_OF_DAWN: &str = "First strike\n\
{W}{W}: This creature gains protection from the color of your choice until end of turn.";
const KOH: &str = "When Koh enters, exile up to one other target creature.\n\
Whenever another nontoken creature dies, you may exile it.\n\
Pay 1 life: Choose a creature card exiled with Koh.\n\
Koh has all activated and triggered abilities of the last chosen card.";
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1. (Look at the top card of your library. \
You may put that card on the bottom.)";

/// Textless instant of the given colours, castable for free.
fn filler(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaColor]) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Filler", true, "")
        .with_color(colors.to_vec())
        .id()
}

/// The five spells each card is probed with, in the order they are cast.
struct Probes {
    red: ObjectId,
    blue: ObjectId,
    colorless: ObjectId,
    gold: ObjectId,
    opponent_red: ObjectId,
}

fn probes(scenario: &mut GameScenario) -> Probes {
    Probes {
        red: filler(scenario, P0, &[ManaColor::Red]),
        blue: filler(scenario, P0, &[ManaColor::Blue]),
        colorless: filler(scenario, P0, &[]),
        gold: filler(scenario, P0, &[ManaColor::Blue, ManaColor::Red]),
        opponent_red: filler(scenario, P1, &[ManaColor::Red]),
    }
}

/// Cast `source`, answer its as-enters prompt with `color`, and require that no
/// second prompt follows.
fn enter_choosing(runner: &mut GameRunner, source: ObjectId, color: &str) {
    runner.cast(source).resolve();
    let WaitingFor::NamedChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected a colour prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    runner
        .act(GameAction::ChooseOption {
            choice: color.to_string(),
        })
        .expect("choose the colour");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "exactly one colour prompt, then priority; got {}",
        runner.waiting_for_kind()
    );
}

/// What one cast did: how many triggers went on the stack, each player's life
/// change, whether P0 was offered a "you may", and how much of P0's mana it spent.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    triggers: usize,
    life: (i32, i32),
    offered: bool,
    spent: usize,
}

/// The source's trigger did not fire.
const NONE: Seen = Seen {
    triggers: 0,
    ..fired(0, 0)
};

/// A mandatory trigger's life changes.
const fn fired(p0: i32, p1: i32) -> Seen {
    Seen {
        triggers: 1,
        life: (p0, p1),
        offered: false,
        spent: 0,
    }
}

/// A "you may" trigger that was offered to P0.
const fn offered(p0: i32, spent: usize) -> Seen {
    Seen {
        triggers: 1,
        life: (p0, 0),
        offered: true,
        spent,
    }
}

/// Cast a filler spell and return the sources whose triggers it put on the stack.
fn cast_probe(runner: &mut GameRunner, spell: ObjectId) -> Vec<ObjectId> {
    let caster = runner.state().objects[&spell].owner;
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == caster) {
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to the caster");
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        })
        .expect("cast the probe");
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order the triggers");
    }
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.id != spell)
        .map(|entry| entry.source_id)
        .collect()
}

/// Resolve the stack, answering a "you may" with `accept`. Returns whether one
/// was offered.
fn resolve_probe(runner: &mut GameRunner, accept: bool) -> bool {
    let mut offered = false;
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return offered,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, P0, "the source's controller makes the choice");
                offered = true;
                GameAction::DecideOptionalEffect { accept }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("resolve the probe");
    }
    panic!("the probe did not resolve");
}

/// Cast a filler spell and resolve it and its triggers. `accept` answers a
/// "you may".
fn cast(runner: &mut GameRunner, spell: ObjectId, accept: bool) -> Seen {
    let life = (runner.life(P0), runner.life(P1));
    let mana = runner.state().players[0].mana_pool.total();
    let triggers = cast_probe(runner, spell).len();
    let offered = resolve_probe(runner, accept);
    Seen {
        triggers,
        life: (runner.life(P0) - life.0, runner.life(P1) - life.1),
        offered,
        spent: mana - runner.state().players[0].mana_pool.total(),
    }
}

/// Runs the five probes and returns what each one did.
fn run(runner: &mut GameRunner, p: &Probes, accept: bool) -> [Seen; 5] {
    [
        cast(runner, p.red, accept),
        cast(runner, p.blue, accept),
        cast(runner, p.colorless, accept),
        cast(runner, p.gold, accept),
        cast(runner, p.opponent_red, accept),
    ]
}

#[test]
fn prism_ring_fires_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [fired(1, 0), NONE, NONE, fired(1, 0), NONE]
    );
}

#[test]
fn diamond_mare_fires_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [fired(1, 0), NONE, NONE, fired(1, 0), NONE]
    );
}

#[test]
fn diamond_knight_grows_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Knight", 1, 1, DIAMOND_KNIGHT)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    let counters = |runner: &GameRunner| {
        runner.state().objects[&source]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let mut seen = Vec::new();
    for spell in [p.red, p.blue, p.colorless, p.gold, p.opponent_red] {
        cast(&mut runner, spell, true);
        seen.push(counters(&runner));
    }
    assert_eq!(seen, [1, 1, 1, 2, 2]);
}

#[test]
fn paradise_plume_offers_life_on_any_players_chosen_color_spell() {
    let seen = [true, false].map(|accept| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Paradise Plume", PARADISE_PLUME)
            .id();
        let p = probes(&mut scenario);
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        run(&mut runner, &p, accept)
    });
    let row = |life| {
        let gain = || offered(life, 0);
        [gain(), NONE, NONE, gain(), gain()]
    };
    assert_eq!(seen, [row(1), row(0)], "accepted, then declined");
}

#[test]
fn jeweled_torque_offers_the_payment_on_any_players_chosen_color_spell() {
    let seen = [true, false].map(|accept| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Jeweled Torque", JEWELED_TORQUE)
            .id();
        let p = probes(&mut scenario);
        // Enough to pay for all five probes: a payment that cannot be made is not
        // offered, which would hide a trigger.
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 10],
        );
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        run(&mut runner, &p, accept)
    });
    let row = |life, spent| {
        let pay = || offered(life, spent);
        [pay(), NONE, NONE, pay(), pay()]
    };
    assert_eq!(seen, [row(2, 2), row(0, 0)], "accepted, then declined");
}

#[test]
fn curse_of_wizardry_drains_whoever_casts_the_chosen_color() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Curse of Wizardry", CURSE_OF_WIZARDRY)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [fired(-1, 0), NONE, NONE, fired(-1, 0), fired(0, -1)]
    );
}

/// CR 607.2d: each source reads its own choice.
#[test]
fn two_prism_rings_read_their_own_colors() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let second = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, first, "Red");
    enter_choosing(&mut runner, second, "Blue");

    let seen = [p.red, p.blue, p.colorless, p.gold].map(|spell| {
        let triggered = cast_probe(&mut runner, spell);
        resolve_probe(&mut runner, true);
        [triggered.contains(&first), triggered.contains(&second)]
    });
    // A spell of both colours is one of each Ring's chosen color.
    assert_eq!(
        seen,
        [[true, false], [false, true], [false, false], [true, true]],
        "red, blue, colourless and red-blue: did the Red and the Blue Ring trigger"
    );
}

/// Answer prompts until the stack is empty at priority. `activation_target`
/// answers an activation's target, `target` a trigger target or card choice.
fn settle(runner: &mut GameRunner, activation_target: Option<ObjectId>, target: Option<ObjectId>) {
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(
                    activation_target.expect("an activation target"),
                )),
            },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target.expect("a trigger target"))),
            },
            WaitingFor::EffectZoneChoice { .. } | WaitingFor::ChooseFromZoneChoice { .. } => {
                GameAction::SelectCards {
                    cards: vec![target.expect("a card choice")],
                }
            }
            WaitingFor::ScryChoice { cards, .. } => GameAction::SelectCards {
                cards: cards.clone(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("answer the prompt");
    }
    panic!("the stack did not settle");
}

/// [`cast`] on a board where resolving may prompt for more than a "you may".
fn cast_ordering(runner: &mut GameRunner, spell: ObjectId) -> Seen {
    let life = (runner.life(P0), runner.life(P1));
    let triggers = cast_probe(runner, spell).len();
    settle(runner, None, None);
    Seen {
        triggers,
        ..fired(runner.life(P0) - life.0, runner.life(P1) - life.1)
    }
}

/// Every colour stored on `id`, oldest first.
fn stored_colors(runner: &GameRunner, id: ObjectId) -> Vec<ManaColor> {
    runner.state().objects[&id]
        .chosen_attributes
        .iter()
        .filter_map(|attribute| match attribute {
            ChosenAttribute::Color(color) => Some(*color),
            _ => None,
        })
        .collect()
}

fn white_mana() -> Vec<ManaUnit> {
    vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2]
}

/// CR 607.2d: a colour another ability stored later does not replace the
/// as-enters choice. Agatha's Soul Cauldron gives Diamond Mare Knight of Dawn's
/// protection ability, whose answer is stored on the Mare after Red.
#[test]
fn a_later_color_choice_does_not_replace_the_linked_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mare = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .id();
    let cauldron = scenario
        .add_artifact_from_oracle(P0, "Agatha's Soul Cauldron", AGATHAS_SOUL_CAULDRON)
        .as_legendary()
        .id();
    let knight = scenario
        .add_creature_to_graveyard(P0, "Knight of Dawn", 2, 2)
        .with_subtypes(vec!["Human", "Knight"])
        .from_oracle_text(KNIGHT_OF_DAWN)
        .id();
    let p = probes(&mut scenario);
    scenario.with_mana_pool(P0, white_mana());
    let mut runner = scenario.build();
    enter_choosing(&mut runner, mare, "Red");

    let exile = runner.state().objects[&cauldron]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("the Cauldron's exile ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: cauldron,
            ability_index: exile,
            payment_mode: Default::default(),
        })
        .expect("activate the Cauldron");
    settle(&mut runner, Some(knight), Some(mare));
    assert_eq!(runner.state().objects[&knight].zone, Zone::Exile);

    let granted = runner.state().objects[&mare]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("the Mare has Knight of Dawn's ability");
    runner
        .activate(mare, granted)
        .choose_option("Blue")
        .resolve();
    assert_eq!(
        stored_colors(&runner, mare),
        [ManaColor::Red, ManaColor::Blue]
    );

    assert_eq!(cast(&mut runner, p.blue, true), NONE);
    assert_eq!(cast(&mut runner, p.red, true), fired(1, 0));
}

/// CR 607.5a: Koh gains Diamond Mare's trigger without its linked choice, so it
/// stays silent even though Koh has a colour stored (from the protection ability
/// it gained from Knight of Dawn). Prism Ring's own trigger is the reach guard.
#[test]
fn koh_gaining_the_trigger_does_not_read_its_stored_color() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ring = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let koh = scenario
        .add_creature_to_hand(P0, "Koh, the Face Stealer", 6, 6)
        .as_legendary()
        .with_subtypes(vec!["Shapeshifter", "Spirit"])
        .from_oracle_text(KOH)
        .id();
    let knight = scenario
        .add_creature_from_oracle(P0, "Knight of Dawn", 2, 2, KNIGHT_OF_DAWN)
        .id();
    let mare = scenario
        .add_creature_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .id();
    let seer = scenario
        .add_creature_from_oracle(P0, "Viscera Seer", 1, 1, VISCERA_SEER)
        .id();
    let p = probes(&mut scenario);
    scenario.with_mana_pool(P0, white_mana());
    let mut runner = scenario.build();
    enter_choosing(&mut runner, ring, "Red");

    drop(runner.cast(koh).commit());
    settle(&mut runner, None, Some(knight));
    assert_eq!(runner.state().objects[&knight].zone, Zone::Exile);

    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Viscera Seer");
    runner
        .act(GameAction::SelectCards { cards: vec![mare] })
        .expect("sacrifice Diamond Mare");
    settle(&mut runner, None, None);
    assert_eq!(runner.state().objects[&mare].zone, Zone::Exile);

    let choose = |runner: &mut GameRunner, card: ObjectId| {
        runner
            .act(GameAction::ActivateAbility {
                source_id: koh,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .expect("pay 1 life");
        settle(runner, None, Some(card));
        assert!(runner.state().objects[&koh]
            .chosen_attributes
            .iter()
            .any(|choice| matches!(choice, ChosenAttribute::Card(pin) if pin.object_id == card)));
    };
    choose(&mut runner, knight);
    let protect = runner.state().objects[&koh]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Mana { .. })))
        .expect("Koh has Knight of Dawn's ability");
    runner.activate(koh, protect).choose_option("Red").resolve();
    assert_eq!(stored_colors(&runner, koh), [ManaColor::Red]);
    choose(&mut runner, mare);
    assert_eq!(stored_colors(&runner, koh), [ManaColor::Red]);
    assert!(
        runner.state().objects[&koh]
            .trigger_definitions
            .iter_all()
            .any(|entry| entry.definition().mode == TriggerMode::SpellCast
                && matches!(
                    entry.occurrence,
                    TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
                )),
        "Koh must have gained the Mare's cast trigger"
    );

    assert_eq!(cast_ordering(&mut runner, p.red), fired(1, 0));
}

/// CR 607.5a: a directly granted copy of the trigger reads no choice, though its
/// host made one. No printed card grants this text; the nearest printed direct
/// grant of a quoted trigger is Conformer Shuriken (`conformer_shuriken.rs`).
#[test]
fn a_directly_granted_copy_does_not_read_the_hosts_color() {
    let granted = parse_trigger_line(
        "Whenever you cast a spell of the chosen color, you gain 1 life.",
        "Diamond Mare",
    );
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mare = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .with_continuous_static(vec![ContinuousModification::GrantTrigger {
            trigger: Box::new(granted),
        }])
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, mare, "Red");

    let occurrences: Vec<_> = runner.state().objects[&mare]
        .trigger_definitions
        .iter_all()
        .filter(|entry| entry.definition().mode == TriggerMode::SpellCast)
        .map(|entry| entry.occurrence.clone())
        .collect();
    assert!(
        occurrences
            .iter()
            .any(|o| matches!(o, TriggerDefinitionOccurrenceRef::Printed { .. })),
        "{occurrences:?}"
    );
    assert!(
        occurrences
            .iter()
            .any(|o| matches!(o, TriggerDefinitionOccurrenceRef::Granted { .. })),
        "{occurrences:?}"
    );

    assert_eq!(cast_ordering(&mut runner, p.red), fired(1, 0));
}

// ---------------------------------------------------------------------------
// The linked answer on copies, merged permanents and saved games. Real cards;
// each test collects every reading and asserts once.
// ---------------------------------------------------------------------------

const MARE: &str = "Diamond Mare";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed card fixture")
}

/// One free instant per color of [`PROBE_COLORS`].
type ProbeSet = [ObjectId; 4];

const PROBE_COLORS: [(char, Option<ManaColor>); 4] = [
    ('R', Some(ManaColor::Red)),
    ('G', Some(ManaColor::Green)),
    ('U', Some(ManaColor::Blue)),
    ('C', None),
];

fn probe_set(scenario: &mut GameScenario) -> ProbeSet {
    probe_set_of(scenario, P0)
}

fn probe_set_of(scenario: &mut GameScenario, player: PlayerId) -> ProbeSet {
    PROBE_COLORS.map(|(_, color)| filler(scenario, player, color.as_slice()))
}

/// P0's main phase, with mana for the spells a test casts and cards to draw.
fn real_board() -> GameScenario {
    stocked(GameScenario::new(), &[P0, P1], P0)
}

fn stocked(mut scenario: GameScenario, players: &[PlayerId], caster: PlayerId) -> GameScenario {
    scenario.at_phase(Phase::PreCombatMain);
    for &player in players {
        for _ in 0..8 {
            scenario.add_real_card(player, "Island", Zone::Library, db());
        }
    }
    let units = [
        (ManaType::White, 6),
        (ManaType::Blue, 8),
        (ManaType::Black, 4),
        (ManaType::Red, 2),
        (ManaType::Green, 6),
        (ManaType::Colorless, 20),
    ]
    .into_iter()
    .flat_map(|(color, count)| {
        (0..count).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![]))
    })
    .collect();
    scenario.with_mana_pool(caster, units);
    scenario
}

fn in_hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_real_card(P0, name, Zone::Hand, db())
}

/// Start casting `spell`; [`drive`] answers what follows.
fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        })
        .expect("cast the spell");
}

/// Answer prompts until the stack is empty at priority: `target` for every
/// target or copy choice, the mutate choices that put the spell on top, and `colors` for the color prompts, in order. Returns
/// the object each color prompt was for.
fn drive(runner: &mut GameRunner, target: Option<ObjectId>, colors: &[&str]) -> Vec<ObjectId> {
    let mut asked = Vec::new();
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert_eq!(asked.len(), colors.len(), "color prompts: {asked:?}");
                return asked;
            }
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::CastingVariantChoice { options, .. } => GameAction::ChooseCastingVariant {
                index: options
                    .iter()
                    .position(|option| option.variant == CastingVariant::Mutate)
                    .expect("the mutate cost"),
            },
            WaitingFor::AlternativeCastChoice { .. } => GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            },
            WaitingFor::MutateMergeChoice { .. } => GameAction::ChooseMutateMergeSide {
                side: MergeSide::Top,
            },
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::CopyTargetChoice { .. }
            | WaitingFor::TargetSelection { .. }
            | WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: target.map(TargetRef::Object),
            },
            WaitingFor::NamedChoice { source, .. } => {
                let color = colors
                    .get(asked.len())
                    .unwrap_or_else(|| panic!("an extra prompt after {asked:?}"));
                asked.push(
                    source
                        .expect("the prompt names its source")
                        .prompt
                        .identity
                        .reference
                        .object_id,
                );
                GameAction::ChooseOption {
                    choice: color.to_string(),
                }
            }
            WaitingFor::CipherEncodeChoice { .. } => GameAction::CipherEncode { creature: None },
            WaitingFor::ScryChoice { cards, .. } | WaitingFor::SurveilChoice { cards, .. } => {
                GameAction::SelectCards { cards }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("answer the prompt");
    }
    panic!("the stack did not settle");
}

/// Cast a permanent that asks for a color as it enters.
fn enter_real(runner: &mut GameRunner, card: ObjectId, color: &str) {
    begin_cast(runner, card);
    assert_eq!(drive(runner, None, &[color]), [card]);
}

/// Cast a spell that targets `target`, and resolve it.
fn cast_at(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
    colors: &[&str],
) -> Vec<ObjectId> {
    begin_cast(runner, spell);
    drive(runner, Some(target), colors)
}

/// Cast a spell that makes one token copy of `donor`; the token chooses `color`.
fn token_copy(runner: &mut GameRunner, spell: ObjectId, donor: ObjectId, color: &str) -> ObjectId {
    let asked = cast_at(runner, spell, donor, &[color]);
    assert!(runner.state().objects[&asked[0]].is_token);
    asked[0]
}

/// `stage: name RGUC` for each source: the probe colors its cast trigger went on
/// the stack for, or `-` for none.
fn reading(
    runner: &mut GameRunner,
    stage: &str,
    probes: ProbeSet,
    sources: &[(&str, ObjectId)],
) -> Vec<String> {
    let mut letters = vec![String::new(); sources.len()];
    for (probe, (letter, _)) in probes.into_iter().zip(PROBE_COLORS) {
        let triggered = cast_probe(runner, probe);
        resolve_probe(runner, true);
        for (seen, (_, source)) in letters.iter_mut().zip(sources) {
            if triggered.contains(source) {
                seen.push(letter);
            }
        }
    }
    sources
        .iter()
        .zip(letters)
        .map(|((name, _), seen)| {
            let seen = if seen.is_empty() { "-" } else { &seen };
            format!("{stage}: {name} {seen}")
        })
        .collect()
}

/// Pass priority, with no attacks or blocks, until `done` holds while P0 has
/// priority and the stack is empty.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..120 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { player } => {
                if *player == P0 && state.stack.is_empty() && done(state) {
                    return;
                }
                GameAction::PassPriority
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("pass");
    }
    panic!("the game did not reach the wanted point");
}

/// To the next turn, past the cleanup step that ends "until end of turn".
fn end_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    pass_until(runner, |state| state.turn_number > turn);
}

/// Activate the mana ability of `source` and choose `color`.
fn make_mana(runner: &mut GameRunner, source: ObjectId, color: ManaType) {
    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(&*ability.effect, Effect::Mana { .. }))
        .expect("a mana ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: Default::default(),
        })
        .expect("activate the mana ability");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("choose the mana's color");
}

fn is_mare_copy(runner: &GameRunner, id: ObjectId) -> bool {
    let object = &runner.state().objects[&id];
    object.name == MARE && object.characteristic_set() != CharacteristicSetRef::Own
}

fn has_cast_trigger(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .trigger_definitions
        .iter_all()
        .any(|entry| entry.definition().mode == TriggerMode::SpellCast)
}

/// The game as the trusted save writes it.
fn save(runner: &mut GameRunner) -> serde_json::Value {
    runner.state_mut().capture_rng_word_pos();
    serde_json::to_value(PersistedGameState::capture(runner.state().clone())).expect("save")
}

/// Restore a trusted save, refreshing printed cards from the card data.
fn load(saved: serde_json::Value) -> GameRunner {
    let state = serde_json::from_value::<PersistedGameState>(saved)
        .expect("decode the save")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save is admissible")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("the restored game is playable");
    GameRunner::from_state(state)
}

/// The real card data and this build's parser agree about the Mare, so a test
/// that uses either reads the same abilities.
#[test]
fn diamond_mare_card_data_matches_the_parser() {
    let mut scenario = GameScenario::new();
    let parsed = scenario
        .add_creature_from_oracle(P0, MARE, 1, 3, DIAMOND_MARE)
        .id();
    let exported = scenario.add_real_card(P0, MARE, Zone::Hand, db());
    let runner = scenario.build();
    let abilities = |id: ObjectId| {
        let object = &runner.state().objects[&id];
        (
            object.base_trigger_definitions.clone(),
            object.base_replacement_definitions.clone(),
        )
    };
    assert_eq!(abilities(parsed), abilities(exported));
}

/// CR 607.2d: a mana ability gained from another card replaces the stored color,
/// not the linked choice. Agatha's Soul Cauldron gives Diamond Knight Foraging
/// Wickermaw's ability.
#[test]
fn knight_keeps_red_after_a_granted_ability_makes_blue() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // No blue mana to begin with, so the blue mana below is the ability's.
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 8],
    );
    let knight = in_hand(&mut scenario, "Diamond Knight");
    let cauldron = scenario.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db());
    let wickermaw = scenario.add_real_card(P0, "Foraging Wickermaw", Zone::Graveyard, db());
    let blue = filler(&mut scenario, P0, &[ManaColor::Blue]);
    let red = filler(&mut scenario, P0, &[ManaColor::Red]);
    let mut runner = scenario.build();
    enter_real(&mut runner, knight, "Red");

    let exile = runner.state().objects[&cauldron]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("the Cauldron's exile ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: cauldron,
            ability_index: exile,
            payment_mode: Default::default(),
        })
        .expect("activate the Cauldron");
    settle(&mut runner, Some(wickermaw), Some(knight));
    make_mana(&mut runner, knight, ManaType::Blue);
    assert_eq!(
        (
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Blue),
            stored_colors(&runner, knight),
        ),
        (1, vec![ManaColor::Blue]),
        "the ability made blue mana and replaced the stored color"
    );

    let counters = |runner: &GameRunner| {
        runner.state().objects[&knight]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let mut gained = Vec::new();
    for (color, spell) in [("blue", blue), ("red", red)] {
        let before = counters(&runner);
        cast(&mut runner, spell, true);
        gained.push((color, counters(&runner) - before));
    }
    assert_eq!(gained, [("blue", 0), ("red", 1)]);
}

/// Mirrorweave on Mare B (Green) while Mare A (Red), a Foraging Wickermaw that
/// made red mana and a Prism Ring (Red) are on the battlefield.
struct Mirrorweave {
    runner: GameRunner,
    ring: ObjectId,
    mare_a: ObjectId,
    mare_b: ObjectId,
    wickermaw: ObjectId,
    probes: [ProbeSet; 2],
}

fn mirrorweave_board() -> Mirrorweave {
    let mut scenario = real_board();
    let ring = in_hand(&mut scenario, "Prism Ring");
    let mare_a = in_hand(&mut scenario, MARE);
    let mare_b = in_hand(&mut scenario, MARE);
    let mirrorweave = in_hand(&mut scenario, "Mirrorweave");
    let wickermaw = scenario.add_real_card(P0, "Foraging Wickermaw", Zone::Battlefield, db());
    let probes = [probe_set(&mut scenario), probe_set(&mut scenario)];
    let mut runner = scenario.build();
    enter_real(&mut runner, ring, "Red");
    enter_real(&mut runner, mare_a, "Red");
    enter_real(&mut runner, mare_b, "Green");
    make_mana(&mut runner, wickermaw, ManaType::Red);
    cast_at(&mut runner, mirrorweave, mare_b, &[]);
    assert_eq!(stored_colors(&runner, wickermaw), [ManaColor::Red]);
    assert!(
        is_mare_copy(&runner, mare_a) && is_mare_copy(&runner, wickermaw),
        "reached: the other creatures are copies"
    );
    Mirrorweave {
        runner,
        ring,
        mare_a,
        mare_b,
        wickermaw,
        probes,
    }
}

/// CR 607.5a: a permanent that becomes a copy made no choice for the copied
/// ability, even when another of its abilities stored a color.
#[test]
fn mirrorweave_copy_ignores_a_stored_mana_color() {
    let mut board = mirrorweave_board();
    let seen = reading(
        &mut board.runner,
        "during Mirrorweave",
        board.probes[0],
        &[("Prism Ring", board.ring), ("Wickermaw", board.wickermaw)],
    );
    assert_eq!(
        seen,
        [
            "during Mirrorweave: Prism Ring R",
            "during Mirrorweave: Wickermaw -",
        ]
    );
}

/// CR 607.5 + CR 607.5a: while a Mare is a copy of another Mare, its answer
/// belongs to its own abilities, which do not apply. It is read again when the
/// copy effect ends.
#[test]
fn mirrorweave_copy_ignores_its_own_earlier_choice() {
    let mut board = mirrorweave_board();
    let mut seen = reading(
        &mut board.runner,
        "during Mirrorweave",
        board.probes[0],
        &[
            ("Prism Ring", board.ring),
            ("Mare A", board.mare_a),
            ("Mare B", board.mare_b),
        ],
    );
    end_turn(&mut board.runner);
    seen.extend(reading(
        &mut board.runner,
        "after cleanup",
        board.probes[1],
        &[
            ("Mare A", board.mare_a),
            ("Mare B", board.mare_b),
            ("Wickermaw", board.wickermaw),
        ],
    ));
    assert_eq!(
        seen,
        [
            "during Mirrorweave: Prism Ring R",
            "during Mirrorweave: Mare A -",
            "during Mirrorweave: Mare B G",
            "after cleanup: Mare A R",
            "after cleanup: Mare B G",
            "after cleanup: Wickermaw -",
        ],
        "claim: the target keeps its answer, and Mare A has its own back afterwards"
    );
}

/// A Mare (Red) and a Clone of it (Green).
fn clone_board() -> (GameRunner, [(&'static str, ObjectId); 2], ProbeSet) {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let clone = in_hand(&mut scenario, "Clone");
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    begin_cast(&mut runner, clone);
    assert_eq!(drive(&mut runner, Some(mare), &["Green"]), [clone]);
    assert!(is_mare_copy(&runner, clone));
    (runner, [("Mare", mare), ("Clone", clone)], probes)
}

/// CR 707.6: a permanent that enters as a copy makes its own choice.
#[test]
fn clone_reads_its_own_choice() {
    let (mut runner, sources, probes) = clone_board();
    assert_eq!(
        reading(&mut runner, "entered", probes, &sources),
        ["entered: Mare R", "entered: Clone G"]
    );
}

#[test]
fn clone_keeps_its_choice_across_a_reload() {
    let (mut runner, sources, probes) = clone_board();
    let mut runner = load(save(&mut runner));
    assert_eq!(
        reading(&mut runner, "loaded", probes, &sources),
        ["loaded: Mare R", "loaded: Clone G"]
    );
}

/// CR 707.6: a token copy is asked before it enters, in no zone.
#[test]
fn quasiduplicate_token_reads_its_own_choice() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let quasiduplicate = in_hand(&mut scenario, "Quasiduplicate");
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let token = token_copy(&mut runner, quasiduplicate, mare, "Green");
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["entered: Mare R", "entered: token G"]
    );
}

/// CR 707.6: a token that itself enters as a copy (an embalmed Vizier of Many
/// Faces) makes the copied card's choice.
#[test]
fn embalmed_copy_reads_its_own_choice() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let vizier = scenario.add_real_card(P0, "Vizier of Many Faces", Zone::Graveyard, db());
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let embalm = runner.state().objects[&vizier]
        .abilities
        .iter()
        .position(|ability| matches!(&*ability.effect, Effect::CopyTokenOf { .. }))
        .expect("the embalm ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: vizier,
            ability_index: embalm,
            payment_mode: Default::default(),
        })
        .expect("embalm Vizier of Many Faces");
    let token = drive(&mut runner, Some(mare), &["Green"])[0];
    assert!(runner.state().objects[&token].is_token && is_mare_copy(&runner, token));
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["entered: Mare R", "entered: token G"]
    );
}

/// Mutate `gemrazer` over `host`.
fn mutate_over(runner: &mut GameRunner, gemrazer: ObjectId, host: ObjectId) {
    cast_at(runner, gemrazer, host, &[]);
    let host = &runner.state().objects[&host];
    assert_eq!(host.name, "Gemrazer");
    assert!(host.merged_components.contains(&gemrazer));
}

/// CR 702.140e + CR 730.2c: a mutated Mare is the same permanent and keeps its
/// linked abilities, so it keeps the color it chose.
#[test]
fn mutated_mare_keeps_its_choice() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let gemrazer = in_hand(&mut scenario, "Gemrazer");
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    mutate_over(&mut runner, gemrazer, mare);
    assert_eq!(
        reading(&mut runner, "merged", probes, &[("Mare", mare)]),
        ["merged: Mare R"]
    );
}

/// CR 730.2c + CR 607.5: the choice survives a second mutate, also while another
/// copy effect hides the merged abilities.
#[test]
fn twice_mutated_mare_keeps_its_choice() {
    let mut scenario = real_board();
    let ring = in_hand(&mut scenario, "Prism Ring");
    let mare = in_hand(&mut scenario, MARE);
    let other = in_hand(&mut scenario, MARE);
    let gemrazers = [(); 2].map(|()| in_hand(&mut scenario, "Gemrazer"));
    let mirrorweave = in_hand(&mut scenario, "Mirrorweave");
    let probes = [(); 4].map(|()| probe_set(&mut scenario));
    let mut runner = scenario.build();
    enter_real(&mut runner, ring, "Red");
    enter_real(&mut runner, mare, "Red");
    enter_real(&mut runner, other, "Green");

    let sources = [("Prism Ring", ring), ("Mare", mare)];
    mutate_over(&mut runner, gemrazers[0], mare);
    let mut seen = reading(&mut runner, "merge 1", probes[0], &sources);
    cast_at(&mut runner, mirrorweave, other, &[]);
    assert!(is_mare_copy(&runner, mare));
    seen.extend(reading(
        &mut runner,
        "during Mirrorweave",
        probes[1],
        &sources,
    ));
    mutate_over(&mut runner, gemrazers[1], mare);
    seen.extend(reading(&mut runner, "merge 2", probes[2], &sources));
    end_turn(&mut runner);
    seen.extend(reading(&mut runner, "after cleanup", probes[3], &sources));
    assert_eq!(
        seen,
        [
            "merge 1: Prism Ring R",
            "merge 1: Mare R",
            "during Mirrorweave: Prism Ring R",
            "during Mirrorweave: Mare -",
            "merge 2: Prism Ring R",
            "merge 2: Mare R",
            "after cleanup: Prism Ring R",
            "after cleanup: Mare R",
        ]
    );
}

/// A Mare (Red) and a Stolen Identity token of it that entered while Dress Down
/// removed its abilities, so it was never asked. Dress Down has left.
fn unasked_token_board() -> (GameRunner, [(&'static str, ObjectId); 2], ProbeSet) {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let dress_down = in_hand(&mut scenario, "Dress Down");
    let stolen_identity = in_hand(&mut scenario, "Stolen Identity");
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    begin_cast(&mut runner, dress_down);
    drive(&mut runner, None, &[]);
    cast_at(&mut runner, stolen_identity, mare, &[]);
    let token = runner
        .state()
        .objects
        .values()
        .find(|object| object.is_token && object.zone == Zone::Battlefield)
        .expect("the token copy")
        .id;
    pass_until(&mut runner, |state| {
        state.objects[&dress_down].zone == Zone::Graveyard
    });
    assert!(has_cast_trigger(&runner, token));
    (runner, [("Mare", mare), ("token", token)], probes)
}

/// CR 607.5a: with no color chosen, the chosen color is undefined.
#[test]
fn token_copied_under_dress_down_never_fires() {
    let (mut runner, sources, probes) = unasked_token_board();
    assert_eq!(
        reading(&mut runner, "after Dress Down", probes, &sources),
        ["after Dress Down: Mare R", "after Dress Down: token -"]
    );
}

#[test]
fn unchosen_token_stays_silent_across_a_reload() {
    let (mut runner, sources, probes) = unasked_token_board();
    let saved = save(&mut runner);
    let token = sources[1].1;
    let record = saved
        .pointer(&format!("/state/objects/{}", token.0))
        .expect("the token is in the save")
        .get("linked_color")
        .map_or("missing".to_string(), |record| record.to_string());
    let mut seen = vec![format!("saved record: {record}")];
    let mut runner = load(saved);
    seen.extend(reading(&mut runner, "loaded", probes, &sources));
    assert_eq!(
        seen,
        [
            "saved record: \"Undefined\"",
            "loaded: Mare R",
            "loaded: token -",
        ]
    );
}

/// CR 607.2d + CR 707.6: a permanent that Mystic Reflection makes enter as a copy
/// of a Mare is asked for a color and reads its own answer.
#[test]
fn reflected_bears_are_asked_and_read_their_choice() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let reflection = in_hand(&mut scenario, "Mystic Reflection");
    let bears = in_hand(&mut scenario, "Grizzly Bears");
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    cast_at(&mut runner, reflection, mare, &[]);
    begin_cast(&mut runner, bears);
    assert_eq!(drive(&mut runner, None, &["Green"]), [bears]);
    assert!(is_mare_copy(&runner, bears));
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("Bears", bears)]
        ),
        ["entered: Mare R", "entered: Bears G"]
    );
}

/// Voice of All's protection reads the current stored color, not the linked cast
/// trigger's record.
#[test]
fn voice_of_all_protection_is_unchanged() {
    let mut scenario = real_board();
    let voice = in_hand(&mut scenario, "Voice of All");
    let bolt = in_hand(&mut scenario, "Lightning Bolt");
    let blade = in_hand(&mut scenario, "Doom Blade");
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Battlefield, db());
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
    let mut runner = scenario.build();
    enter_real(&mut runner, voice, "Red");

    let mut seen = Vec::new();
    for (name, spell) in [("Lightning Bolt", bolt), ("Doom Blade", blade)] {
        let mut branch = GameRunner::from_state(runner.state().clone());
        let card_id = branch.state().objects[&spell].card_id;
        branch
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: Vec::new(),
                payment_mode: Default::default(),
            })
            .expect("cast the spell");
        let WaitingFor::TargetSelection { target_slots, .. } = &branch.state().waiting_for else {
            panic!("expected a target choice: {:?}", branch.state().waiting_for);
        };
        seen.push((
            name,
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(voice)),
        ));
    }

    // P0's next turn, so that Voice of All can attack.
    let turn = runner.state().turn_number;
    pass_until(&mut runner, |state| {
        state.turn_number == turn + 2 && state.phase == Phase::PreCombatMain
    });
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to combat");
    }
    runner
        .declare_attackers(&[(voice, AttackTarget::Player(P1))])
        .expect("attack with Voice of All");
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to blocks");
    }
    for (name, blocker) in [("Shivan Dragon", dragon), ("Serra Angel", angel)] {
        let mut branch = GameRunner::from_state(runner.state().clone());
        seen.push((name, branch.declare_blockers(&[(blocker, voice)]).is_ok()));
    }
    assert_eq!(
        seen,
        [
            ("Lightning Bolt", false),
            ("Doom Blade", true),
            ("Shivan Dragon", false),
            ("Serra Angel", true),
        ]
    );
}

/// CR 732.2a: a loop shortcut is certified only if applying its recorded commands
/// gives the state that playing it out gave. The journaled birth of a token copy
/// does not carry the color its controller chose, so that comparison must see it.
#[test]
fn replayed_quasiduplicate_birth_is_not_the_performed_one() {
    let differs = |original: &str, colors: &[&str]| {
        let mut scenario = real_board();
        let donor = in_hand(&mut scenario, original);
        let quasiduplicate = in_hand(&mut scenario, "Quasiduplicate");
        let mut runner = scenario.build();
        drop(runner.cast(donor).commit());
        drive(&mut runner, None, &colors[..colors.len() / 2]);
        drop(runner.cast(quasiduplicate).target_object(donor).commit());
        let before = runner.state().clone();
        drive(&mut runner, Some(donor), &colors[colors.len() / 2..]);
        let performed = runner.state().clone();
        let (token, birth) = performed
            .resolved_rules_journal
            .entries()
            .iter()
            .skip(before.resolved_rules_journal.entries().len())
            .find_map(|entry| match entry.command.clone() {
                Some(ResolvedRulesCommand::TokenCreation(birth)) => {
                    Some((birth.object.object_id, birth))
                }
                _ => None,
            })
            .expect("the token's birth is journaled");
        let mut replay = before;
        apply_resolved_token_creation(&mut replay, &birth).expect("the birth replays");
        let mut replayed = performed.clone();
        replayed
            .objects
            .insert(token, replay.objects[&token].clone());
        repetition_state_diff(&replayed, &performed)
            .into_iter()
            .map(|field| field.to_string())
            .any(|field| field == "objects.*.linked_color")
    };
    assert_eq!(
        [
            (MARE, differs(MARE, &["Red", "Green"])),
            ("Grizzly Bears", differs("Grizzly Bears", &[])),
        ],
        [(MARE, true), ("Grizzly Bears", false)]
    );
}

// ---------------------------------------------------------------------------
// Paths that must not be worse than ignoring the color: effects that copy "each
// other" creature, token copies that enter with counters, and conjured cards.
// A `reached:` assertion shows that the case was set up; a `claim:` assertion is
// what the test is for.
// ---------------------------------------------------------------------------

const P2: PlayerId = PlayerId(2);

const LOKI: &str = "{U}, {T}: Choose target creature you control. Each creature you control other \
than the chosen creature becomes a copy of that creature until end of turn, except it isn't \
legendary. Activate only as a sorcery.";
const PROTOTYPE_X8: &str = "This spell costs {2} less to cast for each creature card in your \
graveyard.\n\
Whenever another creature you control enters, if you cast it, sacrifice it. If you do, conjure a \
duplicate of it onto the battlefield. The duplicate perpetually becomes a Robot artifact in \
addition to its other types.";

/// CR 608.2c: in a three-player game "each other creature" is every player's,
/// and still not the target.
#[test]
fn mirrorweave_leaves_its_target_alone_with_three_players() {
    let mut scenario = stocked(GameScenario::new_n_player(3, 42), &[P0, P1, P2], P0);
    let mare_a = in_hand(&mut scenario, MARE);
    let mare_b = in_hand(&mut scenario, MARE);
    let mirrorweave = in_hand(&mut scenario, "Mirrorweave");
    let bears = [P1, P2]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db()));
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare_a, "Red");
    enter_real(&mut runner, mare_b, "Green");
    cast_at(&mut runner, mirrorweave, mare_b, &[]);
    assert_eq!(
        [mare_a, bears[0], bears[1]].map(|id| is_mare_copy(&runner, id)),
        [true; 3],
        "reached: every other creature is a copy"
    );
    let target_is_copy = is_mare_copy(&runner, mare_b);
    let seen = reading(
        &mut runner,
        "during",
        probes,
        &[("Mare A", mare_a), ("Mare B", mare_b)],
    );
    assert_eq!(
        (target_is_copy, seen),
        (
            false,
            vec!["during: Mare A -".to_string(), "during: Mare B G".into()]
        ),
        "claim: the target is no copy and keeps its answer"
    );
}

/// CR 707.2: "Each nonland permanent you control" has no "other", so the target
/// becomes a copy too. Its choice belongs to the abilities the copy replaced.
#[test]
fn mirrorform_still_copies_its_target() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let mirrorform = in_hand(&mut scenario, "Mirrorform");
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Green");
    cast_at(&mut runner, mirrorform, mare, &[]);
    assert!(
        is_mare_copy(&runner, bears),
        "reached: the other permanent is a copy"
    );
    assert!(
        is_mare_copy(&runner, mare),
        "claim: the target is a copy too"
    );
}

fn activate(runner: &mut GameRunner, source: ObjectId, is_wanted: impl Fn(&Effect) -> bool) {
    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| is_wanted(&ability.effect))
        .expect("the ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: Default::default(),
        })
        .expect("activate the ability");
}

/// CR 608.2c: "other than the chosen creature" leaves the chosen Mare its own
/// answer.
#[test]
fn loki_leaves_the_chosen_creature_alone() {
    let mut scenario = real_board();
    let mare_a = in_hand(&mut scenario, MARE);
    let mare_b = in_hand(&mut scenario, MARE);
    let loki = scenario
        .add_creature_from_oracle(P0, "Loki, Lord of Misrule", 3, 3, LOKI)
        .as_legendary()
        .id();
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare_a, "Red");
    enter_real(&mut runner, mare_b, "Green");
    activate(&mut runner, loki, |effect| {
        matches!(effect, Effect::TargetOnly { .. })
    });
    drive(&mut runner, Some(mare_b), &[]);
    assert_eq!(
        (
            runner.state().objects[&loki].tapped,
            [mare_a, loki].map(|id| is_mare_copy(&runner, id)),
        ),
        (true, [true; 2]),
        "reached: Loki's cost is paid and the other creatures are copies"
    );
    let chosen_is_copy = is_mare_copy(&runner, mare_b);
    let seen = reading(
        &mut runner,
        "during",
        probes,
        &[("Mare A", mare_a), ("Loki", loki), ("Mare B", mare_b)],
    );
    assert_eq!(
        (chosen_is_copy, seen),
        (
            false,
            vec![
                "during: Mare A -".to_string(),
                "during: Loki -".into(),
                "during: Mare B G".into(),
            ]
        ),
        "claim: the chosen creature is no copy and keeps its answer"
    );
}

/// Copy `mare` with Littjara Mirrorlake, up to the token's color prompt or an
/// empty stack. The land enters tapped, so it is untapped first, as it is a turn
/// later. The cost is paid and a token is on the battlefield afterwards.
fn copy_with_mirrorlake(runner: &mut GameRunner, lake: ObjectId, mare: ObjectId) {
    let player = runner.state().objects[&lake].controller;
    let mana = |runner: &GameRunner| {
        let players = &runner.state().players;
        let player = players.iter().find(|entry| entry.id == player);
        player.expect("the lake's controller").mana_pool.total()
    };
    let before = mana(runner);
    untap(runner, lake);
    activate(runner, lake, |effect| {
        matches!(effect, Effect::CopyTokenOf { .. })
    });
    play_on(runner, mare, &mut Vec::new());
    assert_eq!(
        (
            before - mana(runner),
            runner.state().objects[&lake].zone,
            token_count(runner) > 0,
        ),
        (5, Zone::Graveyard, true),
        "reached: mana paid, Mirrorlake sacrificed, a token on the battlefield"
    );
}

fn untap(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("the permanent")
        .tapped = false;
}

/// Pass, or choose `target`, up to a color prompt or an empty stack. Every
/// action taken is added to `log`.
fn play_on(runner: &mut GameRunner, target: ObjectId, log: &mut Vec<(PlayerId, GameAction)>) {
    for _ in 0..40 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::NamedChoice { .. } => return,
            WaitingFor::Priority { .. } if state.stack.is_empty() => return,
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        let actor = state.waiting_for.acting_player().expect("a player to act");
        runner.act(action.clone()).expect("play on");
        log.push((actor, action));
    }
    panic!("no color prompt and no empty stack");
}

/// The open color prompt, if there is one: who is asked, and for which object.
fn color_prompt(runner: &GameRunner) -> Option<(PlayerId, ObjectId)> {
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player,
            source: Some(source),
            ..
        } => Some((*player, source.prompt.identity.reference.object_id)),
        _ => None,
    }
}

fn choose(runner: &mut GameRunner, color: &str) {
    runner
        .act(GameAction::ChooseOption {
            choice: color.to_string(),
        })
        .expect("choose the color");
}

fn growth(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn token_count(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].is_token)
        .count()
}

/// CR 614.12a + CR 707.6: Littjara Mirrorlake's token enters with a counter, and
/// still chooses its own color first. The cost is paid once, and the token enters
/// once.
#[test]
fn mirrorlake_token_chooses_a_color_and_enters_once() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let lake = scenario.add_real_card(P0, "Littjara Mirrorlake", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Soul Warden", Zone::Battlefield, db());
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let (life, mana) = (runner.life(P0), runner.state().players[0].mana_pool.total());
    copy_with_mirrorlake(&mut runner, lake, mare);
    let token = only_token(&runner);
    assert_eq!(
        color_prompt(&runner),
        Some((P0, token)),
        "claim: the token's controller is asked for its color"
    );
    choose(&mut runner, "Green");
    assert_eq!(drive(&mut runner, None, &[]), []);
    let facts = (
        token_count(&runner),
        growth(&runner, token),
        runner.life(P0) - life,
        mana - runner.state().players[0].mana_pool.total(),
    );
    assert_eq!(
        facts,
        (1, 1, 1, 5),
        "claim: one token, one counter, one Soul Warden life, five mana"
    );
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["entered: Mare R", "entered: token G"],
        "claim: the token reads its own answer"
    );
}

/// Two tokens choose one after the other. The game is saved and loaded at each
/// prompt.
#[test]
fn doubled_mirrorlake_tokens_choose_in_turn_across_reloads() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let lake = scenario.add_real_card(P0, "Littjara Mirrorlake", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Soul Warden", Zone::Battlefield, db());
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let life = runner.life(P0);
    copy_with_mirrorlake(&mut runner, lake, mare);

    let mut tokens = Vec::new();
    for color in ["Green", "Blue"] {
        runner = load(save(&mut runner));
        let prompt = color_prompt(&runner);
        assert_eq!(
            prompt.map(|(player, _)| player),
            Some(P0),
            "claim: P0 is asked for {color}"
        );
        tokens.extend(prompt.map(|(_, token)| token));
        choose(&mut runner, color);
    }
    assert_eq!(drive(&mut runner, None, &[]), []);
    let [first, second] = tokens[..] else {
        panic!("two prompts: {tokens:?}");
    };
    assert_ne!(first, second, "claim: each token is asked for");
    assert_eq!(
        (
            token_count(&runner),
            growth(&runner, first),
            growth(&runner, second),
            runner.life(P0) - life,
        ),
        (2, 1, 1, 2),
        "claim: two tokens, a counter on each, two Soul Warden life"
    );
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("first", first), ("second", second)]
        ),
        ["entered: Mare R", "entered: first G", "entered: second U"],
        "claim: each token reads its own answer"
    );
}

/// CR 109.5: the token's controller chooses, here the second of three players.
#[test]
fn mirrorlake_asks_the_tokens_controller_with_three_players() {
    let mut scenario = stocked(GameScenario::new_n_player(3, 42), &[P0, P1, P2], P1);
    let mare = scenario.add_real_card(P1, MARE, Zone::Hand, db());
    let lake = scenario.add_real_card(P1, "Littjara Mirrorlake", Zone::Battlefield, db());
    let probes = probe_set_of(&mut scenario, P1);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    enter_real(&mut runner, mare, "Red");
    copy_with_mirrorlake(&mut runner, lake, mare);
    let token = only_token(&runner);
    assert_eq!(
        color_prompt(&runner),
        Some((P1, token)),
        "claim: the token's controller is asked for its color"
    );
    choose(&mut runner, "Green");
    assert_eq!(drive(&mut runner, None, &[]), []);
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["entered: Mare R", "entered: token G"],
        "claim: the token reads its own answer"
    );
}

/// CR 614.12 + CR 607.5a: under Dress Down the token has no choice to make, and
/// then no chosen color.
#[test]
fn mirrorlake_token_under_dress_down_is_not_asked() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let dress_down = in_hand(&mut scenario, "Dress Down");
    let lake = scenario.add_real_card(P0, "Littjara Mirrorlake", Zone::Battlefield, db());
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    begin_cast(&mut runner, dress_down);
    drive(&mut runner, None, &[]);
    copy_with_mirrorlake(&mut runner, lake, mare);
    let token = only_token(&runner);
    assert!(
        !has_cast_trigger(&runner, token),
        "reached: Dress Down removes the token's abilities"
    );
    assert_eq!(color_prompt(&runner), None, "claim: no color prompt");
    pass_until(&mut runner, |state| {
        state.objects[&dress_down].zone == Zone::Graveyard
    });
    assert!(
        has_cast_trigger(&runner, token),
        "reached: the token has its abilities again"
    );
    assert_eq!(
        reading(
            &mut runner,
            "after Dress Down",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["after Dress Down: Mare R", "after Dress Down: token -"],
        "claim: the token stays silent"
    );
}

fn only_token(runner: &GameRunner) -> ObjectId {
    let state = runner.state();
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token)
        .collect();
    assert_eq!(tokens.len(), 1, "reached: one token");
    tokens[0]
}

/// A recording made before the token was asked has no answer for the prompt, so
/// playback stops there and says why. A current one plays through, and so does an
/// old one whose color prompt already existed (Quasiduplicate).
#[test]
fn an_old_recording_stops_at_the_new_color_prompt() {
    let outcome = |with_mirrorlake: bool, version: u32| {
        let mut scenario = real_board();
        let mare = in_hand(&mut scenario, MARE);
        let quasiduplicate = in_hand(&mut scenario, "Quasiduplicate");
        let lake = scenario.add_real_card(P0, "Littjara Mirrorlake", Zone::Battlefield, db());
        let mut runner = scenario.build();
        enter_real(&mut runner, mare, "Red");
        untap(&mut runner, lake);
        let checkpoint = runner.state().clone();

        let first = if with_mirrorlake {
            GameAction::ActivateAbility {
                source_id: lake,
                ability_index: runner.state().objects[&lake]
                    .abilities
                    .iter()
                    .position(|ability| matches!(&*ability.effect, Effect::CopyTokenOf { .. }))
                    .expect("the copy ability"),
                payment_mode: Default::default(),
            }
        } else {
            GameAction::CastSpell {
                object_id: quasiduplicate,
                card_id: runner.state().objects[&quasiduplicate].card_id,
                targets: Vec::new(),
                payment_mode: Default::default(),
            }
        };
        runner.act(first.clone()).expect("start the copy");
        let mut played = vec![(P0, first)];
        play_on(&mut runner, mare, &mut played);
        let prompt_step = played.len() - 1;
        let Some((P0, token)) = color_prompt(&runner) else {
            panic!("reached: the recorded game asks P0 for the color");
        };
        choose(&mut runner, "Green");
        played.push((
            P0,
            GameAction::ChooseOption {
                choice: "Green".to_string(),
            },
        ));

        let mut log = ReplayLog::new(ReplayHeader {
            format_config: checkpoint.format_config.clone(),
            match_config: checkpoint.match_config,
            player_count: 2,
            first_player: Some(0),
            seed: 42,
            deck_data: None,
            accepted_registrations: None,
        });
        log.format_version = Some(version);
        for (actor, action) in played {
            log.push_action(actor, action);
        }
        let mut player = ReplayPlayer::from_test_checkpoint(log, checkpoint);
        let end = player.len();
        let outcome = match player.seek(end) {
            Ok(state) => format!("{:?}", state.objects[&token].chosen_color()),
            Err(ReplayError::Desync { index, message }) => {
                assert_eq!(index as usize, prompt_step, "claim: it stops there");
                assert!(
                    message.contains("choosing its color"),
                    "claim: it says why: {message}"
                );
                "stopped at the prompt".to_string()
            }
            Err(other) => panic!("{other}"),
        };
        outcome
    };
    assert_eq!(
        [
            outcome(true, EQUIP_NUMBERING_FORMAT_VERSION - 1),
            outcome(true, PLACED_COPY_COLOR_FORMAT_VERSION - 1),
            outcome(true, REPLAY_FORMAT_VERSION),
            outcome(false, PLACED_COPY_COLOR_FORMAT_VERSION - 1),
        ],
        [
            "stopped at the prompt",
            "stopped at the prompt",
            "Some(Green)",
            "Some(Green)"
        ],
        "claim: Mirrorlake before the equip format, Mirrorlake from the last format \
         before this one, current Mirrorlake, old Quasiduplicate"
    );
}

/// The one Diamond Mare on the battlefield besides `original`.
fn conjured_mare(runner: &GameRunner, original: ObjectId) -> ObjectId {
    let state = runner.state();
    assert_eq!(
        state.objects[&original].zone,
        Zone::Graveyard,
        "reached: the original is sacrificed"
    );
    let mares: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| *id != original && state.objects[id].name == MARE)
        .collect();
    assert_eq!(mares.len(), 1, "reached: one conjured Mare");
    mares[0]
}

/// A conjured card is not asked for a color yet. Until it is, its trigger ignores
/// the color instead of going silent, also after a reload.
#[test]
fn conjured_mare_that_was_not_asked_fires_on_every_color() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    scenario.add_creature_from_oracle(P0, "Prototype X-8", 8, 8, PROTOTYPE_X8);
    let probes = [probe_set(&mut scenario), probe_set(&mut scenario)];
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let conjured = conjured_mare(&runner, mare);
    assert!(
        has_cast_trigger(&runner, conjured),
        "reached: the conjured Mare has its trigger"
    );
    let sources = [("conjured Mare", conjured)];
    let mut seen = reading(&mut runner, "conjured", probes[0], &sources);
    let mut runner = load(save(&mut runner));
    seen.extend(reading(&mut runner, "loaded", probes[1], &sources));
    assert_eq!(
        seen,
        ["conjured: conjured Mare RGUC", "loaded: conjured Mare RGUC"],
        "claim: the trigger ignores the color"
    );
}

/// CR 607.5a: a Mare conjured while Dress Down removes its abilities owed no
/// choice, so its color is undefined and it stays silent. Dress Down is cast in
/// response to Prototype X-8's trigger.
#[test]
fn mare_conjured_under_dress_down_never_fires() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let dress_down = in_hand(&mut scenario, "Dress Down");
    scenario.add_creature_from_oracle(P0, "Prototype X-8", 8, 8, PROTOTYPE_X8);
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    begin_cast(&mut runner, mare);
    play_on(&mut runner, mare, &mut Vec::new());
    choose(&mut runner, "Red");
    assert_eq!(runner.state().stack.len(), 1, "reached: X-8's trigger");
    begin_cast(&mut runner, dress_down);
    drive(&mut runner, None, &[]);
    let conjured = conjured_mare(&runner, mare);
    assert!(
        !has_cast_trigger(&runner, conjured),
        "reached: Dress Down removes the conjured Mare's abilities"
    );
    pass_until(&mut runner, |state| {
        state.objects[&dress_down].zone == Zone::Graveyard
    });
    assert!(
        has_cast_trigger(&runner, conjured),
        "reached: the conjured Mare has its abilities again"
    );
    assert_eq!(
        reading(
            &mut runner,
            "after Dress Down",
            probes,
            &[("conjured Mare", conjured)]
        ),
        ["after Dress Down: conjured Mare -"],
        "claim: the conjured Mare stays silent"
    );
}

/// Control: counters another permanent adds ride the token's own entry, which
/// already asked for the color before Mirrorlake's token did.
#[test]
fn quasiduplicate_token_with_grumgully_chooses_a_color() {
    let mut scenario = real_board();
    let mare = in_hand(&mut scenario, MARE);
    let quasiduplicate = in_hand(&mut scenario, "Quasiduplicate");
    scenario.add_real_card(P0, "Grumgully, the Generous", Zone::Battlefield, db());
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    enter_real(&mut runner, mare, "Red");
    let token = token_copy(&mut runner, quasiduplicate, mare, "Green");
    assert_eq!(growth(&runner, token), 1, "reached: Grumgully's counter");
    assert_eq!(
        reading(
            &mut runner,
            "entered",
            probes,
            &[("Mare", mare), ("token", token)]
        ),
        ["entered: Mare R", "entered: token G"]
    );
}

// ---------------------------------------------------------------------------
// Games saved before `GameObject::linked_color` existed. The saves were written
// by b1d2182a0a (see their `.provenance` files); there every one of these
// permanents triggers on a spell of any color, and it keeps doing so.
// ---------------------------------------------------------------------------

const OLD_BOARD: &[u8] =
    include_bytes!("../fixtures/legacy_saves/b1d2182a0a/chosen_color_board.json.gz");
const OLD_RITE_BATCH: &[u8] =
    include_bytes!("../fixtures/legacy_saves/b1d2182a0a/chosen_color_rite_batch.json.gz");

fn load_old(save: &[u8]) -> GameRunner {
    let json =
        serde_json::from_reader(flate2::read::GzDecoder::new(save)).expect("the save is JSON");
    load(json)
}

fn find(runner: &GameRunner, what: &str, wanted: impl Fn(&GameObject) -> bool) -> ObjectId {
    let found: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| wanted(object))
        .map(|object| object.id)
        .collect();
    assert_eq!(found.len(), 1, "exactly one {what}: {found:?}");
    found[0]
}

fn saved_probes(runner: &GameRunner) -> ProbeSet {
    PROBE_COLORS.map(|(_, color)| {
        find(runner, "probe", |object| {
            object.zone == Zone::Hand
                && object.name == "Filler"
                && object.color == color.into_iter().collect::<Vec<_>>()
        })
    })
}

/// P0 controls a Mare (Red), a Clone of it (Green), a Quasiduplicate token of it
/// (Blue) and Koh, the Face Stealer, who exiled another Mare. Quasiduplicate is
/// in hand.
struct OldBoard {
    runner: GameRunner,
    mare: ObjectId,
    clone: ObjectId,
    token: ObjectId,
    koh: ObjectId,
    exiled_mare: ObjectId,
    quasiduplicate: ObjectId,
    probes: ProbeSet,
}

fn old_board() -> OldBoard {
    let runner = load_old(OLD_BOARD);
    let on_battlefield = |object: &GameObject| object.zone == Zone::Battlefield;
    let own = |object: &GameObject| object.characteristic_set() == CharacteristicSetRef::Own;
    OldBoard {
        mare: find(&runner, "Mare", |object| {
            on_battlefield(object) && object.name == MARE && !object.is_token && own(object)
        }),
        clone: find(&runner, "Clone", |object| {
            on_battlefield(object) && object.name == MARE && !own(object)
        }),
        token: find(&runner, "token", |object| {
            on_battlefield(object) && object.is_token
        }),
        koh: find(&runner, "Koh", |object| {
            object.name == "Koh, the Face Stealer"
        }),
        exiled_mare: find(&runner, "exiled Mare", |object| {
            object.zone == Zone::Exile && object.name == MARE
        }),
        quasiduplicate: find(&runner, "Quasiduplicate", |object| {
            object.zone == Zone::Hand && object.name == "Quasiduplicate"
        }),
        probes: saved_probes(&runner),
        runner,
    }
}

/// Compatibility, not a rules reading: the old permanents behave as before.
#[test]
fn old_save_permanents_fire_on_every_color() {
    let mut old = old_board();
    assert_eq!(
        reading(
            &mut old.runner,
            "loaded",
            old.probes,
            &[
                ("Mare", old.mare),
                ("Clone", old.clone),
                ("token", old.token),
                ("Koh", old.koh),
            ]
        ),
        [
            "loaded: Mare RGUC",
            "loaded: Clone RGUC",
            "loaded: token RGUC",
            "loaded: Koh -",
        ]
    );
}

/// Compatibility: a trigger that an old permanent gains after loading also
/// ignores the color, as it did before.
#[test]
fn old_koh_gaining_the_trigger_fires_on_every_color() {
    let mut old = old_board();
    old.runner
        .act(GameAction::ActivateAbility {
            source_id: old.koh,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("pay 1 life");
    settle(&mut old.runner, None, Some(old.exiled_mare));
    assert_eq!(
        reading(
            &mut old.runner,
            "gained",
            old.probes,
            &[("Mare", old.mare), ("Koh", old.koh)]
        ),
        ["gained: Mare RGUC", "gained: Koh RGUC"]
    );
}

/// CR 707.6: loading refreshes the printed Mare's abilities, so a copy made
/// after loading reads its own choice.
#[test]
fn new_token_of_an_old_printed_mare_reads_its_choice() {
    let mut old = old_board();
    let token = token_copy(&mut old.runner, old.quasiduplicate, old.mare, "Green");
    assert_eq!(
        reading(
            &mut old.runner,
            "copied",
            old.probes,
            &[("old Mare", old.mare), ("new token", token)]
        ),
        ["copied: old Mare RGUC", "copied: new token G"]
    );
}

/// Known limit: the saved copy holds the old ability, which does not name the
/// color, and a new copy of it receives that ability.
#[test]
fn new_token_of_an_old_clone_is_as_on_main() {
    let mut old = old_board();
    let token = token_copy(&mut old.runner, old.quasiduplicate, old.clone, "Green");
    assert_eq!(
        reading(
            &mut old.runner,
            "copied",
            old.probes,
            &[("old Clone", old.clone), ("new token", token)]
        ),
        ["copied: old Clone RGUC", "copied: new token RGUC"]
    );
}

/// Known limit, as for the old Clone.
#[test]
fn new_token_of_an_old_token_is_as_on_main() {
    let mut old = old_board();
    let token = token_copy(&mut old.runner, old.quasiduplicate, old.token, "Green");
    assert_eq!(
        reading(
            &mut old.runner,
            "copied",
            old.probes,
            &[("old token", old.token), ("new token", token)]
        ),
        ["copied: old token RGUC", "copied: new token RGUC"]
    );
}

/// Known limit: a game saved while a kicked Rite of Replication was making its
/// tokens finishes them from the saved copy, which holds the old ability.
#[test]
fn tokens_of_a_saved_copy_batch_are_as_on_main() {
    let mut runner = load_old(OLD_RITE_BATCH);
    let probes = saved_probes(&runner);
    let mare = find(&runner, "Mare", |object| {
        object.name == MARE && !object.is_token
    });
    let tokens = drive(
        &mut runner,
        None,
        &["Green", "Blue", "Red", "White", "Black"],
    );
    let names = [
        "token Green",
        "token Blue",
        "token Red",
        "token White",
        "token Black",
    ];
    let sources: Vec<_> = [("Mare", mare)]
        .into_iter()
        .chain(names.into_iter().zip(tokens))
        .collect();
    assert_eq!(
        reading(&mut runner, "finished", probes, &sources),
        [
            "finished: Mare RGUC",
            "finished: token Green RGUC",
            "finished: token Blue RGUC",
            "finished: token Red RGUC",
            "finished: token White RGUC",
            "finished: token Black RGUC",
        ]
    );
}

// ---------------------------------------------------------------------------
// Mirror Match copying an attacking Diamond Mare and a second attacker: one
// creation event, two tokens, and the Mare token asks for its color on the way.
// ---------------------------------------------------------------------------

/// P1 casts Diamond Mare (Blue) and Phyrexian Walker in the given order, attacks
/// P0 with both on a later turn, and P0 casts Mirror Match in the declare
/// blockers step. The order on the battlefield is the order the copies are made.
fn mirror_match_copies_an_attacking_mare(mare_first: bool) {
    let mut scenario = stocked(GameScenario::new(), &[P0, P1], P1);
    let mare = scenario.add_real_card(P1, MARE, Zone::Hand, db());
    let walker = scenario.add_real_card(P1, "Phyrexian Walker", Zone::Hand, db());
    let mirror = scenario.add_real_card(P0, "Mirror Match", Zone::Hand, db());
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let probes = probe_set(&mut scenario);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    let order = if mare_first {
        [mare, walker]
    } else {
        [walker, mare]
    };
    for card in order {
        if card == mare {
            enter_real(&mut runner, mare, "Blue");
        } else {
            begin_cast(&mut runner, walker);
            assert_eq!(drive(&mut runner, None, &[]), []);
        }
    }
    let cast_turn = runner.state().turn_number;
    pass_until(&mut runner, |state| state.turn_number > cast_turn + 1);
    assert_eq!(runner.state().active_player, P1, "reached: P1's next turn");
    runner.advance_to_combat();
    runner
        .declare_attackers(&order.map(|id| (id, AttackTarget::Player(P0))))
        .expect("reached: P1 attacks P0 with both");
    pass_until(&mut runner, |state| state.phase == Phase::DeclareBlockers);
    let on_battlefield: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| order.contains(id))
        .collect();
    assert_eq!(on_battlefield, order, "reached: battlefield order");
    let attacking: Vec<(ObjectId, PlayerId)> = runner
        .state()
        .combat
        .as_ref()
        .expect("reached: combat")
        .attackers
        .iter()
        .map(|info| (info.object_id, info.defending_player))
        .collect();
    assert_eq!(
        attacking,
        order.map(|id| (id, P0)),
        "reached: both attack P0"
    );

    for &island in &islands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: island,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .expect("tap an Island");
    }
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        6,
        "reached: six mana"
    );
    begin_cast(&mut runner, mirror);
    assert_eq!(
        (
            runner.state().stack.len(),
            runner.state().objects[&mirror].zone,
            runner.state().players[0].mana_pool.total(),
        ),
        (1, Zone::Stack, 0),
        "reached: Mirror Match is cast and paid"
    );
    assert_eq!(token_count(&runner), 0, "reached: no token yet");

    let mut events = Vec::new();
    let mut prompts = Vec::new();
    for _ in 0..40 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::NamedChoice { .. } => {
                prompts.push(color_prompt(&runner).expect("claim: the prompt names its source"));
                GameAction::ChooseOption {
                    choice: "Green".to_string(),
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("claim: no other prompt, got {other:?}"),
        };
        events.extend(runner.act(action).expect("claim: resolve").events);
    }
    assert_eq!(
        (
            runner.state().phase,
            runner.state().stack.len(),
            runner.state().resolution_stack.is_empty(),
            runner.state().objects[&mirror].zone,
        ),
        (Phase::DeclareBlockers, 0, true, Zone::Graveyard),
        "claim: Mirror Match finishes resolving"
    );

    let tokens: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    let copy_of = |name: &str| {
        let found: Vec<ObjectId> = tokens
            .iter()
            .copied()
            .filter(|id| runner.state().objects[id].name == name)
            .collect();
        assert_eq!(found.len(), 1, "claim: one {name} token, tokens {tokens:?}");
        found[0]
    };
    let mare_token = copy_of(MARE);
    let walker_token = copy_of("Phyrexian Walker");
    assert_eq!(tokens.len(), 2, "claim: two tokens and no more");
    assert_eq!(
        [mare_token, walker_token].map(|id| runner.state().objects[&id].controller),
        [P0, P0],
        "claim: P0 controls both"
    );
    assert_eq!(
        prompts,
        [(P0, mare_token)],
        "claim: one color prompt, to the Mare token's controller"
    );

    let mut created: Vec<ObjectId> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    let mut entered: Vec<ObjectId> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } => Some(*object_id),
            _ => None,
        })
        .collect();
    created.sort();
    entered.sort();
    let mut expected = tokens.clone();
    expected.sort();
    assert_eq!(created, expected, "claim: each token is created once");
    assert_eq!(entered, expected, "claim: each token enters once");

    let combat = runner.state().combat.as_ref().expect("claim: combat");
    for (token, attacker) in [(mare_token, mare), (walker_token, walker)] {
        assert_eq!(
            (
                combat.blocker_to_attacker.get(&token).cloned(),
                combat.blocker_assignments.get(&attacker).cloned(),
            ),
            (Some(vec![attacker]), Some(vec![token])),
            "claim: each token blocks the creature it copies"
        );
    }
    assert_eq!(combat.blocker_to_attacker.len(), 2, "claim: two blockers");

    assert_eq!(
        reading(&mut runner, "blocking", probes, &[("token", mare_token)]),
        ["blocking: token G"],
        "claim: the Mare token fires only on its own color"
    );
    assert_eq!(
        runner.state().phase,
        Phase::DeclareBlockers,
        "reached: still in the declare blockers step"
    );

    pass_until(&mut runner, |state| state.phase == Phase::PostCombatMain);
    assert_eq!(
        token_count(&runner),
        0,
        "claim: both tokens are exiled at end of combat"
    );
}

#[test]
fn mirror_match_mare_first_attacker_both_copies_block() {
    mirror_match_copies_an_attacking_mare(true);
}

#[test]
fn mirror_match_mare_second_attacker_both_copies_block() {
    mirror_match_copies_an_attacking_mare(false);
}

// ---------------------------------------------------------------------------
// A player leaves a three-player game while a token copy waits for its color.
// ---------------------------------------------------------------------------

/// P1's main phase with a Mare that chose red, P2 with a Soul Warden, and one
/// free spell in each other player's hand. `cards` are added for their players.
struct ColorPromptBoard {
    runner: GameRunner,
    mare: ObjectId,
    cards: Vec<ObjectId>,
    p0_spell: ObjectId,
    p2_spell: ObjectId,
}

fn color_prompt_board(cards: &[(PlayerId, &str, Zone)]) -> ColorPromptBoard {
    let mut scenario = stocked(GameScenario::new_n_player(3, 42), &[P0, P1, P2], P1);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
    );
    let mare = scenario.add_real_card(P1, MARE, Zone::Hand, db());
    scenario.add_real_card(P2, "Soul Warden", Zone::Battlefield, db());
    let cards = cards
        .iter()
        .map(|&(player, name, zone)| scenario.add_real_card(player, name, zone, db()))
        .collect();
    let p0_spell = filler(&mut scenario, P0, &[]);
    let p2_spell = filler(&mut scenario, P2, &[]);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    enter_real(&mut runner, mare, "Red");
    ColorPromptBoard {
        runner,
        mare,
        cards,
        p0_spell,
        p2_spell,
    }
}

/// P0 casts Saw in Half on P1's Mare, up to the first token's color prompt.
fn saw_in_half_board() -> ColorPromptBoard {
    let mut board = color_prompt_board(&[(P0, "Saw in Half", Zone::Hand)]);
    let runner = &mut board.runner;
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ) {
        runner.act(GameAction::PassPriority).expect("pass to P0");
    }
    begin_cast(runner, board.cards[0]);
    play_on(runner, board.mare, &mut Vec::new());
    board
}

/// The token whose color P1 is asked for.
fn asked_token(runner: &GameRunner) -> ObjectId {
    let (player, token) = color_prompt(runner)
        .unwrap_or_else(|| panic!("reached: a prompt, got {}", runner.waiting_for_kind()));
    assert_eq!(player, P1, "reached: P1 is asked");
    token
}

/// P1 leaves at the open prompt. No token, resolution frame or parked entry is left
/// over, and the other two finish P1's turn and play the next two. Returns the life
/// P2's Soul Warden gained.
fn p1_leaves_and_the_others_play_on(board: &mut ColorPromptBoard) -> i32 {
    let runner = &mut board.runner;
    let life = runner.life(P2);
    let pending = asked_token(runner);
    let events = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede at the color prompt")
        .events;
    let moved = events.iter().any(
        |event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == pending),
    );
    assert!(!moved, "claim: a token that never entered does not leave");
    let state = runner.state();
    assert_eq!(state.resolution_stack.iter().count(), 0, "claim: no frame");
    assert!(
        state.resolving_stack_entry.is_none(),
        "claim: nothing is resolving"
    );
    assert!(
        state.deferred_entry_events.is_empty(),
        "claim: no parked entry"
    );
    assert!(
        state.liminal_entries.is_empty()
            && state.pending_liminal_entry_resume.is_none()
            && state.pending_token_battlefield_entry.is_none(),
        "claim: no token waiting to enter"
    );
    assert!(
        !state.objects.values().any(|object| object.is_token),
        "claim: no token"
    );
    drive(runner, None, &[]);
    let gained = runner.life(P2) - life;
    for (turn, spell) in [(P2, board.p0_spell), (P0, board.p2_spell)] {
        pass_until(runner, |state| {
            state.active_player == turn && state.phase == Phase::PreCombatMain
        });
        cast_probe(runner, spell);
        resolve_probe(runner, false);
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Graveyard,
            "claim: the others play on in {turn:?}'s turn"
        );
    }
    gained
}

/// CR 800.4a: the token's controller leaves instead of choosing its color. The
/// token never entered, so no Soul Warden sees it.
#[test]
fn conceding_at_the_mirrorlake_color_prompt_leaves_nothing_behind() {
    let mut board = color_prompt_board(&[(P1, "Littjara Mirrorlake", Zone::Battlefield)]);
    copy_with_mirrorlake(&mut board.runner, board.cards[0], board.mare);
    assert_eq!(p1_leaves_and_the_others_play_on(&mut board), 0);
}

/// The same at the second of two tokens, with the first already entered.
#[test]
fn conceding_at_the_second_mirrorlake_color_prompt_leaves_nothing_behind() {
    let mut board = color_prompt_board(&[
        (P1, "Littjara Mirrorlake", Zone::Battlefield),
        (P1, "Parallel Lives", Zone::Battlefield),
    ]);
    copy_with_mirrorlake(&mut board.runner, board.cards[0], board.mare);
    let first = asked_token(&board.runner);
    choose(&mut board.runner, "Green");
    assert_ne!(asked_token(&board.runner), first, "reached: second prompt");
    assert_eq!(p1_leaves_and_the_others_play_on(&mut board), 1);
}

/// What the open prompt waits on, from the outside in.
fn frame_kinds(runner: &GameRunner) -> Vec<FrameKind> {
    runner
        .state()
        .resolution_stack
        .iter()
        .map(|frame| frame.kind())
        .collect()
}

/// Peregrin Took adds a Food to the event that creates Mirrorlake's token. The Food
/// is created first, so the event owes nothing more at the prompt.
#[test]
fn conceding_at_the_mirrorlake_color_prompt_with_an_added_token_leaves_nothing_behind() {
    let mut board = color_prompt_board(&[
        (P1, "Littjara Mirrorlake", Zone::Battlefield),
        (P1, "Peregrin Took", Zone::Battlefield),
    ]);
    copy_with_mirrorlake(&mut board.runner, board.cards[0], board.mare);
    assert_eq!(token_count(&board.runner), 2, "reached: the Food is there");
    assert_eq!(
        frame_kinds(&board.runner),
        [FrameKind::CopyToken, FrameKind::CounterAdditions]
    );
    assert_eq!(p1_leaves_and_the_others_play_on(&mut board), 0);
}

/// Mystic Reflection turns Printlifter Ooze's token, which enters with counters,
/// into a copy of the Mare, and Peregrin Took adds a Food to that event. The event
/// still owes its end below the token's own entry at the prompt.
#[test]
fn conceding_at_a_reflected_token_color_prompt_leaves_nothing_behind() {
    let mut board = color_prompt_board(&[
        (P1, "Peregrin Took", Zone::Battlefield),
        (P1, "Printlifter Ooze", Zone::Hand),
        (P1, "Mystic Reflection", Zone::Hand),
    ]);
    let (ooze, reflection) = (board.cards[1], board.cards[2]);
    let runner = &mut board.runner;
    let card_id = runner.state().objects[&ooze].card_id;
    runner
        .act(GameAction::PlayFaceDown {
            object_id: ooze,
            card_id,
        })
        .expect("cast the Ooze face down");
    play_on(runner, board.mare, &mut Vec::new());
    begin_cast(runner, reflection);
    play_on(runner, board.mare, &mut Vec::new());
    runner
        .act(GameAction::TurnFaceUp {
            object_id: ooze,
            x: Some(0),
        })
        .expect("turn the Ooze face up");
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::NamedChoice { .. } => break,
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("resolve the Ooze's trigger");
    }
    let token = asked_token(runner);
    let asked = &runner.state().objects[&token];
    assert_eq!(
        (asked.name.as_str(), asked.is_token),
        (MARE, true),
        "reached: the Ooze token is a copy of the Mare"
    );
    assert_eq!(
        frame_kinds(runner),
        [FrameKind::CounterAdditions, FrameKind::CounterAdditions]
    );
    assert_eq!(p1_leaves_and_the_others_play_on(&mut board), 0);
}

/// Another player leaves at the prompt: the choice and the token's entry stand.
#[test]
fn another_player_conceding_at_the_mirrorlake_color_prompt_changes_nothing() {
    let mut board = color_prompt_board(&[(P1, "Littjara Mirrorlake", Zone::Battlefield)]);
    let runner = &mut board.runner;
    copy_with_mirrorlake(runner, board.cards[0], board.mare);
    let token = asked_token(runner);
    let life = runner.life(P2);
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("concede");
    assert_eq!(asked_token(runner), token, "claim: P1 is still asked");
    choose(runner, "Green");
    drive(runner, None, &[]);
    assert_eq!(
        (
            only_token(runner),
            growth(runner, token),
            runner.life(P2) - life
        ),
        (token, 1, 1),
        "claim: one token, one counter, one Soul Warden life"
    );
    assert_eq!(
        runner.state().objects[&token].chosen_color(),
        Some(ManaColor::Green)
    );
}

/// Quasiduplicate's tokens ask through their own entry: the controller leaves at
/// the first and at the second prompt.
#[test]
fn conceding_at_a_quasiduplicate_color_prompt_leaves_nothing_behind() {
    for answered in 0..2 {
        let mut board = color_prompt_board(&[
            (P1, "Quasiduplicate", Zone::Hand),
            (P1, "Parallel Lives", Zone::Battlefield),
        ]);
        begin_cast(&mut board.runner, board.cards[0]);
        play_on(&mut board.runner, board.mare, &mut Vec::new());
        for _ in 0..answered {
            asked_token(&board.runner);
            choose(&mut board.runner, "Green");
        }
        let gained = p1_leaves_and_the_others_play_on(&mut board);
        assert_eq!(gained, answered, "after {answered} answers");
    }
}

/// Saw in Half asks the creature's controller, not the spell's: that player leaves
/// at the first and at the second prompt.
#[test]
fn conceding_at_a_saw_in_half_color_prompt_leaves_nothing_behind() {
    for answered in 0..2 {
        let mut board = saw_in_half_board();
        for _ in 0..answered {
            asked_token(&board.runner);
            choose(&mut board.runner, "Green");
        }
        let gained = p1_leaves_and_the_others_play_on(&mut board);
        assert_eq!(gained, answered, "after {answered} answers");
        assert_eq!(
            board.runner.state().objects[&board.cards[0]].zone,
            Zone::Graveyard,
            "claim: Saw in Half finishes resolving"
        );
    }
}

/// CR 608.2m: Saw in Half's caster leaves at the prompt, and the spell still
/// resolves: P1 chooses for both tokens.
#[test]
fn saw_in_halfs_caster_conceding_at_the_color_prompt_changes_nothing() {
    let mut board = saw_in_half_board();
    let runner = &mut board.runner;
    let life = runner.life(P2);
    let first = asked_token(runner);
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("concede");
    let mut tokens = Vec::new();
    for color in ["Green", "Blue"] {
        tokens.push(asked_token(runner));
        choose(runner, color);
    }
    drive(runner, None, &[]);
    assert_eq!(tokens[0], first, "claim: P1 is still asked");
    assert_eq!(
        (token_count(runner), runner.life(P2) - life),
        (2, 2),
        "claim: both tokens entered once"
    );
    let colors = tokens
        .iter()
        .map(|token| runner.state().objects[token].chosen_color());
    assert!(colors.eq([Some(ManaColor::Green), Some(ManaColor::Blue)]));
}
