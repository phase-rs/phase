//! "It's still a land" / "They're still lands" is about the permanents the
//! previous sentence animated (phase-rs/phase#12850).
//!
//! CR 205.1b: the object that is "still a land" keeps its prior types.
//! CR 608.2c: the later sentence qualifies the earlier one.
//! CR 611.2c: one continuous effect, one affected set, fixed as it begins.
//!
//! Every card here is built from its printed Oracle text, on a three-player
//! board, and driven through public actions.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const TATYOVA: &str = "Land creatures you control have flying.\nWhenever a land you control enters, if you control seven or more lands, up to one target land you control becomes a 3/3 Elemental creature with haste. It's still a land.";
const EMBODIMENT_OF_INSIGHT: &str = "Vigilance\nLand creatures you control have vigilance.\nLandfall \u{2014} Whenever a land you control enters, you may have target land you control become a 3/3 Elemental creature with haste until end of turn. It's still a land.";
const WAKER: &str = "{X}{G}{G}: Put X +1/+1 counters on target land you control. That land becomes a 0/0 Elemental creature with haste. It's still a land.";
const ANTHOUSA: &str = "Heroic \u{2014} Whenever you cast a spell that targets Anthousa, up to three target lands you control each become 2/2 Warrior creatures until end of turn. They're still lands.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const NISSA_SAGE: &str = "[+1]: Reveal the top card of your library. If it's a land card, put it onto the battlefield. Otherwise, put it into your hand.\n[\u{2212}2]: Create Ashaya, the Awoken World, a legendary 4/4 green Elemental creature token.\n[\u{2212}7]: Untap up to six target lands. They become 6/6 Elemental creatures. They're still lands.";
const NISSA_WORLDWAKER: &str = "[+1]: Target land you control becomes a 4/4 Elemental creature with trample. It's still a land.\n[+1]: Untap up to four target Forests.\n[\u{2212}7]: Search your library for any number of basic land cards, put them onto the battlefield, then shuffle. Those lands become 4/4 Elemental creatures with trample. They're still lands.";
const JOLRAEL: &str = "{2}{G}, {T}, Discard two cards: All lands target player controls become 3/3 creatures until end of turn. They're still lands.";
const THELONITE_DRUID: &str = "{1}{G}, {T}, Sacrifice a creature: Forests you control become 2/3 creatures until end of turn. They're still lands.";
const GENJU_OF_THE_SPIRES: &str = "Enchant Mountain\n{2}: Enchanted Mountain becomes a 6/1 red Spirit creature until end of turn. It's still a land.\nWhen enchanted Mountain is put into a graveyard, you may return this card from your graveyard to your hand.";
const LIFE: &str =
    "All lands you control become 1/1 creatures until end of turn. They're still lands.";
const NATURAL_AFFINITY: &str =
    "All lands become 2/2 creatures until end of turn. They're still lands.";
const TREETOP_VILLAGE: &str = "This land enters tapped.\n{T}: Add {G}.\n{1}{G}: This land becomes a 3/3 green Ape creature with trample until end of turn. It's still a land. (It can deal excess combat damage to the player or planeswalker it's attacking.)";
const CREEPING_TAR_PIT: &str = "This land enters tapped.\n{T}: Add {U} or {B}.\n{1}{U}{B}: Until end of turn, this land becomes a 3/2 blue and black Elemental creature. It's still a land. It can't be blocked this turn.";
const GIDEON: &str = "[+1]: Put a loyalty counter on Gideon for each creature target opponent controls.\n[0]: Until end of turn, Gideon becomes a Human Soldier creature with power and toughness each equal to the number of loyalty counters on him and gains indestructible. He's still a planeswalker. Prevent all damage that would be dealt to him this turn.\n[\u{2212}15]: Exile all other permanents.";
const DISTURBED_SLUMBER: &str = "Until end of turn, target land you control becomes a 4/4 Dinosaur creature with reach and haste. It's still a land. It must be blocked this turn if able.";
const DUNE_CHANTER: &str = "Reach\nLands you control and land cards you own that aren't on the battlefield are Deserts in addition to their other types.\nLands you control have \"{T}: Add one mana of any color.\"\n{T}: Mill two cards. You gain 1 life for each land card milled this way.";

/// How to answer the prompts one instruction raises.
#[derive(Default)]
struct Script {
    /// Each prompt takes the first of these that is legal for it, else none.
    targets: Vec<TargetRef>,
    cost: Vec<ObjectId>,
    x: u32,
    accept_optional: Option<bool>,
}

fn object_targets(ids: &[ObjectId]) -> Script {
    Script {
        targets: ids.iter().map(|&id| TargetRef::Object(id)).collect(),
        ..Script::default()
    }
}

/// Answer prompts and pass priority until the stack is empty. Returns the
/// player-facing decisions seen, in order.
fn settle(runner: &mut GameRunner, mut script: Script) -> Vec<&'static str> {
    let mut prompts = Vec::new();
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                prompts.push("target");
                let legal = &target_slots[selection.current_slot].legal_targets;
                let target = script
                    .targets
                    .iter()
                    .position(|target| legal.contains(target))
                    .map(|index| script.targets.remove(index));
                GameAction::ChooseTarget { target }
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, P0, "the optional effect's controller chooses");
                prompts.push("optional");
                GameAction::DecideOptionalEffect {
                    accept: script.accept_optional.expect("an optional answer"),
                }
            }
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: script.cost.clone(),
            },
            WaitingFor::SearchChoice { cards, .. } => GameAction::SelectCards {
                cards: cards.clone(),
            },
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: script.x },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => {
                evaluate_layers(runner.state_mut());
                return prompts;
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("scripted answer is accepted");
    }
    panic!("the stack did not settle: {:?}", runner.state().waiting_for);
}

fn activate(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    script: Script,
) -> Vec<&'static str> {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation is accepted");
    settle(runner, script)
}

fn cast(runner: &mut GameRunner, spell: ObjectId, script: Script) -> Vec<&'static str> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast is accepted");
    settle(runner, script)
}

fn play_land(runner: &mut GameRunner, land: ObjectId, script: Script) -> Vec<&'static str> {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("land play is accepted");
    settle(runner, script)
}

/// Run to the next turn's precombat main phase, declaring no attackers.
fn next_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..80 {
        if runner.state().turn_number > start && runner.state().phase == Phase::PreCombatMain {
            evaluate_layers(runner.state_mut());
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            _ => {
                runner.pass_holding_team().expect("priority passes");
            }
        }
    }
    panic!(
        "no next turn: {:?} {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 12850);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for _ in 0..3 {
            scenario.add_card_to_library_top(player, "Filler");
        }
    }
    scenario
}

fn fund(scenario: &mut GameScenario, color: ManaType, amount: usize) {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(color, ObjectId(0), false, vec![]); amount],
    );
}

fn is_type(runner: &GameRunner, id: ObjectId, core_type: CoreType) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&core_type)
}

fn assert_land_creature(runner: &GameRunner, id: ObjectId) {
    assert!(is_type(runner, id, CoreType::Land), "land {id:?}");
    assert!(is_type(runner, id, CoreType::Creature), "creature {id:?}");
}

fn assert_types(runner: &GameRunner, id: ObjectId, expected: &[CoreType]) {
    assert_eq!(
        runner.state().objects[&id].card_types.core_types,
        expected,
        "{}",
        runner.state().objects[&id].name
    );
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn has_static(runner: &GameRunner, id: ObjectId, mode: &str) -> bool {
    runner.state().objects[&id]
        .static_definitions
        .iter_all()
        .any(|definition| format!("{:?}", definition.mode).starts_with(mode))
}

fn tatyova_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = scenario();
    let tatyova = scenario
        .add_creature_from_oracle(P0, "Tatyova, Steward of Tides", 3, 3, TATYOVA)
        .id();
    let lands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let played = scenario.add_land_to_hand(P0, "Wastes").id();
    (scenario.build(), tatyova, lands[0], played)
}

#[test]
fn tatyova_animates_the_targeted_land_and_stays_a_creature() {
    let (mut runner, tatyova, land, played) = tatyova_board();
    let prompts = play_land(&mut runner, played, object_targets(&[land]));
    assert_eq!(prompts, ["target"]);

    assert_land_creature(&runner, land);
    assert_types(&runner, tatyova, &[CoreType::Creature]);

    next_turn(&mut runner);
    assert_land_creature(&runner, land);
    assert_types(&runner, tatyova, &[CoreType::Creature]);
}

#[test]
fn tatyova_with_no_target_animates_nothing() {
    let (mut runner, tatyova, land, played) = tatyova_board();
    let prompts = play_land(&mut runner, played, Script::default());
    assert_eq!(prompts, ["target"], "the trigger asked and got no target");
    assert!(runner.state().stack.is_empty());

    assert!(!is_type(&runner, land, CoreType::Creature));
    assert!(!is_type(&runner, played, CoreType::Creature));
    assert_types(&runner, tatyova, &[CoreType::Creature]);
}

fn embodiment(accept: bool) {
    let mut scenario = scenario();
    let source = scenario
        .add_creature_from_oracle(P0, "Embodiment of Insight", 4, 4, EMBODIMENT_OF_INSIGHT)
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let played = scenario.add_land_to_hand(P0, "Wastes").id();
    let mut runner = scenario.build();

    let prompts = play_land(
        &mut runner,
        played,
        Script {
            accept_optional: Some(accept),
            ..object_targets(&[land])
        },
    );
    assert!(prompts.contains(&"optional"), "{prompts:?}");
    assert!(runner.state().stack.is_empty());

    if accept {
        assert_land_creature(&runner, land);
    } else {
        assert!(!is_type(&runner, land, CoreType::Creature));
    }
    assert_types(&runner, source, &[CoreType::Creature]);
}

#[test]
fn embodiment_of_insight_accepted_animates_the_land_only() {
    embodiment(true);
}

#[test]
fn embodiment_of_insight_declined_changes_no_types() {
    embodiment(false);
}

#[test]
fn waker_of_the_wilds_animation_is_on_the_land_and_outlasts_the_turn() {
    let mut scenario = scenario();
    let waker = scenario
        .add_creature_from_oracle(P0, "Waker of the Wilds", 3, 3, WAKER)
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    fund(&mut scenario, ManaType::Green, 4);
    let mut runner = scenario.build();

    activate(
        &mut runner,
        waker,
        0,
        Script {
            x: 2,
            ..object_targets(&[land])
        },
    );
    assert_land_creature(&runner, land);
    assert_eq!(power_toughness(&runner, land), (Some(2), Some(2)));
    assert_types(&runner, waker, &[CoreType::Creature]);

    next_turn(&mut runner);
    assert_land_creature(&runner, land);
    assert_types(&runner, waker, &[CoreType::Creature]);
}

#[test]
fn anthousa_animates_the_targeted_lands_and_stays_a_creature() {
    let mut scenario = scenario();
    let anthousa = scenario
        .add_creature_from_oracle(P0, "Anthousa, Setessan Hero", 4, 5, ANTHOUSA)
        .id();
    let first = scenario.add_basic_land(P0, ManaColor::Green);
    let second = scenario.add_basic_land(P0, ManaColor::Green);
    let untargeted = scenario.add_basic_land(P0, ManaColor::Green);
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let mut runner = scenario.build();

    cast(
        &mut runner,
        growth,
        object_targets(&[anthousa, first, second]),
    );
    assert_land_creature(&runner, first);
    assert_land_creature(&runner, second);
    assert!(!is_type(&runner, untargeted, CoreType::Creature));
    assert_types(&runner, anthousa, &[CoreType::Creature]);
}

#[test]
fn nissa_sage_animist_ultimate_animates_lands_and_stays_a_planeswalker() {
    let mut scenario = scenario();
    let nissa = scenario
        .add_planeswalker_from_oracle(P0, "Nissa, Sage Animist", "Nissa", 8, NISSA_SAGE)
        .id();
    let first = scenario.add_basic_land(P0, ManaColor::Green);
    let second = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();

    activate(&mut runner, nissa, 2, object_targets(&[first, second]));
    assert_eq!(
        runner.state().objects[&nissa].loyalty(Reader::Outside),
        Some(1)
    );
    assert_land_creature(&runner, first);
    assert_land_creature(&runner, second);
    assert_types(&runner, nissa, &[CoreType::Planeswalker]);
}

#[test]
fn nissa_worldwaker_ultimate_animates_the_searched_lands() {
    let mut scenario = scenario();
    let nissa = scenario
        .add_planeswalker_from_oracle(P0, "Nissa, Worldwaker", "Nissa", 8, NISSA_WORLDWAKER)
        .id();
    let searched: Vec<ObjectId> = (0..2)
        .map(|_| {
            scenario
                .add_land_to_library_top(P0, "Forest")
                .as_basic()
                .with_subtypes(vec!["Forest"])
                .id()
        })
        .collect();
    let mut runner = scenario.build();

    activate(&mut runner, nissa, 2, Script::default());
    assert_eq!(
        runner.state().objects[&nissa].loyalty(Reader::Outside),
        Some(1)
    );
    for land in searched {
        assert_land_creature(&runner, land);
        assert_eq!(power_toughness(&runner, land), (Some(4), Some(4)));
    }
    assert_types(&runner, nissa, &[CoreType::Planeswalker]);
}

#[test]
fn jolrael_animates_only_the_targeted_players_lands_with_one_prompt() {
    let mut scenario = scenario();
    let jolrael = scenario
        .add_creature_from_oracle(P0, "Jolrael, Empress of Beasts", 3, 3, JOLRAEL)
        .id();
    let mine = scenario.add_basic_land(P0, ManaColor::Green);
    let next = scenario.add_basic_land(P1, ManaColor::Green);
    let theirs = scenario.add_basic_land(P2, ManaColor::Green);
    let discard = vec![
        scenario.add_card_to_hand(P0, "Filler"),
        scenario.add_card_to_hand(P0, "Filler"),
    ];
    fund(&mut scenario, ManaType::Green, 3);
    let mut runner = scenario.build();

    let prompts = activate(
        &mut runner,
        jolrael,
        0,
        Script {
            targets: vec![TargetRef::Player(P2)],
            cost: discard,
            ..Script::default()
        },
    );
    assert_eq!(prompts, ["target"], "one player target, asked once");
    assert_land_creature(&runner, theirs);
    assert!(!is_type(&runner, mine, CoreType::Creature));
    assert!(!is_type(&runner, next, CoreType::Creature));
    assert_types(&runner, jolrael, &[CoreType::Creature]);
}

#[test]
fn thelonite_druid_animates_the_forests_present_and_stays_a_creature() {
    let mut scenario = scenario();
    let druid = scenario
        .add_creature_from_oracle(P0, "Thelonite Druid", 1, 1, THELONITE_DRUID)
        .id();
    let victim = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let opposing = scenario.add_basic_land(P1, ManaColor::Green);
    let later = scenario
        .add_land_to_hand(P0, "Forest")
        .with_subtypes(vec!["Forest"])
        .id();
    fund(&mut scenario, ManaType::Green, 2);
    let mut runner = scenario.build();

    activate(
        &mut runner,
        druid,
        0,
        Script {
            cost: vec![victim],
            ..Script::default()
        },
    );
    assert!(runner.state().battlefield.contains(&druid));
    assert!(!runner.state().battlefield.contains(&victim));
    assert_land_creature(&runner, forest);
    assert_eq!(power_toughness(&runner, forest), (Some(2), Some(3)));
    assert!(!is_type(&runner, opposing, CoreType::Creature));
    assert_types(&runner, druid, &[CoreType::Creature]);

    play_land(&mut runner, later, Script::default());
    assert!(runner.state().battlefield.contains(&later));
    assert!(!is_type(&runner, later, CoreType::Creature));
}

#[test]
fn genju_of_the_spires_animates_the_enchanted_mountain_not_the_aura() {
    let mut scenario = scenario();
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let genju = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Genju of the Spires", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], GENJU_OF_THE_SPIRES)
        .id();
    fund(&mut scenario, ManaType::Red, 2);
    let mut runner = scenario.build();

    cast(&mut runner, genju, object_targets(&[mountain]));
    assert_eq!(
        runner.state().objects[&mountain].attachments,
        [genju],
        "the Aura is on the Mountain"
    );
    activate(&mut runner, genju, 0, Script::default());
    assert_land_creature(&runner, mountain);
    assert_eq!(power_toughness(&runner, mountain), (Some(6), Some(1)));
    assert_types(&runner, genju, &[CoreType::Enchantment]);
}

/// A retention sentence about a population shows no runtime difference on the
/// resolved card, so pin that it adds no instruction about the card itself.
fn assert_one_instruction(name: &str, printed: &str, text: &str) {
    let parsed = parse_oracle_text(text, name, &[], &[printed.to_string()], &[]);
    assert_eq!(parsed.abilities.len(), 1, "{name}");
    assert!(parsed.abilities[0].sub_ability.is_none(), "{name}");
}

/// Casts a mass animation and returns (my land, opponent's land, the spell).
fn mass_animation(
    name: &str,
    instant: bool,
    text: &str,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = scenario();
    let mine = scenario.add_basic_land(P0, ManaColor::Green);
    let theirs = scenario.add_basic_land(P2, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, text)
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, spell, Script::default());
    (runner, mine, theirs, spell)
}

/// The resolved card keeps its types, and no continuous effect is left making
/// it a land.
fn assert_spell_is_not_a_land(runner: &GameRunner, spell: ObjectId, printed: CoreType) {
    assert_types(runner, spell, &[printed]);
    assert!(!runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| matches!(
            effect.affected,
            engine::types::ability::TargetFilter::SpecificObject { id } if id == spell
        )));
}

#[test]
fn life_animates_its_controllers_lands_only() {
    assert_one_instruction("Life", "Sorcery", LIFE);
    let (runner, mine, theirs, spell) = mass_animation("Life", false, LIFE);
    assert_land_creature(&runner, mine);
    assert!(!is_type(&runner, theirs, CoreType::Creature));
    assert_spell_is_not_a_land(&runner, spell, CoreType::Sorcery);
}

#[test]
fn natural_affinity_animates_every_land() {
    assert_one_instruction("Natural Affinity", "Instant", NATURAL_AFFINITY);
    let (runner, mine, theirs, spell) = mass_animation("Natural Affinity", true, NATURAL_AFFINITY);
    assert_land_creature(&runner, mine);
    assert_land_creature(&runner, theirs);
    assert_spell_is_not_a_land(&runner, spell, CoreType::Instant);
}

#[test]
fn treetop_village_animates_itself() {
    let mut scenario = scenario();
    let village = scenario
        .add_land_from_oracle(P0, "Treetop Village", TREETOP_VILLAGE)
        .id();
    fund(&mut scenario, ManaType::Green, 2);
    let mut runner = scenario.build();

    activate(&mut runner, village, 1, Script::default());
    assert_land_creature(&runner, village);
    assert_eq!(power_toughness(&runner, village), (Some(3), Some(3)));
    let object = &runner.state().objects[&village];
    assert_eq!(object.color, [ManaColor::Green]);
    assert!(object.card_types.subtypes.iter().any(|s| s == "Ape"));
    assert!(object.keywords.contains(&Keyword::Trample));

    next_turn(&mut runner);
    assert_types(&runner, village, &[CoreType::Land]);
}

#[test]
fn dune_chanter_keeps_the_animated_village_a_desert_land_creature() {
    let mut scenario = scenario();
    scenario.add_creature_from_oracle(P0, "Dune Chanter", 2, 3, DUNE_CHANTER);
    let village = scenario
        .add_land_from_oracle(P0, "Treetop Village", TREETOP_VILLAGE)
        .id();
    fund(&mut scenario, ManaType::Green, 2);
    let mut runner = scenario.build();

    activate(&mut runner, village, 1, Script::default());
    assert_land_creature(&runner, village);
    let subtypes = &runner.state().objects[&village].card_types.subtypes;
    assert!(subtypes.iter().any(|s| s == "Desert"), "{subtypes:?}");
    assert!(subtypes.iter().any(|s| s == "Ape"), "{subtypes:?}");
}

#[test]
fn creeping_tar_pit_animates_itself_and_cannot_be_blocked() {
    let mut scenario = scenario();
    let pit = scenario
        .add_land_from_oracle(P0, "Creeping Tar Pit", CREEPING_TAR_PIT)
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Black]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();

    let index = runner.state().objects[&pit].abilities.len() - 1;
    activate(&mut runner, pit, index, Script::default());
    assert_land_creature(&runner, pit);
    assert_eq!(power_toughness(&runner, pit), (Some(3), Some(2)));
    let object = &runner.state().objects[&pit];
    assert!(object.color.contains(&ManaColor::Blue));
    assert!(object.color.contains(&ManaColor::Black));
    assert!(object.card_types.subtypes.iter().any(|s| s == "Elemental"));
    assert!(has_static(&runner, pit, "CantBeBlocked"));
}

#[test]
fn nissa_worldwaker_plus_one_animates_the_target_permanently() {
    let mut scenario = scenario();
    let nissa = scenario
        .add_planeswalker_from_oracle(P0, "Nissa, Worldwaker", "Nissa", 3, NISSA_WORLDWAKER)
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();

    activate(&mut runner, nissa, 0, object_targets(&[land]));
    assert_land_creature(&runner, land);
    assert_eq!(power_toughness(&runner, land), (Some(4), Some(4)));
    assert!(runner.state().objects[&land]
        .keywords
        .contains(&Keyword::Trample));
    assert_types(&runner, nissa, &[CoreType::Planeswalker]);

    next_turn(&mut runner);
    assert_land_creature(&runner, land);
}

#[test]
fn gideon_animates_himself_and_stays_a_planeswalker() {
    let mut scenario = scenario();
    let gideon = scenario
        .add_planeswalker_from_oracle(P0, "Gideon, Champion of Justice", "Gideon", 4, GIDEON)
        .id();
    let mut runner = scenario.build();

    activate(&mut runner, gideon, 1, Script::default());
    assert!(is_type(&runner, gideon, CoreType::Planeswalker));
    assert!(is_type(&runner, gideon, CoreType::Creature));
    let subtypes = &runner.state().objects[&gideon].card_types.subtypes;
    for expected in ["Gideon", "Human", "Soldier"] {
        assert!(subtypes.iter().any(|s| s == expected), "{subtypes:?}");
    }
}

#[test]
fn disturbed_slumber_following_sentence_still_finds_the_land() {
    let mut scenario = scenario();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Disturbed Slumber", true, DISTURBED_SLUMBER)
        .id();
    let mut runner = scenario.build();

    cast(&mut runner, spell, object_targets(&[land]));
    assert_land_creature(&runner, land);
    assert_eq!(power_toughness(&runner, land), (Some(4), Some(4)));
    let object = &runner.state().objects[&land];
    assert!(object.keywords.contains(&Keyword::Reach));
    assert!(object.keywords.contains(&Keyword::Haste));
    assert!(object.card_types.subtypes.iter().any(|s| s == "Dinosaur"));
    assert!(has_static(&runner, land, "MustBeBlocked"));
}
