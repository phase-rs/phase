//! CR 608.2k + CR 106.7 + CR 106.5: Benthic Explorers' "that land" refers to
//! the sole opponent-controlled tapped land chosen to pay its untap cost
//! (CR 701.26b, CR 118.3), and the ability adds one mana of any type that land
//! could produce — replacement-aware, costs and riders ignored, colorless
//! included. The ability is a non-targeted mana ability (CR 605.1a/605.3b).
//!
//! Every row drives the real activation pipeline (`ActivateAbility` →
//! `WaitingFor::PayCost { kind: TapCreatures { direction: Untap, .. } }` →
//! `SelectCards` → optional `ChooseManaColor`) and asserts the untap really
//! happened before checking the mana, plus paired negatives/positives.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::casting::can_cast_object_now;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, AbilityKind, Effect, ManaProduction, TapStateChange};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, ManaChoice, ManaChoicePrompt, PayCostKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON AtomicCards 5.3.0+20261216; cross-checked with Scryfall per card; Halo Fountain is Scryfall SNC 15).
const BENTHIC_ORACLE: &str =
    "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.";
const VIVID_CRAG_ORACLE: &str = "This land enters tapped with two charge counters on it.\n{T}: Add {R}.\n{T}, Remove a charge counter from this land: Add one mana of any color.";
const ANCIENT_ZIGGURAT_ORACLE: &str =
    "{T}: Add one mana of any color. Spend this mana only to cast a creature spell.";
const MANA_CONFLUENCE_ORACLE: &str = "{T}, Pay 1 life: Add one mana of any color.";
const CITY_OF_BRASS_ORACLE: &str =
    "Whenever this land becomes tapped, it deals 1 damage to you.\n{T}: Add one mana of any color.";
const CONTAMINATION_ORACLE: &str = "At the beginning of your upkeep, sacrifice this enchantment unless you sacrifice a creature.\nIf a land is tapped for mana, it produces {B} instead of any other type and amount.";
const WASTES_ORACLE: &str = "{T}: Add {C}.";
const EVOLVING_WILDS_ORACLE: &str = "{T}, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.";
const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";
const DRYAD_ARBOR_ORACLE: &str =
    "(This land isn't a spell, it's affected by summoning sickness, and it has \"{T}: Add {G}.\")";
const LLANOWAR_ELVES_ORACLE: &str = "{T}: Add {G}.";
const DAMPENING_PULSE_ORACLE: &str = "Creatures your opponents control get -1/-0.";
const ASHAYA_ORACLE: &str = "Ashaya's power and toughness are each equal to the number of lands you control.\nNontoken creatures you control are Forest lands in addition to their other types. (They're still affected by summoning sickness.)";
const AUGUSTA_ORACLE: &str = "Other tapped creatures you control get +1/+0.\nOther untapped creatures you control get +0/+1.\nWhenever you attack, untap each creature you control, then tap any number of creatures you control.";
const SELVALA_ORACLE: &str = "Whenever another creature enters, its controller may draw a card if its power is greater than each other creature's power.\n{G}, {T}: Add X mana in any combination of colors, where X is the greatest power among creatures you control.";
const DIMINISH_ORACLE: &str = "Target creature has base power and toughness 1/1 until end of turn.";
const DISPATCH_ORACLE: &str =
    "Tap target creature.\nMetalcraft — If you control three or more artifacts, exile that creature.";
const PONDER_ORACLE: &str =
    "Look at the top three cards of your library, then put them back in any order. You may shuffle.\nDraw a card.";
const RISHKAR_ORACLE: &str = "When Rishkar enters, put a +1/+1 counter on each of up to two target creatures.\nEach creature you control with a counter on it has \"{T}: Add {G}.\"";
const MISHRA_S_FACTORY_ORACLE: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 Assembly-Worker artifact creature until end of turn. It's still a land.\n{T}: Target Assembly-Worker creature gets +1/+1 until end of turn.";
const FLOODPITS_DROWNER_ORACLE: &str = "Flash\nVigilance\nWhen this creature enters, tap target creature an opponent controls and put a stun counter on it.\n{1}{U}, {T}: Shuffle this creature and target creature with a stun counter on it into their owners' libraries.";
const GIANT_GROWTH_ORACLE: &str = "Target creature gets +3/+3 until end of turn.";

const FIVE_COLORS: [ManaType; 5] = [
    ManaType::White,
    ManaType::Blue,
    ManaType::Black,
    ManaType::Red,
    ManaType::Green,
];

/// What one Benthic activation surfaced before it finished.
struct Activation {
    /// The `ChooseManaColor` options, when the activation paused for a choice.
    /// `None` means the mana arrived without a prompt (or produced nothing).
    prompt_options: Option<Vec<ManaType>>,
    /// The objects offered by the Untap cost's `PayCost` prompt.
    untap_choices: Vec<ObjectId>,
    /// Events emitted while `SelectCards` paid the Untap cost.
    untap_events: Vec<GameEvent>,
}

fn new_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_benthic_from_oracle(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Benthic Explorers", 2, 4, BENTHIC_ORACLE)
        .id()
}

fn tap(runner: &mut GameRunner, object_id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&object_id)
        .expect("the object exists")
        .tapped = true;
}

fn tapped(runner: &GameRunner, object_id: ObjectId) -> bool {
    runner.state().objects[&object_id].tapped
}

fn pool(runner: &GameRunner, player: PlayerId) -> Vec<ManaType> {
    runner.state().players[player.0 as usize]
        .mana_pool
        .units()
        .map(|unit| unit.color)
        .collect()
}

fn stun_counters(runner: &GameRunner, object_id: ObjectId) -> u32 {
    runner.state().objects[&object_id]
        .counters(Reader::Outside)
        .get(&CounterType::Stun)
        .copied()
        .unwrap_or(0)
}

fn factory_has_rishkar_grant(runner: &GameRunner, factory: ObjectId) -> bool {
    runner.state().objects[&factory]
        .abilities
        .iter()
        .any(|ability| {
            ability.kind == AbilityKind::Activated
                && matches!(ability.cost.as_ref(), Some(AbilityCost::Tap))
                && matches!(
                    ability.effect.as_ref(),
                    Effect::Mana {
                        produced: ManaProduction::Fixed { colors, .. },
                        ..
                    } if colors.as_slice() == [ManaColor::Green]
                )
        })
}

fn offers(runner: &GameRunner, source: ObjectId, ability_index: usize) -> bool {
    let (_flat, _costs, grouped) = legal_actions_full(runner.state());
    grouped.get(&source).is_some_and(|actions| {
        actions.iter().any(|action| {
            matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: index,
                    ..
                } if *source_id == source && *index == ability_index
            )
        })
    })
}

fn cast_is_offered(state: &GameState, spell: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// Activates Benthic Explorers and selects `land` to pay the Untap cost. Stops
/// at the colour prompt (returning its options) or once the ability resolves or
/// returns to an enclosing spell payment step. No `PassPriority` arm: a
/// non-empty stack hits the panic arm, proving the ability resolved as a mana
/// ability without using the stack (CR 605.3b).
fn activate_benthic_and_choose_land(
    runner: &mut GameRunner,
    benthic: ObjectId,
    land: ObjectId,
) -> Activation {
    runner
        .act(GameAction::ActivateAbility {
            source_id: benthic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("reach-guard: Benthic Explorers must be activatable");

    let mut saw_untap_prompt = false;
    let mut untap_choices = Vec::new();
    let mut untap_events = Vec::new();
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::PayCost {
                kind:
                    PayCostKind::TapCreatures {
                        direction: TapStateChange::Untap,
                        ..
                    },
                choices,
                ..
            } => {
                assert!(
                    choices.contains(&land),
                    "reach-guard: the selected land must be offered to the Untap cost, got {choices:?}"
                );
                untap_choices = choices.clone();
                saw_untap_prompt = true;
                let result = runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("untapping the chosen land must succeed");
                untap_events.extend(result.events);
            }
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } => {
                assert!(
                    saw_untap_prompt,
                    "the colour prompt follows the untap cost payment"
                );
                return Activation {
                    prompt_options: Some(options),
                    untap_choices,
                    untap_events,
                };
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::ManaPayment { .. } => break,
            other => panic!("unexpected state while activating Benthic Explorers: {other:?}"),
        }
    }

    assert!(
        saw_untap_prompt,
        "reach-guard: the Untap cost prompt must have been surfaced"
    );
    Activation {
        prompt_options: None,
        untap_choices,
        untap_events,
    }
}

fn choose(runner: &mut GameRunner, mana_type: ManaType) {
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(mana_type),
            count: 1,
        })
        .expect("a type from the prompt must be accepted");
}

fn attach_aura(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    {
        let state = runner.state_mut();
        state.objects.get_mut(&host).unwrap().attachments.push(aura);
        state.objects.get_mut(&aura).unwrap().attached_to = Some(host.into());
    }
    flush_layers(runner.state_mut());
}

fn add_green_creature_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Test Green Creature", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id()
}

/// R2: the core Benthic activation untaps the opponent's tapped Forest, taps
/// Benthic, and adds exactly one Green mana with no colour prompt and no stack.
#[test]
fn benthic_explorers_untaps_opponent_land_and_produces_its_mana_types() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    tap(&mut runner, forest);

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);

    assert!(
        !tapped(&runner, forest),
        "CR 701.26b: the opponent's tapped Forest untapped as the cost"
    );
    assert!(
        activation.untap_events.iter().any(
            |e| matches!(e, GameEvent::PermanentUntapped { object_id } if *object_id == forest)
        ),
        "untapping the cost-selected Forest emits PermanentUntapped, got {:?}",
        activation.untap_events
    );
    assert!(
        tapped(&runner, benthic),
        "the {{T}} source paid its own cost"
    );
    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
    assert!(runner.state().stack.is_empty());
}

/// R2: the referent is the selected land, not a union of all candidate lands.
/// Selecting Forest adds only Green; selecting Island adds only Blue.
#[test]
fn benthic_explorers_produces_only_selected_land_type() {
    for (selected_color, expected, other_color, unexpected) in [
        (
            ManaColor::Green,
            ManaType::Green,
            ManaColor::Blue,
            ManaType::Blue,
        ),
        (
            ManaColor::Blue,
            ManaType::Blue,
            ManaColor::Green,
            ManaType::Green,
        ),
    ] {
        let mut scenario = new_scenario();
        let benthic = add_benthic_from_oracle(&mut scenario);
        let forest = scenario.add_basic_land(P1, ManaColor::Green);
        let island = scenario.add_basic_land(P1, ManaColor::Blue);
        let selected = if selected_color == ManaColor::Green {
            forest
        } else {
            island
        };
        let other = if selected == forest { island } else { forest };
        let mut runner = scenario.build();
        tap(&mut runner, forest);
        tap(&mut runner, island);

        let activation = activate_benthic_and_choose_land(&mut runner, benthic, selected);

        assert_eq!(activation.prompt_options, None);
        assert_eq!(pool(&runner, P0), vec![expected]);
        assert!(
            !pool(&runner, P0).contains(&unexpected),
            "the unselected {other_color:?} land must not contribute"
        );
        assert!(!tapped(&runner, selected));
        assert!(
            tapped(&runner, other),
            "the unselected candidate land stays tapped"
        );
    }
}

/// R2: CR 106.7 ignores mana-ability costs and riders/restrictions. Vivid Crag
/// with zero charge counters, Ancient Ziggurat's spend restriction, Mana
/// Confluence's life cost, and City of Brass's tap trigger all yield the full
/// five color options without copying costs/restrictions/riders.
#[test]
fn benthic_explorers_any_color_land_ignores_costs_and_restrictions() {
    let cases: [(&str, &str, ManaType); 4] = [
        ("Vivid Crag", VIVID_CRAG_ORACLE, ManaType::Red),
        ("Ancient Ziggurat", ANCIENT_ZIGGURAT_ORACLE, ManaType::White),
        ("Mana Confluence", MANA_CONFLUENCE_ORACLE, ManaType::Green),
        ("City of Brass", CITY_OF_BRASS_ORACLE, ManaType::Blue),
    ];
    for (name, oracle, chosen) in cases {
        let mut scenario = new_scenario();
        let benthic = add_benthic_from_oracle(&mut scenario);
        let land = scenario.add_land_from_oracle(P1, name, oracle).id();
        let mut runner = scenario.build();
        {
            let object = runner.state_mut().objects.get_mut(&land).unwrap();
            object.tapped = true;
            if name == "Vivid Crag" {
                object.counters_mut(Reader::Outside).clear();
                assert!(
                    object.counters_mut(Reader::Outside).is_empty(),
                    "CR 106.7: Vivid Crag has zero charge counters on it"
                );
            }
        }

        let activation = activate_benthic_and_choose_land(&mut runner, benthic, land);

        assert_eq!(
            activation.prompt_options,
            Some(FIVE_COLORS.to_vec()),
            "{name}: CR 106.7 ignores its costs/restrictions and offers all five colors"
        );
        choose(&mut runner, chosen);
        assert_eq!(
            pool(&runner, P0),
            vec![chosen],
            "{name}: chosen color arrives"
        );
        let unit = runner.state().players[P0.0 as usize]
            .mana_pool
            .units()
            .next()
            .expect("one mana unit produced");
        assert!(
            unit.restrictions.is_empty(),
            "{name}: Benthic's mana copies no spend restriction from the land"
        );
        assert!(!tapped(&runner, land));
        assert_eq!(
            runner.state().players[P0.0 as usize].life,
            20,
            "{name}: no land trigger or life cost is copied"
        );
        assert_eq!(
            runner.state().players[P1.0 as usize].life,
            20,
            "{name}: the land's own controller pays no copied cost"
        );
    }
}

/// R2: CR 106.1b + CR 106.7 where Types includes colorless; Wastes adds {C}.
#[test]
fn benthic_explorers_produces_colorless_from_wastes() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let wastes = scenario
        .add_land_from_oracle(P1, "Wastes", WASTES_ORACLE)
        .id();
    let mut runner = scenario.build();
    tap(&mut runner, wastes);

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, wastes);

    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Colorless]);
    assert!(!tapped(&runner, wastes));
}

/// CR 608.2h + CR 106.7: Benthic read the land's mana types when the ability
/// resolves, after the untap that changes them. The board is the review's
/// explicit board: two Dampening Pulses, Ashaya (made 1/1 by Diminish),
/// Augusta and Selvala; Selvala is tapped so Augusta gives it +1/+0, making its
/// own "{G}, {T}: Add X ..." ability produce one mana of any color before the
/// untap, while after the untap it has 0 power and only Ashaya's Forest land
/// type produces {G}.
#[test]
fn benthic_explorers_reads_land_mana_types_after_untap_when_still_on_battlefield() {
    let mut scenario = new_scenario();
    scenario.add_enchantment_from_oracle(P0, "Dampening Pulse", DAMPENING_PULSE_ORACLE);
    scenario.add_enchantment_from_oracle(P0, "Dampening Pulse", DAMPENING_PULSE_ORACLE);
    let benthic = add_benthic_from_oracle(&mut scenario);
    let ashaya = scenario
        .add_creature_from_oracle(P1, "Ashaya, Soul of the Wild", 0, 0, ASHAYA_ORACLE)
        .id();
    scenario.add_creature_from_oracle(P1, "Augusta, Dean of Order", 1, 3, AUGUSTA_ORACLE);
    let selvala = scenario
        .add_creature_from_oracle(P1, "Selvala, Heart of the Wilds", 2, 3, SELVALA_ORACLE)
        .id();
    let diminish = scenario
        .add_spell_to_hand_from_oracle(P0, "Diminish", true, DIMINISH_ORACLE)
        .id();
    let dispatch = scenario
        .add_spell_to_hand_from_oracle(P0, "Dispatch", true, DISPATCH_ORACLE)
        .id();
    let mut runner = scenario.build();
    runner.cast(diminish).target_object(ashaya).resolve();
    // Tap Selvala through a real action so the tapped-status layer change is
    // requested and flushed by the engine, not pre-baked by test setup.
    runner.cast(dispatch).target_object(selvala).resolve();
    assert!(
        tapped(&runner, selvala),
        "reach-guard: Dispatch tapped Selvala through the engine action boundary"
    );
    assert_eq!(
        runner.state().objects[&selvala].power(Reader::Ability),
        Some(1),
        "reach-guard: tapped Selvala's power is 1 before Benthic untaps it"
    );

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, selvala);

    assert_eq!(
        activation.prompt_options, None,
        "after the untap Selvala has 0 power so its own ability adds nothing; Ashaya's Forest type is the only remaining type ({{G}}), auto-chosen"
    );
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
    assert!(!tapped(&runner, selvala));
}

/// CR 106.7 + CR 608.2h: castability estimation for Benthic's "that land could
/// produce" clause reads the selected land as it will exist after its untap
/// cost is paid, so it does not credit colors Selvala loses when untapped.
#[test]
fn benthic_explorers_cast_estimate_reads_land_types_after_untap() {
    let mut scenario = new_scenario();
    scenario.add_enchantment_from_oracle(P0, "Dampening Pulse", DAMPENING_PULSE_ORACLE);
    scenario.add_enchantment_from_oracle(P0, "Dampening Pulse", DAMPENING_PULSE_ORACLE);
    let _benthic = add_benthic_from_oracle(&mut scenario);
    let ashaya = scenario
        .add_creature_from_oracle(P1, "Ashaya, Soul of the Wild", 0, 0, ASHAYA_ORACLE)
        .id();
    scenario.add_creature_from_oracle(P1, "Augusta, Dean of Order", 1, 3, AUGUSTA_ORACLE);
    let selvala = scenario
        .add_creature_from_oracle(P1, "Selvala, Heart of the Wilds", 2, 3, SELVALA_ORACLE)
        .id();
    let diminish = scenario
        .add_spell_to_hand_from_oracle(P0, "Diminish", true, DIMINISH_ORACLE)
        .id();
    let dispatch = scenario
        .add_spell_to_hand_from_oracle(P0, "Dispatch", true, DISPATCH_ORACLE)
        .id();
    let ponder = scenario
        .add_spell_to_hand_from_oracle(P0, "Ponder", false, PONDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    scenario.with_library_top(
        P0,
        &["Drawn Card", "Drawn Card", "Drawn Card", "Drawn Card"],
    );
    let mut runner = scenario.build();
    runner.cast(diminish).target_object(ashaya).resolve();
    runner.cast(dispatch).target_object(selvala).resolve();
    assert_eq!(
        runner.state().objects[&selvala].power(Reader::Ability),
        Some(1)
    );

    assert!(
        !can_cast_object_now(runner.state(), P0, ponder),
        "after Benthic untaps Selvala it produces only {{G}}, so {{U}} Ponder is not castable"
    );
    assert!(
        !cast_is_offered(runner.state(), ponder),
        "Ponder must not be offered from Selvala's pre-untap colors"
    );

    let mut island_scenario = new_scenario();
    add_benthic_from_oracle(&mut island_scenario);
    let tapped_island = island_scenario.add_basic_land(P1, ManaColor::Blue);
    let ponder_pair = island_scenario
        .add_spell_to_hand_from_oracle(P0, "Ponder", false, PONDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut island_runner = island_scenario.build();
    tap(&mut island_runner, tapped_island);
    assert!(
        can_cast_object_now(island_runner.state(), P0, ponder_pair),
        "paired board: a tapped opponent Island still credits {{U}}"
    );
    assert!(cast_is_offered(island_runner.state(), ponder_pair));
}

/// R2: CR 106.7 replacement-aware could-produce reading; Contamination changes
/// an opponent Forest's snapshot to Black only, paired with Green without it.
#[test]
fn benthic_explorers_replacement_aware_snapshot() {
    let mut scenario = new_scenario();
    scenario.add_enchantment_from_oracle(P0, "Contamination", CONTAMINATION_ORACLE);
    let benthic = add_benthic_from_oracle(&mut scenario);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());
    tap(&mut runner, forest);

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);

    assert_eq!(
        activation.prompt_options, None,
        "Contamination replaces the Forest's could-produce set with {{B}} only; a single option auto-produces without a prompt"
    );
    assert_eq!(pool(&runner, P0), vec![ManaType::Black]);
    assert!(!tapped(&runner, forest));

    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    tap(&mut runner, forest);
    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);
    assert_eq!(activation.prompt_options, None);
    assert_eq!(
        pool(&runner, P0),
        vec![ManaType::Green],
        "paired no-Contamination board produces Green"
    );
}

/// R2: CR 614.17b excludes an opponent's tapped land whose untap is prevented
/// by Blossombind; a paired eligible land remains selectable and the prevented
/// land is not offered as an activation at all.
#[test]
fn benthic_explorers_prevented_untap_excluded_and_not_offered() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let dryad_arbor = scenario
        .add_creature_from_oracle(P1, "Dryad Arbor", 1, 1, DRYAD_ARBOR_ORACLE)
        .with_subtypes(vec!["Forest", "Dryad"])
        .id();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let aura = scenario
        .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
        .id();
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&dryad_arbor).unwrap();
        object.card_types.core_types.push(CoreType::Land);
        object.base_card_types.core_types.push(CoreType::Land);
    }
    tap(&mut runner, dryad_arbor);
    tap(&mut runner, forest);
    attach_aura(&mut runner, aura, dryad_arbor);

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);
    assert!(
        activation.untap_choices.contains(&forest),
        "the eligible Forest is offered in the Untap prompt, got {:?}",
        activation.untap_choices
    );
    assert!(
        !activation.untap_choices.contains(&dryad_arbor),
        "CR 614.17b: the enchanted, untap-prevented Dryad Arbor is excluded from the prompt, got {:?}",
        activation.untap_choices
    );
    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
    assert!(!tapped(&runner, forest));
    assert!(
        tapped(&runner, dryad_arbor),
        "CR 614.17b: the prevented land stayed tapped"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    // With only a prevented land, the ability is not offered and a direct
    // activation action is rejected (CR 118.3).
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let dryad_arbor = scenario
        .add_creature_from_oracle(P1, "Dryad Arbor", 1, 1, DRYAD_ARBOR_ORACLE)
        .with_subtypes(vec!["Forest", "Dryad"])
        .id();
    let aura = scenario
        .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
        .id();
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&dryad_arbor).unwrap();
        object.card_types.core_types.push(CoreType::Land);
        object.base_card_types.core_types.push(CoreType::Land);
    }
    tap(&mut runner, dryad_arbor);
    attach_aura(&mut runner, aura, dryad_arbor);
    assert!(!offers(&runner, benthic, 0));
    assert!(runner
        .act(GameAction::ActivateAbility {
            source_id: benthic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
}

/// R2: a Benthic ability with no eligible opponent tapped land (own tapped
/// land, opponent untapped land) is not in the grouped legal actions and
/// direct activation is rejected; the paired opponent tapped land offers it.
#[test]
fn benthic_explorers_no_opponent_tapped_land_not_offered() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let own_tapped = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    tap(&mut runner, own_tapped);
    assert!(!offers(&runner, benthic, 0));
    assert!(runner
        .act(GameAction::ActivateAbility {
            source_id: benthic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());

    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let opp_tapped = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    tap(&mut runner, opp_tapped);
    assert!(
        offers(&runner, benthic, 0),
        "positive pair: an opponent tapped land makes the ability legal"
    );
}

/// R2: Evolving Wilds has no mana ability, so CR 106.7/106.5 gives an empty
/// could-produce set: Benthic still pays the untap cost but adds no mana and
/// offers no colour prompt; castability credits nothing (paired Forest credit).
#[test]
fn benthic_explorers_no_mana_land_untaps_without_mana() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let wilds = scenario
        .add_land_from_oracle(P1, "Evolving Wilds", EVOLVING_WILDS_ORACLE)
        .id();
    let spell = add_green_creature_in_hand(&mut scenario);
    let mut runner = scenario.build();
    tap(&mut runner, wilds);

    assert!(offers(&runner, benthic, 0));
    assert!(
        !can_cast_object_now(runner.state(), P0, spell),
        "CR 106.5: a land that could produce nothing credits no mana"
    );
    assert!(!cast_is_offered(runner.state(), spell));

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, wilds);
    assert_eq!(activation.prompt_options, None);
    assert!(!tapped(&runner, wilds), "the untap cost is still paid");
    assert!(
        pool(&runner, P0).is_empty(),
        "no mana type can be defined, so no mana is added"
    );

    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let spell = add_green_creature_in_hand(&mut scenario);
    let mut runner = scenario.build();
    tap(&mut runner, forest);
    assert!(
        can_cast_object_now(runner.state(), P0, spell),
        "positive pair: an opponent tapped Forest credits Green"
    );
    assert!(cast_is_offered(runner.state(), spell));
    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);
    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
}

/// R2: CR 109.5 controller authority — a P1-owned Forest controlled by P0 is
/// excluded ("an opponent controls"), while a P0-owned Island controlled by P1
/// is eligible and its controller determines the could-produce reading.
#[test]
fn benthic_explorers_owner_vs_controller_filter() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let p1_owned_forest = scenario.add_basic_land(P1, ManaColor::Green);
    let p0_owned_island = scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let forest = state.objects.get_mut(&p1_owned_forest).unwrap();
        forest.base_controller = Some(P0);
        forest.controller = P0;
        let island = state.objects.get_mut(&p0_owned_island).unwrap();
        island.base_controller = Some(P1);
        island.controller = P1;
    }
    tap(&mut runner, p1_owned_forest);
    tap(&mut runner, p0_owned_island);

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, p0_owned_island);
    assert_eq!(activation.prompt_options, None);
    assert!(
        activation.untap_choices.contains(&p0_owned_island),
        "CR 109.5: the P1-controlled Island is offered, got {:?}",
        activation.untap_choices
    );
    assert!(
        !activation.untap_choices.contains(&p1_owned_forest),
        "CR 109.5: the P0-controlled Forest is not an opponent-controlled land, got {:?}",
        activation.untap_choices
    );
    assert_eq!(
        pool(&runner, P0),
        vec![ManaType::Blue],
        "the P1-controlled Island produces Blue"
    );
    assert!(!tapped(&runner, p0_owned_island));
    assert!(
        tapped(&runner, p1_owned_forest),
        "the P0-controlled Forest is not eligible for \"an opponent controls\""
    );
}

struct BenthicRishkarBoard {
    runner: GameRunner,
    benthic: ObjectId,
    factory: ObjectId,
    growth: ObjectId,
}

/// Builds the shared Benthic/Rishkar/Augusta board, animates Mishra's Factory
/// through its printed ability, then has P0 cast Floodpits Drowner onto the
/// Factory (proving the tap + stun counter through production).
/// `prior_stun_counters` seeds extra stun counters before Drowner enters so the
/// final board has that many + 1.
fn benthic_rishkar_stun_board(prior_stun_counters: u32) -> BenthicRishkarBoard {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    scenario.add_creature_from_oracle(P1, "Rishkar, Peema Renegade", 2, 2, RISHKAR_ORACLE);
    scenario.add_creature_from_oracle(P1, "Augusta, Dean of Order", 1, 3, AUGUSTA_ORACLE);
    let factory = scenario
        .add_land_from_oracle(P1, "Mishra's Factory", MISHRA_S_FACTORY_ORACLE)
        .id();
    if prior_stun_counters > 0 {
        scenario.with_counter(factory, CounterType::Stun, prior_stun_counters);
    }
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let drowner = scenario
        .add_creature_to_hand_from_oracle(P0, "Floodpits Drowner", 2, 1, FLOODPITS_DROWNER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    // P0 pays Drowner's {1}{U} with two Islands; P1 pays Factory's {1}
    // animation cost from the seeded pool.
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    // Hand priority to P1 (the active player is P0) so P1 can activate its
    // Factory's printed animation ability.
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority to P1 for the Factory animation");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach-guard: P1 holds priority for the Factory animation"
    );
    runner.activate(factory, 1).resolve();
    assert!(
        runner.state().objects[&factory]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach-guard: Mishra's Factory animated into an artifact creature"
    );
    let outcome = runner.cast(drowner).target_object(factory).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "reach-guard: Floodpits Drowner and its enters trigger must settle cleanly; got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        runner.state().objects[&factory].tapped,
        "reach-guard: Floodpits Drowner's enters trigger tapped Mishra's Factory"
    );
    assert_eq!(
        stun_counters(&runner, factory),
        prior_stun_counters + 1,
        "reach-guard: Floodpits Drowner's enters trigger added one stun counter"
    );
    assert!(
        pool(&runner, P0).is_empty(),
        "reach-guard: casting Drowner left P0's mana pool empty before Benthic resolves"
    );
    BenthicRishkarBoard {
        runner,
        benthic,
        factory,
        growth,
    }
}

/// CR 106.7 + CR 608.2h + CR 608.2k + CR 122.1d: with one stun counter on the
/// animated Mishra's Factory, Benthic Explorers' untap cost removes that
/// counter and leaves Factory tapped, so Rishkar no longer grants it
/// "{T}: Add {G}". The cost-paid cast estimate must see only Factory's own
/// {C}, withhold Giant Growth, and still offer Benthic.
#[test]
fn benthic_explorers_cast_estimate_removes_stun_counter_for_rishkar_grant() {
    let BenthicRishkarBoard {
        mut runner,
        benthic,
        factory,
        growth,
    } = benthic_rishkar_stun_board(0);
    assert_eq!(stun_counters(&runner, factory), 1);
    runner.state_mut().layers_dirty.mark_full();
    flush_layers(runner.state_mut());
    assert!(
        factory_has_rishkar_grant(&runner, factory),
        "reach-guard: the stunned animated Factory has Rishkar's granted {{T}}: Add {{G}} before the estimate"
    );
    assert!(
        !can_cast_object_now(runner.state(), P0, growth),
        "CR 106.7 + CR 122.1d: removing the sole stun counter leaves Factory without a counter, so Rishkar grants no {{G}} and Giant Growth is not castable"
    );
    assert!(
        !cast_is_offered(runner.state(), growth),
        "Giant Growth must not be offered from the pre-untap Rishkar grant"
    );
    assert!(
        offers(&runner, benthic, 0),
        "reach-guard: Benthic Explorers itself remains activatable"
    );

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, factory);

    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Colorless]);
    assert_eq!(stun_counters(&runner, factory), 0);
    assert!(
        tapped(&runner, factory),
        "CR 122.1d leaves the stunned land tapped"
    );
}

/// CR 106.7 + CR 608.2h + CR 608.2k + CR 122.1d: with two stun counters,
/// Benthic's untap cost removes one and leaves one; Factory remains a
/// counter-bearing creature so Rishkar's "{T}: Add {G}" remains alongside its
/// own {C}. Giant Growth is offered, and the activation offers Green plus
/// Colorless while the actual resolution removes exactly one counter.
#[test]
fn benthic_explorers_cast_estimate_keeps_rishkar_grant_with_second_stun_counter() {
    let BenthicRishkarBoard {
        mut runner,
        benthic,
        factory,
        growth,
    } = benthic_rishkar_stun_board(1);
    assert_eq!(stun_counters(&runner, factory), 2);
    runner.state_mut().layers_dirty.mark_full();
    flush_layers(runner.state_mut());
    assert!(
        factory_has_rishkar_grant(&runner, factory),
        "reach-guard: the stunned animated Factory has Rishkar's granted {{T}}: Add {{G}} before the estimate"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, growth),
        "CR 106.7 + CR 608.2h: after one stun counter is removed another remains, so Rishkar still grants {{G}} and Giant Growth is castable"
    );
    assert!(cast_is_offered(runner.state(), growth));
    assert!(offers(&runner, benthic, 0));

    let activation = activate_benthic_and_choose_land(&mut runner, benthic, factory);

    let options = activation
        .prompt_options
        .as_ref()
        .expect("Green and Colorless require a colour prompt");
    assert!(
        options.contains(&ManaType::Green),
        "Green from Rishkar's remaining grant, got {options:?}"
    );
    assert!(
        options.contains(&ManaType::Colorless),
        "Colorless from Factory's own ability, got {options:?}"
    );
    choose(&mut runner, ManaType::Green);
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
    assert_eq!(stun_counters(&runner, factory), 1);
    assert!(
        tapped(&runner, factory),
        "CR 122.1d leaves the stunned land tapped"
    );
}

/// R2 + R4: with only Benthic and an opponent tapped Forest, a real Llanowar
/// Elves card in hand costing {G} is offered and can be paid by activating
/// Benthic during the spell's mana window; with an untapped Forest it is not.
#[test]
fn benthic_mana_ability_is_offered_for_green_spell() {
    let mut scenario = new_scenario();
    let benthic = add_benthic_from_oracle(&mut scenario);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let elves = scenario
        .add_creature_to_hand_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    tap(&mut runner, forest);
    assert!(can_cast_object_now(runner.state(), P0, elves));
    assert!(cast_is_offered(runner.state(), elves));

    let card_id = runner.state().objects[&elves].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: elves,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual cast opens the mana payment step");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let activation = activate_benthic_and_choose_land(&mut runner, benthic, forest);
    assert_eq!(activation.prompt_options, None);
    assert_eq!(pool(&runner, P0), vec![ManaType::Green]);
    let result = runner
        .act(GameAction::PassPriority)
        .expect("finishing mana payment casts Llanowar Elves");
    assert!(result.events.iter().any(
        |event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == elves)
    ));
    assert_eq!(runner.state().objects[&elves].zone, Zone::Stack);

    let mut scenario = new_scenario();
    add_benthic_from_oracle(&mut scenario);
    scenario.add_basic_land(P1, ManaColor::Green); // untapped
    let elves = scenario
        .add_creature_to_hand_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let runner = scenario.build();
    assert!(
        !can_cast_object_now(runner.state(), P0, elves),
        "negative pair: no eligible opponent tapped land credits no mana"
    );
    assert!(!cast_is_offered(runner.state(), elves));
}
