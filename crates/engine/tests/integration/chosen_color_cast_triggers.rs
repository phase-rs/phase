//! "Whenever … casts a spell of the chosen color": the cast trigger must read the
//! colour recorded by the source's linked as-enters choice (CR 607.2d, CR 105.4).
//! The qualifier used to be dropped, so the colour of the spell was ignored.
//!
//! Most tests cast the source for real, answer its one colour prompt, then
//! cast textless filler spells that differ only in colour and caster. The last
//! three store a second colour, or gain the trigger, and require the linked
//! choice only (CR 607.2d, CR 607.5a).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::parser::oracle_trigger::parse_trigger_line;
use engine::types::ability::{
    AbilityCost, AbilityKind, ChosenAttribute, ContinuousModification, TargetRef,
    TriggerDefinitionOccurrenceRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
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

/// What one cast did: each player's life change, whether P0 was offered a
/// "you may", and how much of P0's mana it spent.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    life: (i32, i32),
    offered: bool,
    spent: usize,
}

/// The source's trigger did not fire.
const NONE: Seen = fired(0, 0);

/// A mandatory trigger's life changes.
const fn fired(p0: i32, p1: i32) -> Seen {
    Seen {
        life: (p0, p1),
        offered: false,
        spent: 0,
    }
}

/// A "you may" trigger that was offered to P0.
const fn offered(p0: i32, spent: usize) -> Seen {
    Seen {
        life: (p0, 0),
        offered: true,
        spent,
    }
}

/// Cast a filler spell and resolve it and its triggers. `accept` answers a
/// "you may".
fn cast(runner: &mut GameRunner, spell: ObjectId, accept: bool) -> Seen {
    let life = (runner.life(P0), runner.life(P1));
    let mana = runner.state().players[0].mana_pool.total();
    if runner.state().objects[&spell].owner == P1 {
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to the opponent");
    }
    runner.cast(spell).commit().stop_at_optional().resolve();
    let mut offered = false;
    if let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for {
        assert_eq!(player, P0, "the source's controller makes the choice");
        offered = true;
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("answer the optional effect");
        runner.advance_until_stack_empty();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "cast must finish, got {}",
        runner.waiting_for_kind()
    );
    assert!(runner.state().stack.is_empty(), "nothing left to resolve");
    Seen {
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
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Paradise Plume", PARADISE_PLUME)
            .id();
        let p = probes(&mut scenario);
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        let gain = || offered(i32::from(accept), 0);
        assert_eq!(
            run(&mut runner, &p, accept),
            [gain(), NONE, NONE, gain(), gain()],
            "accept = {accept}"
        );
    }
}

#[test]
fn jeweled_torque_offers_the_payment_on_any_players_chosen_color_spell() {
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Jeweled Torque", JEWELED_TORQUE)
            .id();
        let p = probes(&mut scenario);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 6],
        );
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        let pay = || offered(if accept { 2 } else { 0 }, if accept { 2 } else { 0 });
        assert_eq!(
            run(&mut runner, &p, accept),
            [pay(), NONE, NONE, pay(), pay()],
            "accept = {accept}"
        );
    }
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

/// Cast `spell` and return which of `sources` put a trigger on the stack.
fn triggering(runner: &mut GameRunner, spell: ObjectId, sources: &[ObjectId]) -> Vec<ObjectId> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        })
        .expect("cast the probe");
    let triggered = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .filter(|source| sources.contains(source))
        .collect();
    runner.advance_until_stack_empty();
    triggered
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

    let rings = [first, second];
    assert_eq!(triggering(&mut runner, p.red, &rings), [first]);
    assert_eq!(triggering(&mut runner, p.blue, &rings), [second]);
    assert_eq!(triggering(&mut runner, p.colorless, &rings), []);
    // A spell of both colours is one of each Ring's chosen color.
    assert_eq!(cast(&mut runner, p.gold, true), fired(2, 0));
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

/// [`cast`] for a probe that two triggers may answer: cast by hand so
/// `settle` can order them, which the `SpellCast` driver does not.
fn cast_ordering(runner: &mut GameRunner, spell: ObjectId) -> Seen {
    let life = (runner.life(P0), runner.life(P1));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        })
        .expect("cast the probe");
    settle(runner, None, None);
    fired(runner.life(P0) - life.0, runner.life(P1) - life.1)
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
