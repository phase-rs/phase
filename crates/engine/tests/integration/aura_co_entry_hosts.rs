//! CR 303.4f + CR 614.12: an Aura put onto the battlefield in the same event as
//! other permanents chooses its host on the board before that event. A permanent
//! entering at the same time is never a host, none of its continuous effects
//! applies to the hosts, and the host so chosen is the one the Aura is attached
//! to (Retether ruling 2007-02-01; Replenish ruling 2005-08-01: "Auras can only be
//! placed on permanents that were on the battlefield before this effect started to
//! resolve."). CR 303.4g: with no such host the Aura stays where it was.
//! Known gap: a token Aura's own characteristics (colors, types, enchant ability)
//! are still read from its live object, where an earlier token of the same batch
//! can apply a static.
//!
//! The engine moves the members of one event one at a time, in a deterministic
//! order, so every test asserts the order it observed.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChoiceType, ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const REPLENISH: &str = "Return all enchantment cards from your graveyard to the battlefield. (Auras with nothing to enchant remain in your graveyard.)";
const GENESIS_WAVE: &str = "Reveal the top X cards of your library. You may put any number of permanent cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.";
const SECOND_HARVEST: &str =
    "For each token you control, create a token that's a copy of that permanent.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const MONSTROUS_RAGE: &str = "Target creature gets +2/+0 until end of turn. Create a Monster Role token attached to it. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1 and has trample.)";
const ESTRID: &str = "[+2]: Untap each enchanted permanent you control.\n[−1]: Create a white Aura enchantment token named Mask attached to another target permanent. The token has enchant permanent and umbra armor.\n[−7]: Mill seven cards. Return all non-Aura enchantment cards from your graveyard to the battlefield, then do the same for Aura cards.\nEstrid, the Masked can be your commander.";
const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";
const TATTOO_WARD: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has protection from enchantments. This effect doesn't remove this Aura.\nSacrifice this Aura: Destroy target enchantment.";
const FLICKERING_WARD: &str = "Enchant creature\nAs this Aura enters, choose a color.\nEnchanted creature has protection from the chosen color. This effect doesn't remove this Aura.\n{W}: Return this Aura to its owner's hand.";
const ANIMATE_DEAD: &str = "Enchant creature card in a graveyard\nWhen this Aura enters, if it's on the battlefield, it loses \"enchant creature card in a graveyard\" and gains \"enchant creature put onto the battlefield with this Aura.\" Return enchanted creature card to the battlefield under your control and attach this Aura to it. When this Aura leaves the battlefield, that creature's controller sacrifices it.\nEnchanted creature gets -1/-0.";
const SIONA: &str = "When Siona enters, look at the top seven cards of your library. You may reveal an Aura card from among them and put it into your hand. Put the rest on the bottom of your library in a random order.\nWhenever an Aura you control becomes attached to a creature you control, create a 1/1 white Human Soldier creature token.";
const OPALESCENCE: &str = "Each other non-Aura enchantment is a creature in addition to its other types and has base power and base toughness each equal to its mana value.";
const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";
const GRAFDIGGERS_CAGE: &str = "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.";
const ORB_OF_DREAMS: &str = "Permanents enter tapped.";
const ARCHELOS: &str = "As long as Archelos is tapped, other permanents enter tapped.\nAs long as Archelos is untapped, other permanents enter untapped.";
const GRIM_GUARDIAN: &str = "Constellation — Whenever this creature or another enchantment you control enters, each opponent loses 1 life.";
const SONG_OF_THE_DRYADS: &str =
    "Enchant permanent\nEnchanted permanent is a colorless Forest land.";
const YENNA: &str = "{2}, {T}: Choose target enchantment you control that doesn't have the same name as another permanent you control. Create a token that's a copy of it, except it isn't legendary. If the token is an Aura, untap Yenna, then scry 2. Activate only as a sorcery.";
const PARALLEL_LIVES: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";

const ORB_NAME: &str = "Orb of Dreams";
const ARCHELOS_NAME: &str = "Archelos, Lagoon Mystic";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

/// An Aura card with its printed Oracle text, in `zone`.
fn aura_card(
    scenario: &mut GameScenario,
    zone: Zone,
    name: &str,
    oracle: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    let mut builder = match zone {
        Zone::Graveyard => scenario.add_spell_to_graveyard(P0, name, false),
        Zone::Hand => scenario.add_spell_to_hand(P0, name, false),
        Zone::Library => scenario.add_spell_to_library_top(P0, name, false),
        other => panic!("no Aura card builder for {other:?}"),
    };
    builder
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], oracle)
        .with_mana_cost(mana_cost)
        .id()
}

/// Fang of Shigeki ({G}, Enchantment Creature — Snake Ninja 1/1, "Deathtouch"),
/// as a card in `zone`. Its enchantment type is installed after the build
/// ([`make_enchantment_creature`]): the scenario builders stage one core type.
fn fang_of_shigeki(scenario: &mut GameScenario, zone: Zone) -> ObjectId {
    match zone {
        Zone::Graveyard => scenario
            .add_creature_to_graveyard(P0, "Fang of Shigeki", 1, 1)
            .deathtouch()
            .with_mana_cost(cost(vec![ManaCostShard::Green], 0))
            .id(),
        Zone::Library => scenario
            .add_creature_to_library_top(P0, "Fang of Shigeki", 1, 1)
            .deathtouch()
            .with_mana_cost(cost(vec![ManaCostShard::Green], 0))
            .id(),
        other => panic!("no Fang of Shigeki builder for {other:?}"),
    }
}

/// Fang of Shigeki is an Enchantment Creature — Snake Ninja.
fn make_enchantment_creature(runner: &mut GameRunner, id: ObjectId) {
    let object = runner.state_mut().objects.get_mut(&id).unwrap();
    object.card_types.core_types = vec![CoreType::Enchantment, CoreType::Creature];
    object.card_types.subtypes = vec!["Snake".to_string(), "Ninja".to_string()];
    object.base_card_types = object.card_types.clone();
}

fn sorcery(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn orb_and_archelos(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let orb = scenario
        .add_artifact_from_oracle(P0, ORB_NAME, ORB_OF_DREAMS)
        .id();
    let archelos = scenario
        .add_creature_from_oracle(P0, ARCHELOS_NAME, 2, 4, ARCHELOS)
        .id();
    (orb, archelos)
}

fn genesis_wave(scenario: &mut GameScenario) -> ObjectId {
    let wave = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Wave", false, GENESIS_WAVE)
        .with_mana_cost(cost(
            vec![
                ManaCostShard::X,
                ManaCostShard::Green,
                ManaCostShard::Green,
                ManaCostShard::Green,
            ],
            0,
        ))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    wave
}

/// What the drive saw, in order.
#[derive(Default)]
struct Log {
    events: Vec<GameEvent>,
    /// `(Aura, offered hosts)` per `ReturnAsAuraTarget` prompt.
    host_prompts: Vec<(ObjectId, Vec<TargetRef>)>,
    /// The candidates' source names per `ReplacementChoice` prompt.
    replacement_prompts: Vec<Vec<String>>,
    named_prompts: usize,
    dig_prompts: usize,
    scry_prompts: usize,
    /// Host and replacement-ordering prompts, in the order they were asked.
    prompt_sequence: Vec<Prompt>,
    /// `(copier, offered copy sources)` per `CopyTargetChoice` prompt.
    copy_prompts: Vec<(ObjectId, Vec<ObjectId>)>,
}

/// A prompt in [`Log::prompt_sequence`], with the object it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prompt {
    /// A `ReturnAsAuraTarget` host choice for this Aura.
    Host(ObjectId),
    /// A CR 616.1 ordering choice for this object's zone change.
    Replacement(ObjectId),
}

impl Log {
    /// The objects that entered the battlefield, in order.
    fn entered(&self) -> Vec<ObjectId> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(from),
                    to: Zone::Battlefield,
                    ..
                } if *from != Zone::Stack && *from != Zone::Battlefield => Some(*object_id),
                _ => None,
            })
            .collect()
    }

    fn attached(&self, aura: ObjectId) -> Vec<TargetRef> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::Attached {
                    attachment_id,
                    target,
                } if *attachment_id == aura => Some(target.clone()),
                _ => None,
            })
            .collect()
    }
}

/// How the drive answers each prompt.
struct Answers<'a> {
    /// The host for an Aura, given the offered list.
    host: &'a dyn Fn(ObjectId, &[TargetRef]) -> TargetRef,
    /// Replacement candidates to apply first, by source name, most preferred first.
    replacement_first: &'a [&'a str],
    /// The object a `CopyTargetChoice` prompt copies, given the offered list.
    copy_source: &'a dyn Fn(ObjectId, &[ObjectId]) -> ObjectId,
    color: &'a str,
}

fn first_copy_source(_: ObjectId, offered: &[ObjectId]) -> ObjectId {
    offered
        .first()
        .copied()
        .unwrap_or_else(|| panic!("a copy source is offered, got {offered:?}"))
}

fn second_listed(_: ObjectId, offered: &[TargetRef]) -> TargetRef {
    offered
        .get(1)
        .cloned()
        .unwrap_or_else(|| panic!("a second host is offered, got {offered:?}"))
}

/// Answer every prompt until priority with an empty stack.
fn drive(runner: &mut GameRunner, log: &mut Log, answers: &Answers<'_>) {
    for _ in 0..80 {
        let waiting = runner.state().waiting_for.clone();
        let action = match &waiting {
            WaitingFor::ReturnAsAuraTarget {
                returned_id,
                legal_targets,
                ..
            } => {
                log.host_prompts.push((*returned_id, legal_targets.clone()));
                log.prompt_sequence.push(Prompt::Host(*returned_id));
                GameAction::ChooseTarget {
                    target: Some((answers.host)(*returned_id, legal_targets)),
                }
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let names: Vec<String> = candidates
                    .iter()
                    .map(|candidate| candidate.source_name.clone())
                    .collect();
                let index = answers
                    .replacement_first
                    .iter()
                    .find_map(|wanted| names.iter().position(|name| name == wanted))
                    .unwrap_or_else(|| panic!("no preferred replacement among {names:?}"));
                log.replacement_prompts.push(names);
                let subject = runner
                    .state()
                    .pending_replacement
                    .as_ref()
                    .and_then(|pending| pending.proposed.affected_object_id())
                    .expect("an ordering prompt is about one object's event");
                log.prompt_sequence.push(Prompt::Replacement(subject));
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::CopyTargetChoice {
                source_id,
                valid_targets,
                ..
            } => {
                log.copy_prompts.push((*source_id, valid_targets.clone()));
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object((answers.copy_source)(
                        *source_id,
                        valid_targets,
                    ))),
                }
            }
            WaitingFor::NamedChoice { .. } => {
                log.named_prompts += 1;
                GameAction::ChooseOption {
                    choice: answers.color.to_string(),
                }
            }
            WaitingFor::DigChoice {
                selectable_cards, ..
            } => {
                log.dig_prompts += 1;
                GameAction::SelectCards {
                    cards: selectable_cards.clone(),
                }
            }
            WaitingFor::ScryChoice { cards, .. } => {
                log.scry_prompts += 1;
                GameAction::SelectCards {
                    cards: cards.clone(),
                }
            }
            // CR 101.4c: the player picks the order; this driver takes the first one offered.
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            // CR 603.3b: identical triggers; their order does not matter here.
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt: {other:?}"),
        };
        let result = runner
            .act(action)
            .unwrap_or_else(|error| panic!("the answer is accepted: {error:?}"));
        log.events.extend(result.events);
    }
    panic!("the drive did not settle");
}

fn cast_and_drive(runner: &mut GameRunner, spell: ObjectId, answers: &Answers<'_>) -> Log {
    let outcome = runner.cast(spell).resolve();
    let mut log = Log {
        events: outcome.events().to_vec(),
        ..Log::default()
    };
    drive(runner, &mut log, answers);
    log
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "settled at priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn host(runner: &GameRunner, id: ObjectId) -> Option<TargetRef> {
    runner.state().objects[&id]
        .attached_to
        .map(|target| match target.as_object() {
            Some(object) => TargetRef::Object(object),
            None => panic!("an Aura on a player here: {target:?}"),
        })
}

fn soldier_tokens(runner: &GameRunner) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[*id];
            object.is_token && object.name.contains("Soldier")
        })
        .count()
}

const FIRST_OFFERED: &dyn Fn(ObjectId, &[TargetRef]) -> TargetRef =
    &|_, offered: &[TargetRef]| offered[0].clone();

/// T1: two Auras returned with an enchantment creature that enters first; both
/// host prompts list only the creatures that were on the battlefield, also the
/// second, after the first prompt's pause.
#[test]
fn replenish_host_prompts_exclude_an_enchantment_creature_returned_with_them() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let first = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let second = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(
        log.entered(),
        vec![fang, first, second],
        "observed order: the enchantment creature enters before either Aura"
    );
    let offered = vec![TargetRef::Object(bear), TargetRef::Object(ox)];
    assert_eq!(
        log.host_prompts,
        vec![(first, offered.clone()), (second, offered)],
        "CR 303.4f: only the creatures on the battlefield before Replenish are hosts"
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(host(&runner, fang), None);
    for aura in [first, second] {
        assert_eq!(zone(&runner, aura), Zone::Battlefield);
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)));
    }
}

/// T2: CR 303.4g. The only creature is one returned with the Aura, so the Aura
/// has no legal host and stays in the graveyard.
#[test]
fn an_aura_whose_only_host_would_be_returned_with_it_stays_in_the_graveyard() {
    let mut scenario = scenario();
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let holy = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(
        log.entered(),
        vec![fang],
        "the creature entered; the Aura did not"
    );
    assert!(log.host_prompts.is_empty());
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert!(log.attached(holy).is_empty());
}

/// T3: a continuous effect of a permanent returned with the Aura does not apply
/// to its host choice. Opalescence makes Glorious Anthem a creature only once it
/// is on the battlefield, so Pacifism has no host and stays in the graveyard.
#[test]
fn a_returned_permanents_continuous_effect_does_not_make_a_host() {
    let mut scenario = scenario();
    let anthem = scenario
        .add_enchantment_from_oracle(P0, "Glorious Anthem", GLORIOUS_ANTHEM)
        .with_mana_cost(cost(vec![ManaCostShard::White, ManaCostShard::White], 1))
        .id();
    let opalescence = scenario
        .add_spell_to_graveyard(P0, "Opalescence", false)
        .as_enchantment()
        .from_oracle_text(OPALESCENCE)
        .with_mana_cost(cost(vec![ManaCostShard::White, ManaCostShard::White], 2))
        .id();
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![opalescence]);
    assert!(
        runner.state().objects[&anthem]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach: Opalescence makes Glorious Anthem a creature once it is on the battlefield"
    );
    assert!(log.host_prompts.is_empty());
    assert_settled(&runner);
    assert_eq!(zone(&runner, pacifism), Zone::Graveyard);
    assert!(log.attached(pacifism).is_empty());
}

/// T4: Retether's ruling R1 through Replenish. Tattoo Ward enters first, on
/// Siona; Holy Strength's host is judged before Tattoo Ward's protection exists,
/// so it enters attached to Siona too, and CR 704.5m then puts it into the
/// graveyard. Both attachments make a Soldier.
#[test]
fn a_host_judged_before_a_returned_auras_protection_is_attached() {
    let mut scenario = scenario();
    let siona = scenario
        .add_creature_from_oracle(P0, "Siona, Captain of the Pyleas", 2, 2, SIONA)
        .id();
    let tattoo = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Tattoo Ward",
        TATTOO_WARD,
        cost(vec![ManaCostShard::White], 2),
    );
    let holy = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(
        log.entered(),
        vec![tattoo, holy],
        "observed order: Tattoo Ward enters first"
    );
    assert_eq!(log.attached(tattoo), vec![TargetRef::Object(siona)]);
    assert_eq!(
        log.attached(holy),
        vec![TargetRef::Object(siona)],
        "R1: Holy Strength is attached to the host judged before Tattoo Ward entered"
    );
    assert_settled(&runner);
    assert_eq!(host(&runner, tattoo), Some(TargetRef::Object(siona)));
    assert_eq!(
        zone(&runner, holy),
        Zone::Graveyard,
        "CR 704.5m: protection from enchantments then makes Holy Strength's host illegal"
    );
    assert_eq!(soldier_tokens(&runner), 2, "both attachments trigger Siona");
}

/// T5: as T4 with a second creature, so each host is a choice; the last member's
/// host-choice resume attaches the host judged before Tattoo Ward entered.
#[test]
fn a_chosen_host_judged_before_a_returned_auras_protection_is_attached() {
    let mut scenario = scenario();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let siona = scenario
        .add_creature_from_oracle(P0, "Siona, Captain of the Pyleas", 2, 2, SIONA)
        .id();
    let tattoo = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Tattoo Ward",
        TATTOO_WARD,
        cost(vec![ManaCostShard::White], 2),
    );
    let holy = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![tattoo, holy], "observed order");
    let offered = vec![TargetRef::Object(ox), TargetRef::Object(siona)];
    assert_eq!(
        log.host_prompts,
        vec![(tattoo, offered.clone()), (holy, offered)],
        "R1: Siona is still offered to Holy Strength"
    );
    assert_eq!(log.attached(holy), vec![TargetRef::Object(siona)]);
    assert_settled(&runner);
    assert_eq!(host(&runner, tattoo), Some(TargetRef::Object(siona)));
    assert_eq!(zone(&runner, holy), Zone::Graveyard, "CR 704.5m");
    assert_eq!(soldier_tokens(&runner), 2);
}

/// T6: a staged return whose members paused for replacement ordering (Orb of
/// Dreams and Archelos) and were approved: the Aura entering after the
/// enchantment creature is not offered it.
#[test]
fn a_staged_return_approved_after_ordering_still_excludes_the_co_entrant() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let (_orb, archelos) = orb_and_archelos(&mut scenario);
    let holy = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Holy Strength",
        HOLY_STRENGTH,
        cost(vec![ManaCostShard::White], 0),
    );
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[ARCHELOS_NAME],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert!(
        !log.replacement_prompts.is_empty(),
        "reach: ordering prompts"
    );
    assert_eq!(log.entered(), vec![holy, fang, pacifism], "observed order");
    let offered = vec![TargetRef::Object(bear), TargetRef::Object(archelos)];
    assert_eq!(
        log.host_prompts,
        vec![(holy, offered.clone()), (pacifism, offered)],
        "the enchantment creature that entered before Pacifism is not offered"
    );
    assert_settled(&runner);
    for aura in [holy, pacifism] {
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(bear)));
    }
    for entrant in [holy, fang, pacifism] {
        assert!(
            runner.state().objects[&entrant].tapped,
            "Orb of Dreams applied last"
        );
    }
}

/// T7: Estrid, the Masked [−7]: "then do the same for Aura cards" is a second
/// event, so its Aura may enchant a creature the first instruction returned.
#[test]
fn a_later_instructions_aura_may_enchant_an_earlier_arrival() {
    let mut scenario = scenario();
    let estrid = scenario
        .add_planeswalker_from_oracle(P0, "Estrid, the Masked", "Estrid", 8, ESTRID)
        .id();
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    for index in 0..7 {
        scenario.add_spell_to_library_top(P0, &format!("Filler {index}"), false);
    }
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let outcome = runner.activate(estrid, 2).resolve();
    let mut log = Log {
        events: outcome.events().to_vec(),
        ..Log::default()
    };
    drive(
        &mut runner,
        &mut log,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![fang, pacifism]);
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(
        host(&runner, pacifism),
        Some(TargetRef::Object(fang)),
        "the creature returned by the first instruction is a legal host"
    );
}

/// T8: a card returned in the same event is not a host in its old zone either.
/// Animate Dead's only creature card in a graveyard is the enchantment creature
/// Replenish is returning, so Animate Dead never enters.
#[test]
fn animate_dead_is_not_offered_a_creature_card_returned_with_it() {
    let mut scenario = scenario();
    scenario.add_basic_land(P0, ManaColor::Black);
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let animate = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Animate Dead",
        ANIMATE_DEAD,
        cost(vec![ManaCostShard::Black], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![fang], "Animate Dead never enters");
    assert!(log.attached(animate).is_empty());
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(zone(&runner, animate), Zone::Graveyard);
}

/// T9: CR 614.17d. A card the event leaves where it was (Grafdigger's Cage keeps
/// the creature card in the graveyard) is not entering at the same time, so it
/// stays a legal host: Animate Dead enters attached to it, its trigger can't
/// return it, and CR 704.5m takes Animate Dead.
#[test]
fn a_returned_card_a_cant_enter_effect_keeps_in_place_stays_a_host() {
    let mut scenario = scenario();
    scenario
        .add_artifact_from_oracle(P0, "Grafdigger's Cage", GRAFDIGGERS_CAGE)
        .id();
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let animate = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Animate Dead",
        ANIMATE_DEAD,
        cost(vec![ManaCostShard::Black], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![animate]);
    assert_eq!(
        log.attached(animate),
        vec![TargetRef::Object(fang)],
        "the card Grafdigger's Cage keeps in the graveyard is Animate Dead's host"
    );
    assert_settled(&runner);
    assert_eq!(
        zone(&runner, fang),
        Zone::Graveyard,
        "reach: the card stays"
    );
    assert_eq!(zone(&runner, animate), Zone::Graveyard, "CR 704.5m");
}

/// T9b: CR 614.17d + CR 614.12. Whether Grafdigger's Cage keeps a returned card
/// in place is judged on the board before the event, so an Aura returned with it
/// that switches the Cage off (Song of the Dryads makes it a colorless Forest land)
/// does not take Animate Dead's host away. Fang is processed first and stays,
/// Song enchants the Cage, and Animate Dead enters attached to Fang; its trigger
/// then resolves with the Cage switched off, so Fang returns and Animate Dead is
/// attached to it.
#[test]
fn a_cage_switched_off_by_a_returned_aura_still_kept_its_card_in_place() {
    let mut scenario = scenario();
    let cage = scenario
        .add_artifact_from_oracle(P0, "Grafdigger's Cage", GRAFDIGGERS_CAGE)
        .id();
    // Creation order chosen so the engine processes Fang, Song, Animate Dead
    // (pinned below).
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let song = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Song of the Dryads",
        SONG_OF_THE_DRYADS,
        cost(vec![ManaCostShard::Green], 2),
    );
    let animate = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Animate Dead",
        ANIMATE_DEAD,
        cost(vec![ManaCostShard::Black], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![song, animate, fang], "observed order");
    // Order pin: Fang enters only after Replenish has resolved, through Animate
    // Dead's trigger. Processed after Song, the live Cage would no longer stop it
    // and Fang would enter during Replenish.
    let position = |wanted: &dyn Fn(&GameEvent) -> bool| {
        log.events
            .iter()
            .position(wanted)
            .expect("the event was observed")
    };
    let replenish_resolved = position(
        &|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == replenish),
    );
    let fang_entered = position(&|event| {
        matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if *object_id == fang
        )
    });
    assert!(
        replenish_resolved < fang_entered,
        "Fang stayed in the graveyard through Replenish"
    );
    assert_eq!(log.attached(song), vec![TargetRef::Object(cage)]);
    assert_eq!(
        log.attached(animate).first(),
        Some(&TargetRef::Object(fang)),
        "the card the Cage kept in the graveyard is Animate Dead's host"
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, cage), Zone::Battlefield);
    assert!(
        runner.state().objects[&cage]
            .card_types
            .core_types
            .contains(&CoreType::Land),
        "reach: Song made the Cage a land"
    );
    assert_eq!(host(&runner, song), Some(TargetRef::Object(cage)));
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(zone(&runner, animate), Zone::Battlefield);
    assert_eq!(host(&runner, animate), Some(TargetRef::Object(fang)));
}

/// T10: a dig producer delivered outside a staged batch (Genesis Wave).
#[test]
fn genesis_wave_host_prompt_excludes_a_permanent_put_with_the_aura() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let pacifism = aura_card(
        &mut scenario,
        Zone::Library,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let fang = fang_of_shigeki(&mut scenario, Zone::Library);
    let wave = genesis_wave(&mut scenario);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);

    let outcome = runner.cast(wave).x(2).resolve();
    let mut log = Log {
        events: outcome.events().to_vec(),
        ..Log::default()
    };
    drive(
        &mut runner,
        &mut log,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.dig_prompts, 1, "reach: the dig choice was answered");
    assert_eq!(log.entered(), vec![fang, pacifism], "observed order");
    assert_eq!(
        log.host_prompts,
        vec![(
            pacifism,
            vec![TargetRef::Object(bear), TargetRef::Object(ox)]
        )]
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(host(&runner, pacifism), Some(TargetRef::Object(ox)));
}

/// T11: a token batch. Raise the Alarm makes the creature tokens and Monstrous
/// Rage the Monster Role; Second Harvest copies the creature tokens before the
/// Role, and the Role copy is not offered a creature token copied with it.
#[test]
fn second_harvest_role_copy_is_not_offered_the_token_copied_with_it() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let alarm = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .with_mana_cost(ManaCost::zero())
        .id();
    let rage = scenario
        .add_spell_to_hand_from_oracle(P0, "Monstrous Rage", true, MONSTROUS_RAGE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let harvest = scenario
        .add_spell_to_hand_from_oracle(P0, "Second Harvest", true, SECOND_HARVEST)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(alarm).resolve();
    let soldiers: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.name == "Soldier Token"
        })
        .collect();
    assert_eq!(
        soldiers.len(),
        2,
        "reach: Raise the Alarm made two Soldiers"
    );
    runner.cast(rage).target_object(bear).resolve();
    let role = *runner.state().objects[&bear]
        .attachments
        .first()
        .expect("reach: Monstrous Rage attached a Monster Role to the Bear");
    let before: Vec<ObjectId> = runner.state().battlefield.iter().copied().collect();

    let log = cast_and_drive(
        &mut runner,
        harvest,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    let new_tokens: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| !before.contains(id))
        .collect();
    let soldier_copies: Vec<ObjectId> = new_tokens
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Soldier Token")
        .collect();
    assert_eq!(
        soldier_copies.len(),
        2,
        "reach: both creature tokens were copied"
    );
    let role_copy = *new_tokens
        .iter()
        .find(|id| runner.state().objects[*id].name == "Monster Role")
        .expect("the Role was copied");
    let created: Vec<ObjectId> = log
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        created,
        vec![soldier_copies[0], soldier_copies[1], role_copy],
        "observed order: both creature tokens are copied before the Role"
    );
    let offered = vec![
        TargetRef::Object(bear),
        TargetRef::Object(soldiers[0]),
        TargetRef::Object(soldiers[1]),
    ];
    assert_eq!(
        log.host_prompts,
        vec![(role_copy, offered)],
        "the creature tokens copied with the Role are not hosts"
    );
    assert_settled(&runner);
    assert_eq!(
        host(&runner, role_copy),
        Some(TargetRef::Object(soldiers[0]))
    );
    assert_eq!(host(&runner, role), Some(TargetRef::Object(bear)));
}

/// T11b: CR 303.4f + CR 614.12 through a real host prompt. Parallel Lives
/// doubles Yenna's copy of Tattoo Ward, and both copies choose the same Bear. The
/// first copy gives the Bear protection from enchantments, so the second attaches
/// only because the answer is judged on the board before the batch. Each copy then
/// gives the Bear protection from the other, so CR 704.5m takes both.
#[test]
fn yenna_doubled_tattoo_ward_copies_both_attach_to_the_chosen_creature() {
    let mut scenario = scenario();
    // {2} generic for Yenna's activation cost.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let yenna = scenario
        .add_creature_from_oracle(P0, "Yenna, Redtooth Regent", 4, 4, YENNA)
        .id();
    let lives = scenario
        .add_enchantment_from_oracle(P0, "Parallel Lives", PARALLEL_LIVES)
        .id();
    let anchor = scenario.add_creature(P0, "Anchor", 2, 2).id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ward = aura_card(
        &mut scenario,
        Zone::Hand,
        "Tattoo Ward",
        TATTOO_WARD,
        ManaCost::zero(),
    );
    // Scry 2 has two cards to look at.
    scenario.add_card_to_library_top(P0, "Library One");
    scenario.add_card_to_library_top(P0, "Library Two");
    let mut runner = scenario.build();
    runner.cast(ward).target_object(anchor).resolve();
    assert_eq!(
        host(&runner, ward),
        Some(TargetRef::Object(anchor)),
        "reach: Tattoo Ward is on the Anchor"
    );

    let outcome = runner.activate(yenna, 0).target_object(ward).resolve();
    let mut log = Log {
        events: outcome.events().to_vec(),
        ..Log::default()
    };
    let choose_bear = |_: ObjectId, offered: &[TargetRef]| {
        assert!(
            offered.contains(&TargetRef::Object(bear)),
            "the Bear is offered: {offered:?}"
        );
        TargetRef::Object(bear)
    };
    drive(
        &mut runner,
        &mut log,
        &Answers {
            host: &choose_bear,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    let copies: Vec<ObjectId> = log
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                object_id, name, ..
            } if name == "Tattoo Ward" => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 2, "reach: Parallel Lives made two copies");
    let (copy1, copy2) = (copies[0], copies[1]);
    assert_eq!(
        log.host_prompts
            .iter()
            .map(|(aura, _)| *aura)
            .collect::<Vec<_>>(),
        vec![copy1, copy2],
        "reach: one host prompt per copy"
    );
    let offered = &log.host_prompts[0].1;
    assert_eq!(
        &log.host_prompts[1].1, offered,
        "the second copy is offered the hosts the first was"
    );
    assert!(offered.contains(&TargetRef::Object(yenna)));
    assert!(
        !offered.contains(&TargetRef::Object(anchor)),
        "the Anchor has protection from enchantments"
    );
    assert_eq!(log.attached(copy1), vec![TargetRef::Object(bear)]);
    assert_eq!(
        log.attached(copy2),
        vec![TargetRef::Object(bear)],
        "the chosen host is judged without the first copy's protection"
    );
    assert_eq!(log.scry_prompts, 1, "the scry 2 rider survived the prompts");
    assert_settled(&runner);
    for copy in [copy1, copy2] {
        assert!(
            log.events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    ..
                } if *object_id == copy
            )),
            "CR 704.5m: copy {copy:?} left for the graveyard"
        );
        assert!(!runner.state().battlefield.contains(&copy));
    }
    assert_eq!(host(&runner, ward), Some(TargetRef::Object(anchor)));
    for permanent in [bear, yenna, lives] {
        assert_eq!(zone(&runner, permanent), Zone::Battlefield);
    }
    assert!(
        !runner.state().objects[&yenna].tapped,
        "the untap rider survived the prompts"
    );
}

/// T16: a lone Aura return paused for replacement ordering outside a staged
/// batch gets the CR 303.4f host choice on its resume.
#[test]
fn a_lone_aura_return_resumed_after_ordering_offers_its_hosts() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let (_orb, archelos) = orb_and_archelos(&mut scenario);
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &|_, offered: &[TargetRef]| {
                assert!(offered.contains(&TargetRef::Object(bear)));
                TargetRef::Object(bear)
            },
            replacement_first: &[ARCHELOS_NAME],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert!(
        !log.replacement_prompts.is_empty(),
        "reach: ordering prompt"
    );
    assert_eq!(
        log.host_prompts,
        vec![(
            pacifism,
            vec![TargetRef::Object(bear), TargetRef::Object(archelos)]
        )]
    );
    assert_settled(&runner);
    assert_eq!(host(&runner, pacifism), Some(TargetRef::Object(bear)));
    assert!(runner.state().objects[&pacifism].tapped, "Orb applied last");
}

/// T17: the entry observers see that entry once across the host prompt.
#[test]
fn a_resumed_lone_aura_entry_triggers_constellation_once() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    orb_and_archelos(&mut scenario);
    let guardian = scenario
        .add_creature_from_oracle(P0, "Grim Guardian", 1, 4, GRIM_GUARDIAN)
        .id();
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&guardian).unwrap();
        object.card_types.core_types = vec![CoreType::Enchantment, CoreType::Creature];
        object.card_types.subtypes = vec!["Zombie".to_string()];
        object.base_card_types = object.card_types.clone();
    }
    let life_before = runner.state().players[P1.0 as usize].life;

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &|_, _| TargetRef::Object(bear),
            replacement_first: &[ARCHELOS_NAME],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert!(
        !log.replacement_prompts.is_empty(),
        "reach: ordering prompt"
    );
    assert_eq!(log.host_prompts.len(), 1, "the host prompt was offered");
    assert_settled(&runner);
    assert_eq!(host(&runner, pacifism), Some(TargetRef::Object(bear)));
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        life_before - 1,
        "Grim Guardian triggers once for Pacifism"
    );
}

/// T18: the resumed lone entry with a single legal host attaches to it.
#[test]
fn a_resumed_lone_aura_entry_attaches_its_sole_host() {
    let mut scenario = scenario();
    let (_orb, archelos) = orb_and_archelos(&mut scenario);
    let pacifism = aura_card(
        &mut scenario,
        Zone::Graveyard,
        "Pacifism",
        PACIFISM,
        cost(vec![ManaCostShard::White], 1),
    );
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[ARCHELOS_NAME],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert!(
        !log.replacement_prompts.is_empty(),
        "reach: ordering prompt"
    );
    assert!(log.host_prompts.is_empty(), "a sole host is not a choice");
    assert_settled(&runner);
    assert_eq!(zone(&runner, pacifism), Zone::Battlefield);
    assert_eq!(host(&runner, pacifism), Some(TargetRef::Object(archelos)));
}

/// T19: Genesis Wave with Orb of Dreams and Archelos, in both orders: the host
/// prompt excludes a co-entrant processed first, a member after the Aura still
/// gets its ordering prompt and enters after the host answer, the entry events
/// are published in processing order, and Grim Guardian sees each entry once.
#[test]
fn genesis_wave_members_resumed_after_ordering_keep_hosts_and_order() {
    let mut observed_orders: Vec<Prompt> = Vec::new();
    // The kept cards are processed in the order the Genesis Wave choice lists
    // them (measured by the prompt sequence), so each iteration submits one order.
    for aura_first in [false, true] {
        let mut scenario = scenario();
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let (_orb, archelos) = orb_and_archelos(&mut scenario);
        let guardian = scenario
            .add_creature_from_oracle(P0, "Grim Guardian", 1, 4, GRIM_GUARDIAN)
            .id();
        let pacifism = aura_card(
            &mut scenario,
            Zone::Library,
            "Pacifism",
            PACIFISM,
            cost(vec![ManaCostShard::White], 1),
        );
        let fang = fang_of_shigeki(&mut scenario, Zone::Library);
        let wave = genesis_wave(&mut scenario);
        let mut runner = scenario.build();
        make_enchantment_creature(&mut runner, fang);
        {
            let object = runner.state_mut().objects.get_mut(&guardian).unwrap();
            object.card_types.core_types = vec![CoreType::Enchantment, CoreType::Creature];
            object.card_types.subtypes = vec!["Zombie".to_string()];
            object.base_card_types = object.card_types.clone();
        }
        let life_before = runner.state().players[P1.0 as usize].life;

        let outcome = runner.cast(wave).x(2).resolve();
        let mut log = Log {
            events: outcome.events().to_vec(),
            ..Log::default()
        };
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }),
            "reach: the Genesis Wave choice, got {:?}",
            runner.state().waiting_for
        );
        let kept = if aura_first {
            vec![pacifism, fang]
        } else {
            vec![fang, pacifism]
        };
        let result = runner
            .act(GameAction::SelectCards { cards: kept })
            .expect("both revealed cards may be put onto the battlefield");
        log.events.extend(result.events);
        drive(
            &mut runner,
            &mut log,
            &Answers {
                host: &|_, _| TargetRef::Object(bear),
                replacement_first: &[ARCHELOS_NAME],
                color: "White",
                copy_source: &first_copy_source,
            },
        );

        let entered = log.entered();
        let offered = vec![
            TargetRef::Object(bear),
            TargetRef::Object(archelos),
            TargetRef::Object(guardian),
        ];
        assert_eq!(
            log.host_prompts,
            vec![(pacifism, offered)],
            "aura_first={aura_first}: the co-entrant is never offered"
        );
        if aura_first {
            assert_eq!(
                log.prompt_sequence,
                vec![
                    Prompt::Replacement(pacifism),
                    Prompt::Replacement(fang),
                    Prompt::Host(pacifism),
                ],
                "CR 616.1 + CR 614.12: staged Genesis Wave decides every entry replacement                  before delivering either permanent or opening the Aura's host prompt"
            );
        } else {
            assert_eq!(
                log.prompt_sequence,
                vec![
                    Prompt::Replacement(fang),
                    Prompt::Replacement(pacifism),
                    Prompt::Host(pacifism),
                ],
                "observed order: the creature first, then the Aura's host prompt"
            );
        }
        // The entry events are published in processing order: the Aura's
        // resumed delivery waits behind the host prompt with the batch.
        let processing_order = if aura_first {
            vec![pacifism, fang]
        } else {
            vec![fang, pacifism]
        };
        assert_eq!(
            entered, processing_order,
            "aura_first={aura_first}: entry events in processing order"
        );
        observed_orders.push(log.prompt_sequence[0]);
        assert_settled(&runner);
        assert_eq!(
            runner.state().players[P1.0 as usize].life,
            life_before - 2,
            "aura_first={aura_first}: Grim Guardian triggers once per entering enchantment"
        );
        assert_eq!(zone(&runner, fang), Zone::Battlefield);
        assert_eq!(host(&runner, pacifism), Some(TargetRef::Object(bear)));
        assert!(runner.state().objects[&pacifism].tapped);
        assert!(runner.state().objects[&fang].tapped);
    }
    assert_ne!(
        observed_orders[0], observed_orders[1],
        "the two iterations process the members in different orders"
    );
}

/// T20: an Aura whose own as-enters choice paused its return gets the host
/// choice on the resume; with no host it stays in the graveyard (CR 303.4g).
#[test]
fn an_aura_paused_on_its_as_enters_choice_gets_its_host_on_the_resume() {
    for with_hosts in [true, false] {
        let mut scenario = scenario();
        let hosts: Vec<ObjectId> = if with_hosts {
            vec![
                scenario.add_creature(P0, "Bear", 2, 2).id(),
                scenario.add_creature(P0, "Ox", 2, 2).id(),
            ]
        } else {
            Vec::new()
        };
        let ward = aura_card(
            &mut scenario,
            Zone::Graveyard,
            "Flickering Ward",
            FLICKERING_WARD,
            cost(vec![ManaCostShard::White], 0),
        );
        let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            replenish,
            &Answers {
                host: &second_listed,
                replacement_first: &[],
                color: "Red",
                copy_source: &first_copy_source,
            },
        );

        assert_eq!(log.named_prompts, 1, "reach: the color was chosen");
        assert_settled(&runner);
        if with_hosts {
            let offered: Vec<TargetRef> = hosts.iter().copied().map(TargetRef::Object).collect();
            assert_eq!(log.host_prompts, vec![(ward, offered)]);
            assert_eq!(host(&runner, ward), Some(TargetRef::Object(hosts[1])));
            assert!(runner.state().objects[&ward]
                .chosen_attributes
                .contains(&ChosenAttribute::Color(ManaColor::Red)));
            assert!(
                runner.state().objects[&hosts[1]]
                    .keywords
                    .iter()
                    .any(|keyword| matches!(
                        keyword,
                        Keyword::Protection(
                            ProtectionTarget::Color(ManaColor::Red) | ProtectionTarget::ChosenColor
                        )
                    )),
                "the host has protection from the chosen color"
            );
        } else {
            assert!(log.host_prompts.is_empty());
            assert!(log.entered().is_empty(), "no battlefield entry");
            assert_eq!(zone(&runner, ward), Zone::Graveyard);
        }
    }
}

/// T21: CR 303.4f covers entries other than resolving as an Aura spell: a cast
/// Aura paused on ordering keeps its target and gets no host prompt.
#[test]
fn a_cast_aura_resumed_after_ordering_keeps_its_target() {
    for (name, oracle) in [("Pacifism", PACIFISM), ("Flickering Ward", FLICKERING_WARD)] {
        let mut scenario = scenario();
        let _bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
        orb_and_archelos(&mut scenario);
        let aura = aura_card(&mut scenario, Zone::Hand, name, oracle, ManaCost::zero());
        let mut runner = scenario.build();

        let outcome = runner.cast(aura).target_object(ox).resolve();
        let mut log = Log {
            events: outcome.events().to_vec(),
            ..Log::default()
        };
        drive(
            &mut runner,
            &mut log,
            &Answers {
                host: &|_, offered| panic!("{name}: no host prompt for a cast Aura: {offered:?}"),
                replacement_first: &[ARCHELOS_NAME],
                color: "Red",
                copy_source: &first_copy_source,
            },
        );

        assert!(
            !log.replacement_prompts.is_empty(),
            "{name}: reach: ordering prompt"
        );
        assert!(log.host_prompts.is_empty());
        assert_settled(&runner);
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)), "{name}");
    }
}

// ---------------------------------------------------------------------------
// Retether: "Only creatures can be enchanted this way." (CR 303.4f + CR 109.2)
// ---------------------------------------------------------------------------

const RETETHER: &str = "Return each Aura card from your graveyard to the battlefield. Only creatures can be enchanted this way. (Aura cards that can't enchant a creature on the battlefield remain in your graveyard.)";
const INDESTRUCTIBILITY: &str = "Enchant permanent\nEnchanted permanent has indestructible. (Effects that say \"destroy\" don't destroy that permanent. A creature with indestructible can't be destroyed by damage.)";
const CURSE_OF_THE_BLOODY_TOME: &str =
    "Enchant player\nAt the beginning of enchanted player's upkeep, that player mills two cards.";
const WILD_GROWTH: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";
const CONVINCING_MIRAGE: &str = "Enchant land\nAs this Aura enters, choose a basic land type.\nEnchanted land is the chosen type.";
const ANIMATE_LIBRARY: &str = "Enchant your library\nEnchanted library is an artifact creature on the battlefield with power and toughness each equal to the number of cards in it. It's still a library.\nIf enchanted library would leave the battlefield, exile this Aura instead.";
const KORMUS_BELL: &str = "All Swamps are 1/1 black creatures that are still lands.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";

fn retether(scenario: &mut GameScenario) -> ObjectId {
    sorcery(scenario, "Retether", RETETHER)
}

/// An Aura card with its printed Oracle text and subtypes in `owner`'s graveyard.
fn graveyard_aura(
    scenario: &mut GameScenario,
    owner: engine::types::player::PlayerId,
    name: &str,
    oracle: &str,
    subtypes: Vec<&str>,
) -> ObjectId {
    scenario
        .add_spell_to_graveyard(owner, name, false)
        .as_enchantment()
        .with_subtypes(subtypes)
        .from_oracle_text_with_keywords(&["Enchant"], oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn holy_strength(scenario: &mut GameScenario) -> ObjectId {
    graveyard_aura(scenario, P0, "Holy Strength", HOLY_STRENGTH, vec!["Aura"])
}

fn indestructibility(scenario: &mut GameScenario) -> ObjectId {
    graveyard_aura(
        scenario,
        P0,
        "Indestructibility",
        INDESTRUCTIBILITY,
        vec!["Aura"],
    )
}

fn mind_stone(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
        .id()
}

/// No entry from the graveyard to the battlefield for `aura` was published.
fn assert_stayed_in_graveyard(runner: &GameRunner, log: &Log, aura: ObjectId) {
    assert!(
        !log.entered().contains(&aura),
        "CR 303.4g: no entry event for {aura:?}"
    );
    assert!(log.attached(aura).is_empty());
    assert_eq!(zone(runner, aura), Zone::Graveyard);
}

/// R1 (Retether ruling 2007-02-01, Tattoo Ward + Holy Strength): both Auras'
/// hosts are judged before either returns, so both enter attached to Siona and
/// CR 704.5m then puts Holy Strength into the graveyard. Preservation row: the
/// restriction keeps phase 1's behaviour (Siona is a creature either way).
#[test]
fn retether_returns_tattoo_ward_and_holy_strength_onto_siona() {
    let mut scenario = scenario();
    let siona = scenario
        .add_creature_from_oracle(P0, "Siona, Captain of the Pyleas", 2, 2, SIONA)
        .id();
    let tattoo = graveyard_aura(&mut scenario, P0, "Tattoo Ward", TATTOO_WARD, vec!["Aura"]);
    let holy = holy_strength(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(log.entered(), vec![tattoo, holy], "observed order");
    assert_eq!(log.attached(tattoo), vec![TargetRef::Object(siona)]);
    assert_eq!(log.attached(holy), vec![TargetRef::Object(siona)]);
    assert_settled(&runner);
    assert_eq!(host(&runner, tattoo), Some(TargetRef::Object(siona)));
    assert_eq!(zone(&runner, holy), Zone::Graveyard, "CR 704.5m");
    assert_eq!(soldier_tokens(&runner), 2, "both attachments trigger Siona");
}

/// R2 (Retether ruling 2007-02-01): an Aura with "enchant land" may return onto
/// a land that is a creature. Kormus Bell makes the Swamp a creature, so Wild
/// Growth's only host is the Swamp, never the Forest; without Kormus Bell no
/// land is a creature and Wild Growth stays in the graveyard.
#[test]
fn retether_puts_an_enchant_land_aura_only_on_a_land_creature() {
    for with_bell in [true, false] {
        let mut scenario = scenario();
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        if with_bell {
            scenario
                .add_artifact_from_oracle(P0, "Kormus Bell", KORMUS_BELL)
                .id();
        }
        let swamp = scenario.add_basic_land(P0, ManaColor::Black);
        let _forest = scenario.add_basic_land(P0, ManaColor::Green);
        let growth = graveyard_aura(&mut scenario, P0, "Wild Growth", WILD_GROWTH, vec!["Aura"]);
        let holy = (!with_bell).then(|| holy_strength(&mut scenario));
        let spell = retether(&mut scenario);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            spell,
            &Answers {
                host: FIRST_OFFERED,
                replacement_first: &[],
                color: "White",
                copy_source: &first_copy_source,
            },
        );

        assert_settled(&runner);
        assert!(
            log.host_prompts.is_empty(),
            "with_bell={with_bell}: each Aura has one legal host, got {:?}",
            log.host_prompts
        );
        if let Some(holy) = holy {
            assert_eq!(host(&runner, holy), Some(TargetRef::Object(bear)), "reach");
            assert_stayed_in_graveyard(&runner, &log, growth);
        } else {
            assert_eq!(log.entered(), vec![growth]);
            assert_eq!(
                host(&runner, growth),
                Some(TargetRef::Object(swamp)),
                "R2: the Swamp is a creature; the Forest is not"
            );
        }
    }
}

/// CR 303.4f + CR 109.2: an "Enchant permanent" Aura is offered only the
/// creatures, not an artifact (lone member).
#[test]
fn retether_offers_an_enchant_permanent_aura_only_creatures() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let _stone = mind_stone(&mut scenario);
    let aura = indestructibility(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_eq!(
        log.host_prompts,
        vec![(aura, vec![TargetRef::Object(bear), TargetRef::Object(ox)])],
        "only the creatures are offered"
    );
    assert_settled(&runner);
    assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)));
}

/// CR 303.4f + CR 109.2: a player is never a host this way; Curse of the Bloody
/// Tome stays in the graveyard while Holy Strength returns.
#[test]
fn retether_leaves_an_enchant_player_aura_in_the_graveyard() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let curse = graveyard_aura(
        &mut scenario,
        P0,
        "Curse of the Bloody Tome",
        CURSE_OF_THE_BLOODY_TOME,
        vec!["Aura", "Curse"],
    );
    let holy = holy_strength(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_settled(&runner);
    assert_eq!(log.entered(), vec![holy], "reach: Holy Strength returns");
    assert_eq!(host(&runner, holy), Some(TargetRef::Object(bear)));
    assert_stayed_in_graveyard(&runner, &log, curse);
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.attached_to.and_then(|t| t.as_player()).is_none()),
        "no Aura is attached to a player"
    );
}

/// The staged batch carries the restriction on each member's request: both
/// Indestructibility prompts, including the second after the first answer, offer
/// only the creatures.
#[test]
fn retether_staged_members_are_each_offered_only_creatures() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let _stone = mind_stone(&mut scenario);
    let first = indestructibility(&mut scenario);
    let second = indestructibility(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    let offered = vec![TargetRef::Object(bear), TargetRef::Object(ox)];
    let prompted: Vec<ObjectId> = log.host_prompts.iter().map(|(aura, _)| *aura).collect();
    assert_eq!(prompted.len(), 2, "both Auras are asked: {prompted:?}");
    assert!(prompted.contains(&first) && prompted.contains(&second));
    for (aura, hosts) in &log.host_prompts {
        assert_eq!(hosts, &offered, "{aura:?}: only the creatures are offered");
    }
    assert_settled(&runner);
    for aura in [first, second] {
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)));
    }
}

/// CR 616.1 ordering pauses (Orb of Dreams and Archelos) with one and with two
/// Auras: after the ordering answer, the host prompts still exclude Orb of
/// Dreams, an artifact an "Enchant permanent" Aura could otherwise enchant.
#[test]
fn retether_members_resumed_after_ordering_are_offered_only_creatures() {
    for count in [1usize, 2] {
        let mut scenario = scenario();
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let (orb, archelos) = orb_and_archelos(&mut scenario);
        let auras: Vec<ObjectId> = (0..count)
            .map(|_| indestructibility(&mut scenario))
            .collect();
        let spell = retether(&mut scenario);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            spell,
            &Answers {
                host: &second_listed,
                replacement_first: &[ARCHELOS_NAME],
                color: "White",
                copy_source: &first_copy_source,
            },
        );

        assert!(
            !log.replacement_prompts.is_empty(),
            "count={count}: reach: ordering prompts"
        );
        assert_eq!(log.host_prompts.len(), count, "count={count}");
        for (aura, hosts) in &log.host_prompts {
            assert!(!hosts.contains(&TargetRef::Object(orb)), "{aura:?}");
            assert_eq!(
                hosts,
                &vec![TargetRef::Object(bear), TargetRef::Object(archelos)],
                "count={count}: {aura:?} is offered only the creatures"
            );
        }
        assert_settled(&runner);
        for aura in &auras {
            assert_eq!(host(&runner, *aura), Some(TargetRef::Object(archelos)));
            assert!(
                runner.state().objects[aura].tapped,
                "Orb of Dreams applied last"
            );
        }
    }
}

/// An Aura paused on its own as-enters choice (Convincing Mirage) keeps the
/// restriction: Kormus Bell's Swamps are offered, the Forest never is; without a
/// land creature it stays in the graveyard (CR 303.4g) while Holy Strength
/// returns.
#[test]
fn retether_as_enters_choice_keeps_the_restriction() {
    for with_bell in [true, false] {
        let mut scenario = scenario();
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        if with_bell {
            scenario
                .add_artifact_from_oracle(P0, "Kormus Bell", KORMUS_BELL)
                .id();
        }
        let swamps = [
            scenario.add_basic_land(P0, ManaColor::Black),
            scenario.add_basic_land(P0, ManaColor::Black),
        ];
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let mirage = graveyard_aura(
            &mut scenario,
            P0,
            "Convincing Mirage",
            CONVINCING_MIRAGE,
            vec!["Aura"],
        );
        let holy = (!with_bell).then(|| holy_strength(&mut scenario));
        let spell = retether(&mut scenario);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            spell,
            &Answers {
                host: &second_listed,
                replacement_first: &[],
                color: "Island",
                copy_source: &first_copy_source,
            },
        );

        assert_settled(&runner);
        if let Some(holy) = holy {
            assert_eq!(host(&runner, holy), Some(TargetRef::Object(bear)), "reach");
            assert_stayed_in_graveyard(&runner, &log, mirage);
        } else {
            assert_eq!(log.named_prompts, 1, "reach: the land type was chosen");
            let offered: Vec<TargetRef> = swamps.iter().copied().map(TargetRef::Object).collect();
            assert_eq!(log.host_prompts, vec![(mirage, offered)]);
            assert!(!log.host_prompts[0].1.contains(&TargetRef::Object(forest)));
            assert_eq!(host(&runner, mirage), Some(TargetRef::Object(swamps[1])));
        }
    }
}

/// Save and restore at each host prompt of the staged return: the restriction
/// survives the serialized state and the offers and results are unchanged.
#[test]
fn retether_restriction_survives_a_save_and_restore_at_each_host_prompt() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let _stone = mind_stone(&mut scenario);
    let first = indestructibility(&mut scenario);
    let second = indestructibility(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(spell).resolve();
    let mut prompts: Vec<(ObjectId, Vec<TargetRef>)> = Vec::new();
    for _ in 0..40 {
        let waiting = runner.state().waiting_for.clone();
        let action = match &waiting {
            WaitingFor::ReturnAsAuraTarget { .. } => {
                let saved = serde_json::to_string(runner.state()).expect("the paused state saves");
                let restored: engine::types::game_state::GameState =
                    serde_json::from_str(&saved).expect("the paused state restores");
                runner = GameRunner::from_state(restored);
                let WaitingFor::ReturnAsAuraTarget {
                    returned_id,
                    legal_targets,
                    ..
                } = runner.state().waiting_for.clone()
                else {
                    panic!("the restored game waits on the same host prompt");
                };
                prompts.push((returned_id, legal_targets.clone()));
                GameAction::ChooseTarget {
                    target: Some(second_listed(returned_id, &legal_targets)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the answer is accepted");
    }

    let offered = vec![TargetRef::Object(bear), TargetRef::Object(ox)];
    assert_eq!(prompts.len(), 2, "both Auras are asked after a restore");
    for (aura, hosts) in &prompts {
        assert_eq!(hosts, &offered, "{aura:?}: only the creatures are offered");
    }
    assert_settled(&runner);
    for aura in [first, second] {
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)));
    }
}

/// CR 109.2: only permanents are hosts this way. Animate Dead's host would be a
/// creature card in a graveyard: Replenish returns it attached to one, Retether
/// leaves it in the graveyard while Holy Strength returns.
#[test]
fn retether_never_puts_an_aura_on_a_card_in_a_graveyard() {
    for (name, oracle) in [("Replenish", REPLENISH), ("Retether", RETETHER)] {
        let mut scenario = scenario();
        let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
        let corpse = scenario
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .id();
        let animate = graveyard_aura(
            &mut scenario,
            P0,
            "Animate Dead",
            ANIMATE_DEAD,
            vec!["Aura"],
        );
        let holy = holy_strength(&mut scenario);
        let spell = sorcery(&mut scenario, name, oracle);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            spell,
            &Answers {
                host: FIRST_OFFERED,
                replacement_first: &[],
                color: "White",
                copy_source: &first_copy_source,
            },
        );

        assert_settled(&runner);
        assert_eq!(
            host(&runner, holy),
            Some(TargetRef::Object(ox)),
            "{name}: reach"
        );
        if name == "Replenish" {
            assert!(
                log.entered().contains(&animate),
                "control: Replenish returns Animate Dead"
            );
            assert_eq!(
                log.attached(animate).first(),
                Some(&TargetRef::Object(corpse)),
                "control: Animate Dead enters attached to the creature card"
            );
        } else {
            assert_stayed_in_graveyard(&runner, &log, animate);
            assert_eq!(zone(&runner, corpse), Zone::Graveyard);
        }
    }
}

/// CR 303.4g: an Aura that cannot enchant a creature on the battlefield (Animate
/// Library, "Enchant your library") stays in the graveyard, whether or not its
/// enchant ability is recorded; Holy Strength returns.
#[test]
fn retether_leaves_an_aura_without_a_creature_host_in_the_graveyard() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let library = graveyard_aura(
        &mut scenario,
        P0,
        "Animate Library",
        ANIMATE_LIBRARY,
        vec!["Aura"],
    );
    let holy = holy_strength(&mut scenario);
    let spell = retether(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: FIRST_OFFERED,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    assert_settled(&runner);
    assert_eq!(log.entered(), vec![holy], "reach: Holy Strength returns");
    assert_eq!(host(&runner, holy), Some(TargetRef::Object(bear)));
    assert_stayed_in_graveyard(&runner, &log, library);
}

/// Synthetic multi-authority row (no printed "can be enchanted this way" card
/// has a controller term; nearest printed card Retether). The restriction's
/// "you" is the instruction's controller, not the entering Aura's: the
/// opponent's Aura, entering under its owner's control, is offered only the
/// caster's creatures.
#[test]
fn a_controller_relative_host_restriction_reads_the_instructions_controller() {
    const MASS_RETURN: &str = "Return all Aura cards from all graveyards to the battlefield under their owners' control. Only creatures you control can be enchanted this way.";
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let _wolf = scenario.add_creature(P1, "Wolf", 2, 2).id();
    let _elk = scenario.add_creature(P1, "Elk", 2, 2).id();
    let theirs = graveyard_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        HOLY_STRENGTH,
        vec!["Aura"],
    );
    let ours = holy_strength(&mut scenario);
    let spell = sorcery(&mut scenario, "Mass Return", MASS_RETURN);
    let mut runner = scenario.build();

    let log = cast_and_drive(
        &mut runner,
        spell,
        &Answers {
            host: &second_listed,
            replacement_first: &[],
            color: "White",
            copy_source: &first_copy_source,
        },
    );

    let offered = vec![TargetRef::Object(bear), TargetRef::Object(ox)];
    let prompted: Vec<ObjectId> = log.host_prompts.iter().map(|(aura, _)| *aura).collect();
    assert!(
        prompted.contains(&theirs) && prompted.contains(&ours),
        "reach: both Auras are asked: {prompted:?}"
    );
    for (aura, hosts) in &log.host_prompts {
        assert_eq!(hosts, &offered, "{aura:?}: only the caster's creatures");
    }
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&theirs].controller,
        P1,
        "entered under its owner"
    );
    for aura in [theirs, ours] {
        assert_eq!(host(&runner, aura), Some(TargetRef::Object(ox)));
    }
}

// ---------------------------------------------------------------------------
// As-enters copy Auras returned in the same event (Copy Enchantment, #11790):
// the copy is realized after its entry, but its host is still chosen "as the
// Aura enters" (CR 303.4f), on the board before the return — and its copy
// source, chosen as it enters (CR 614.12a), is likewise only what was there.
// ---------------------------------------------------------------------------

const COPY_ENCHANTMENT: &str =
    "You may have this enchantment enter as a copy of any enchantment on the battlefield.";

/// Holy Strength on the battlefield attached to `host`, created by casting it.
fn pre_attached_holy_strength(runner: &mut GameRunner, aura: ObjectId, host_id: ObjectId) {
    runner.cast(aura).target_object(host_id).resolve();
    debug_assert_eq!(host(runner, aura), Some(TargetRef::Object(host_id)));
}

/// Copy Enchantment and an enchantment creature return with Replenish; the
/// copy's only pre-existing creature host auto-attaches with no prompt, and
/// the co-entering creature is neither its copy source nor its host.
#[test]
fn a_returned_copy_enchantment_aura_excludes_co_entering_card_from_copy_and_host() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let source = aura_card(
        &mut scenario,
        Zone::Hand,
        "Holy Strength",
        HOLY_STRENGTH,
        ManaCost::zero(),
    );
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let copier = scenario
        .add_spell_to_graveyard(P0, "Copy Enchantment", false)
        .as_enchantment()
        .from_oracle_text(COPY_ENCHANTMENT)
        .id();
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);
    pre_attached_holy_strength(&mut runner, source, bear);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &|_: ObjectId, offered: &[TargetRef]| {
                panic!("the sole pre-existing host auto-attaches: {offered:?}")
            },
            replacement_first: &["Copy Enchantment"],
            copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                assert_eq!(
                    offered,
                    &[source],
                    "only the pre-existing Aura is a copy source"
                );
                source
            },
            color: "White",
        },
    );

    assert_eq!(
        log.copy_prompts,
        vec![(copier, vec![source])],
        "CR 614.12a: the co-entering enchantment creature is not a copy source"
    );
    assert!(
        log.host_prompts.is_empty(),
        "CR 303.4f: one pre-existing host, no prompt: {:?}",
        log.host_prompts
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(host(&runner, fang), None, "the co-entrant is no host");
    assert_eq!(zone(&runner, copier), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&copier].name,
        "Holy Strength",
        "reach: the copy realized the source Aura"
    );
    assert_eq!(host(&runner, copier), Some(TargetRef::Object(bear)));
}

/// With two pre-existing creature hosts, the returned Copy Enchantment copy
/// of an Aura is offered only those two — never the creature entering with it.
#[test]
fn a_returned_copy_enchantment_aura_host_prompt_excludes_co_entering_card() {
    let mut scenario = scenario();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let ox = scenario.add_creature(P0, "Ox", 2, 2).id();
    let source = aura_card(
        &mut scenario,
        Zone::Hand,
        "Holy Strength",
        HOLY_STRENGTH,
        ManaCost::zero(),
    );
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let copier = scenario
        .add_spell_to_graveyard(P0, "Copy Enchantment", false)
        .as_enchantment()
        .from_oracle_text(COPY_ENCHANTMENT)
        .id();
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    let mut runner = scenario.build();
    make_enchantment_creature(&mut runner, fang);
    pre_attached_holy_strength(&mut runner, source, bear);

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &second_listed,
            replacement_first: &["Copy Enchantment"],
            copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                assert_eq!(
                    offered,
                    &[source],
                    "only the pre-existing Aura is a copy source"
                );
                source
            },
            color: "White",
        },
    );

    assert_eq!(log.copy_prompts, vec![(copier, vec![source])]);
    assert_eq!(
        log.host_prompts,
        vec![(copier, vec![TargetRef::Object(bear), TargetRef::Object(ox)])],
        "CR 303.4f: only creatures on the battlefield before Replenish are hosts"
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield);
    assert_eq!(host(&runner, fang), None);
    assert_eq!(host(&runner, copier), Some(TargetRef::Object(ox)));
}

// ---------------------------------------------------------------------------
// Review witnesses for the copied-Aura paths (CR 614.12a / CR 707.5 /
// CR 303.4f-g / CR 702.16c): graveyard copy donors are judged on the
// pre-event board, a copied Aura with no legal host never publishes an
// entry, and its protection check reads the realized Aura projected onto
// that same board.
// ---------------------------------------------------------------------------

const ECHOING_DEEPS: &str = "You may have this land enter tapped as a copy of any land card in a graveyard, except it's a Cave in addition to its other types.\n{T}: Add {C}.";
const SPLENDID_RECLAMATION: &str =
    "Return all land cards from your graveyard to the battlefield tapped.";
const CARTOUCHE_OF_KNOWLEDGE: &str =
    "Enchant creature you control\nWhen this Aura enters, draw a card.\nEnchanted creature gets +1/+1 and has flying.";
const CHAINED_TO_THE_ROCKS: &str =
    "Enchant Mountain you control\nWhen this Aura enters, exile target creature an opponent controls until this Aura leaves the battlefield.";
const REST_IN_PEACE: &str =
    "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const MYCOSYNTH_LATTICE: &str = "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.";
const OPEN_THE_VAULTS: &str = "Return all artifact and enchantment cards from all graveyards to the battlefield under their owners' control. (Auras with nothing to enchant remain in graveyards.)";
const BLACK_KNIGHT: &str = "First strike\nProtection from white";

/// F1: CR 614.12a + CR 707.2 — Echoing Deeps returned by Splendid Reclamation
/// can copy Forest, although Forest enters in the same event: the donor is
/// judged on the pre-event board, where Forest is in the graveyard, in either
/// delivery order.
#[test]
fn echoing_deeps_copies_a_land_returned_with_it_in_either_order() {
    for deeps_first in [true, false] {
        let mut scenario = scenario();
        let mut forest = None;
        let mut deeps = None;
        for which in 0..2 {
            let make_forest = (which == 0) != deeps_first;
            if make_forest {
                forest = Some(
                    scenario
                        .add_land_to_graveyard(P0, "Forest")
                        .with_subtypes(vec!["Forest"])
                        .id(),
                );
            } else {
                deeps = Some(
                    scenario
                        .add_land_to_graveyard(P0, "Echoing Deeps")
                        .from_oracle_text(ECHOING_DEEPS)
                        .id(),
                );
            }
        }
        let forest = forest.unwrap();
        let deeps = deeps.unwrap();
        let reclamation = sorcery(&mut scenario, "Splendid Reclamation", SPLENDID_RECLAMATION);
        let mut runner = scenario.build();

        let log = cast_and_drive(
            &mut runner,
            reclamation,
            &Answers {
                host: &|_: ObjectId, offered: &[TargetRef]| {
                    panic!("no Aura host prompt: {offered:?}")
                },
                replacement_first: &["Echoing Deeps"],
                copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                    assert!(
                        offered.contains(&forest),
                        "CR 614.12a: the pre-event graveyard land is a copy source: {offered:?}"
                    );
                    forest
                },
                color: "White",
            },
        );

        assert_eq!(
            log.copy_prompts,
            vec![(deeps, vec![forest])],
            "deeps_first={deeps_first}"
        );
        assert_settled(&runner);
        assert_eq!(
            zone(&runner, forest),
            Zone::Battlefield,
            "deeps_first={deeps_first}"
        );
        assert_eq!(
            zone(&runner, deeps),
            Zone::Battlefield,
            "deeps_first={deeps_first}"
        );
        let realized = &runner.state().objects[&deeps];
        assert_eq!(realized.name, "Forest", "deeps_first={deeps_first}");
        assert!(
            realized.card_types.subtypes.iter().any(|st| st == "Cave"),
            "CR 707.9b: the copy is a Cave in addition: {:?}",
            realized.card_types.subtypes
        );
        assert!(
            realized.card_types.subtypes.iter().any(|st| st == "Forest"),
            "the copied Forest subtype rides along: {:?}",
            realized.card_types.subtypes
        );
        assert!(realized.tapped, "Splendid Reclamation returns lands tapped");
    }
}

/// F2: CR 303.4g + CR 707.5 — Copy Enchantment copying Cartouche of Knowledge
/// with Replenish has no legal host (Fang enters in the same event and is
/// not one; the opponent's creature is not a creature its controller
/// controls). The copy never enters: no Cartouche draw, and Copy
/// Enchantment remains in the graveyard.
#[test]
fn a_copied_aura_with_no_legal_host_never_enters() {
    let mut scenario = scenario();
    let opp_creature = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let cartouche = scenario
        .add_enchantment_from_oracle(P1, "Cartouche of Knowledge", CARTOUCHE_OF_KNOWLEDGE)
        .from_oracle_text_with_keywords(&["Enchant"], CARTOUCHE_OF_KNOWLEDGE)
        .with_subtypes(vec!["Aura"])
        .id();
    let fang = fang_of_shigeki(&mut scenario, Zone::Graveyard);
    let copier = scenario
        .add_spell_to_graveyard(P0, "Copy Enchantment", false)
        .as_enchantment()
        .from_oracle_text(COPY_ENCHANTMENT)
        .id();
    let replenish = sorcery(&mut scenario, "Replenish", REPLENISH);
    // Seed P0's library so Cartouche's draw trigger (controlled by P0 as the
    // entering copy's controller, CR 603.3a) would actually draw a card if the
    // copy ever entered.
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&cartouche)
        .unwrap()
        .attached_to = Some(engine::game::game_object::AttachTarget::Object(
        opp_creature,
    ));
    make_enchantment_creature(&mut runner, fang);
    let hand_before = runner.state().players[0].hand.len();

    let log = cast_and_drive(
        &mut runner,
        replenish,
        &Answers {
            host: &|_: ObjectId, offered: &[TargetRef]| {
                panic!("no legal host, so no host prompt: {offered:?}")
            },
            replacement_first: &["Copy Enchantment"],
            copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                assert_eq!(
                    offered,
                    &[cartouche],
                    "CR 614.12a: only the pre-existing Aura is a copy source"
                );
                cartouche
            },
            color: "White",
        },
    );

    assert_eq!(log.copy_prompts, vec![(copier, vec![cartouche])]);
    assert!(log.host_prompts.is_empty(), "no host was ever offered");
    assert!(log.attached(copier).is_empty());
    assert_settled(&runner);
    assert_eq!(zone(&runner, fang), Zone::Battlefield, "Fang still returns");
    assert_eq!(host(&runner, fang), None);
    assert_eq!(
        zone(&runner, copier),
        Zone::Graveyard,
        "CR 303.4g: the unhostable copied Aura remains in its zone"
    );
    // CR 303.4g + CR 400.7: the copier never entered, so its incarnation is unchanged.
    let copier_incarnation = runner.state().objects[&copier].incarnation;
    assert_eq!(
        copier_incarnation, 0,
        "copier must retain its original graveyard incarnation (no entry/departure)"
    );
    // CR 303.4g + CR 707.5: the copy choice stayed pending before delivery, so
    // Copy Enchantment never changed zones at all (zero entries, zero departures).
    let copier_moves: Vec<_> = log
        .events
        .iter()
        .filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == copier))
        .collect();
    assert!(
        copier_moves.is_empty(),
        "CR 303.4g: denied graveyard-origin copy must publish zero zone changes: {copier_moves:?}"
    );
    // Fang's simultaneous entry record must not list the denied copier.
    for event in &log.events {
        if let GameEvent::ZoneChanged {
            object_id,
            to: Zone::Battlefield,
            record,
            ..
        } = event
        {
            if *object_id == fang {
                assert!(
                    !record.co_entered.contains(&copier),
                    "CR 303.4g: Fang's co_entered must not include denied copier: {:?}",
                    record.co_entered
                );
            }
        }
    }
    // CR 603.3a: P0 controls the entering copy; with P0's library seeded, zero
    // P0 draws proves Cartouche's ETB draw trigger never fired.
    let p0_draws: Vec<_> = log
        .events
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .collect();
    assert!(
        p0_draws.is_empty(),
        "Cartouche's draw trigger must not fire for P0 (no entry): {p0_draws:?}"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before - 1,
        "CR 707.5: no entry published, so Cartouche's draw never triggers for P0"
    );
}

/// Positive control for F2: when P0 DOES control a legal creature host,
/// Copy Enchantment copying opponent's Cartouche of Knowledge enters attached
/// to P0's creature and triggers Cartouche's draw for P0 (consuming the seeded
/// library card and increasing P0's hand size).
#[test]
fn a_copied_aura_with_a_legal_host_triggers_its_controllers_draw() {
    let mut scenario = scenario();
    let my_creature = scenario.add_creature(P0, "My Bear", 2, 2).id();
    let opp_creature = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let cartouche = scenario
        .add_enchantment_from_oracle(P1, "Cartouche of Knowledge", CARTOUCHE_OF_KNOWLEDGE)
        .from_oracle_text_with_keywords(&["Enchant"], CARTOUCHE_OF_KNOWLEDGE)
        .with_subtypes(vec!["Aura"])
        .id();
    let copier = scenario
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .from_oracle_text(COPY_ENCHANTMENT)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&cartouche)
        .unwrap()
        .attached_to = Some(engine::game::game_object::AttachTarget::Object(
        opp_creature,
    ));
    let hand_before = runner.state().players[0].hand.len();

    let log = cast_and_drive(
        &mut runner,
        copier,
        &Answers {
            host: &|_: ObjectId, offered: &[TargetRef]| {
                panic!("sole legal host auto-attaches: {offered:?}")
            },
            replacement_first: &["Copy Enchantment"],
            copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                assert_eq!(offered, &[cartouche]);
                cartouche
            },
            color: "White",
        },
    );

    assert_settled(&runner);
    assert_eq!(zone(&runner, copier), Zone::Battlefield);
    assert_eq!(host(&runner, copier), Some(TargetRef::Object(my_creature)));
    let p0_draws: Vec<_> = log
        .events
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .collect();
    assert_eq!(
        p0_draws.len(),
        1,
        "CR 603.3a: accepted Cartouche copy must draw 1 card for P0: {p0_draws:?}"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before,
        "casting copier (-1) and drawing from Cartouche (+1) restores P0's hand size"
    );
}

/// CR 303.4g (stack origin): a CAST Copy Enchantment becoming an Aura with
/// no legal host goes directly from the stack to its owner's graveyard with
/// zero battlefield entries across both actions and zero P0 draws.
#[test]
fn a_cast_copied_aura_with_no_legal_host_goes_to_the_graveyard() {
    let mut scenario = scenario();
    let opp_creature = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let cartouche = scenario
        .add_enchantment_from_oracle(P1, "Cartouche of Knowledge", CARTOUCHE_OF_KNOWLEDGE)
        .from_oracle_text_with_keywords(&["Enchant"], CARTOUCHE_OF_KNOWLEDGE)
        .with_subtypes(vec!["Aura"])
        .id();
    let copier = scenario
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .from_oracle_text(COPY_ENCHANTMENT)
        .with_mana_cost(ManaCost::zero())
        .id();
    // Seed P0's library so Cartouche's draw trigger (controlled by P0) would
    // actually draw if an entry were published.
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&cartouche)
        .unwrap()
        .attached_to = Some(engine::game::game_object::AttachTarget::Object(
        opp_creature,
    ));
    let hand_before = runner.state().players[0].hand.len();

    let log = cast_and_drive(
        &mut runner,
        copier,
        &Answers {
            host: &|_: ObjectId, offered: &[TargetRef]| {
                panic!("no legal host, so no host prompt: {offered:?}")
            },
            replacement_first: &["Copy Enchantment"],
            copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                assert_eq!(
                    offered,
                    &[cartouche],
                    "CR 614.12a: only the pre-existing Aura is a copy source"
                );
                cartouche
            },
            color: "White",
        },
    );

    assert_eq!(log.copy_prompts, vec![(copier, vec![cartouche])]);
    assert!(log.host_prompts.is_empty(), "no host was ever offered");
    assert!(log.attached(copier).is_empty());
    assert_settled(&runner);
    assert_eq!(
        zone(&runner, copier),
        Zone::Graveyard,
        "CR 303.4g: a stack-origin Aura with no host goes to its owner's graveyard"
    );
    assert_eq!(
        runner.state().objects[&copier].name,
        "Copy Enchantment",
        "CR 400.7: Copy Enchantment keeps its printed identity in the graveyard"
    );
    let battlefield_entries: Vec<_> = log
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. }
                    if *object_id == copier
            )
        })
        .collect();
    assert!(
        battlefield_entries.is_empty(),
        "CR 303.4g + CR 707.5: denied copy must publish zero battlefield entries: {battlefield_entries:?}"
    );
    assert!(
        log.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to: Zone::Graveyard,
                ..
            } if *object_id == copier
        )),
        "CR 303.4g: stack-origin denied copy must move directly Stack -> Graveyard: {:?}",
        log.events
    );
    let p0_draws: Vec<_> = log
        .events
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .collect();
    assert!(
        p0_draws.is_empty(),
        "CR 707.5 + CR 603.3a: no entry published, so Cartouche's draw never triggers for P0: {p0_draws:?}"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before - 1,
        "CR 707.5: no entry published, so P0's hand size only decreases by the cast spell"
    );
}

/// F1 (Review 7 witness): CR 303.4g + CR 614.1a + CR 707.5 — opponent controls
/// Chained to the Rocks ("Enchant Mountain you control") on their Mountain; P0
/// controls only an Island and casts Copy Enchantment choosing Chained to the
/// Rocks. Without Rest in Peace the spell moves directly Stack -> Graveyard;
/// with Rest in Peace its graveyard replacement sends the spell directly
/// Stack -> Exile. Neither route publishes any battlefield entry.
#[test]
fn a_cast_copied_aura_with_no_legal_host_respects_graveyard_replacement() {
    for with_rest_in_peace in [false, true] {
        let mut scenario = scenario();
        let _my_island = scenario.add_basic_land(P0, ManaColor::Blue);
        let opp_mountain = scenario.add_basic_land(P1, ManaColor::Red);
        let chained = scenario
            .add_enchantment_from_oracle(P1, "Chained to the Rocks", CHAINED_TO_THE_ROCKS)
            .from_oracle_text_with_keywords(&["Enchant"], CHAINED_TO_THE_ROCKS)
            .with_subtypes(vec!["Aura"])
            .id();
        if with_rest_in_peace {
            scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
        }
        let copier = scenario
            .add_spell_to_hand(P0, "Copy Enchantment", false)
            .as_enchantment()
            .from_oracle_text(COPY_ENCHANTMENT)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&chained)
            .unwrap()
            .attached_to = Some(engine::game::game_object::AttachTarget::Object(
            opp_mountain,
        ));

        let log = cast_and_drive(
            &mut runner,
            copier,
            &Answers {
                host: &|_: ObjectId, offered: &[TargetRef]| {
                    panic!("no legal host, so no host prompt: {offered:?}")
                },
                replacement_first: &["Copy Enchantment"],
                copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                    assert!(
                        offered.contains(&chained),
                        "Chained to the Rocks must be offered as a copy source: {offered:?}"
                    );
                    chained
                },
                color: "White",
            },
        );

        assert_eq!(
            log.copy_prompts.len(),
            1,
            "with_rest_in_peace={with_rest_in_peace}: CopyTargetChoice must surface exactly once: {:?}",
            log.copy_prompts
        );
        assert!(log.host_prompts.is_empty(), "no host was ever offered");
        assert!(log.attached(copier).is_empty());
        assert_settled(&runner);

        let expected_zone = if with_rest_in_peace {
            Zone::Exile
        } else {
            Zone::Graveyard
        };
        assert_eq!(
            zone(&runner, copier),
            expected_zone,
            "with_rest_in_peace={with_rest_in_peace}: CR 303.4g + CR 614.1a destination"
        );
        assert_eq!(
            runner.state().objects[&copier].name,
            "Copy Enchantment",
            "with_rest_in_peace={with_rest_in_peace}: printed name preserved"
        );
        let battlefield_entries: Vec<_> = log
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. }
                        if *object_id == copier
                )
            })
            .collect();
        assert!(
            battlefield_entries.is_empty(),
            "with_rest_in_peace={with_rest_in_peace}: zero battlefield entries across all actions: {battlefield_entries:?}"
        );
        let battlefield_departures: Vec<_> = log
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Battlefield),
                        ..
                    } if *object_id == copier
                )
            })
            .collect();
        assert!(
            battlefield_departures.is_empty(),
            "with_rest_in_peace={with_rest_in_peace}: zero battlefield departures: {battlefield_departures:?}"
        );
        assert!(
            log.events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Stack),
                    to,
                    ..
                } if *object_id == copier && *to == expected_zone
            )),
            "with_rest_in_peace={with_rest_in_peace}: must move directly Stack -> {expected_zone:?}: {:?}",
            log.events
        );
    }
}

/// F3: CR 614.12 + CR 702.16c — the realized copy of white Holy Strength is
/// judged on the pre-event board, where Mycosynth Lattice (returning in the
/// same Open the Vaults) does not make it colorless: Black Knight (protection
/// from white) is not a host in either delivery order, and the copy attaches
/// to Gray Ogre, its sole legal host.
#[test]
fn a_copied_white_aura_is_not_offered_a_protected_host() {
    for lattice_first_added in [true, false] {
        let mut scenario = scenario();
        let ogre = scenario.add_creature(P0, "Gray Ogre", 2, 2).id();
        let knight = scenario
            .add_creature_from_oracle(P0, "Black Knight", 2, 2, BLACK_KNIGHT)
            .id();
        scenario.add_basic_land(P0, ManaColor::White);
        let source = aura_card(
            &mut scenario,
            Zone::Hand,
            "Holy Strength",
            HOLY_STRENGTH,
            cost(vec![ManaCostShard::White], 0),
        );
        let mut lattice = None;
        let mut copier = None;
        for which in 0..2 {
            let make_lattice = (which == 0) == lattice_first_added;
            if make_lattice {
                lattice = Some(
                    scenario
                        .add_artifact_to_graveyard(P0, "Mycosynth Lattice")
                        .from_oracle_text(MYCOSYNTH_LATTICE)
                        .id(),
                );
            } else {
                copier = Some(
                    scenario
                        .add_spell_to_graveyard(P0, "Copy Enchantment", false)
                        .as_enchantment()
                        .from_oracle_text(COPY_ENCHANTMENT)
                        .id(),
                );
            }
        }
        let lattice = lattice.unwrap();
        let copier = copier.unwrap();
        let vaults = sorcery(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();
        pre_attached_holy_strength(&mut runner, source, ogre);

        let log = cast_and_drive(
            &mut runner,
            vaults,
            &Answers {
                host: &|_: ObjectId, offered: &[TargetRef]| {
                    panic!(
                        "sole legal host auto-attaches; Black Knight must not be offered: {offered:?}"
                    )
                },
                replacement_first: &["Copy Enchantment"],
                copy_source: &|_: ObjectId, offered: &[ObjectId]| {
                    assert_eq!(
                        offered,
                        &[source],
                        "only the pre-existing Aura is a copy source"
                    );
                    source
                },
                color: "White",
            },
        );

        assert_eq!(log.copy_prompts, vec![(copier, vec![source])]);
        assert!(
            log.host_prompts.is_empty(),
            "CR 702.16c: protection from white excludes Black Knight: {:?}",
            log.host_prompts
        );
        assert_settled(&runner);
        assert_eq!(zone(&runner, lattice), Zone::Battlefield);
        assert_eq!(zone(&runner, knight), Zone::Battlefield);
        assert_eq!(host(&runner, knight), None);
        assert_eq!(zone(&runner, copier), Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&copier].name,
            "Holy Strength",
            "lattice_first_added={lattice_first_added}"
        );
        assert_eq!(
            host(&runner, copier),
            Some(TargetRef::Object(ogre)),
            "lattice_first_added={lattice_first_added}: Gray Ogre is the sole legal host"
        );
    }
}

const CLONE_ORACLE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const SPARK_DOUBLE_ORACLE: &str = "You may have this creature enter as a copy of a creature or planeswalker you control, except it enters with an additional +1/+1 counter on it if it's a creature, it enters with an additional loyalty counter on it if it's a planeswalker, and it isn't legendary.";
const RENATA_ORACLE: &str = "Renata's power is equal to your devotion to green. (Each {G} in the mana costs of permanents you control counts toward your devotion to green.)\nEach other creature you control enters with an additional +1/+1 counter on it.";
const DEANNA_TROI_ORACLE: &str =
    "Other creatures you control enter with an additional +1/+1 counter on them.";
const CANKER_ABOMINATION_ORACLE: &str = "As this creature enters, choose an opponent. This creature enters with a -1/-1 counter on it for each creature that player controls.";
const SUPERIOR_SPIDER_MAN_ORACLE: &str = "Mind Swap — You may have Superior Spider-Man enter as a copy of any creature card in a graveyard, except his name is Superior Spider-Man and he's a 4/4 Spider Human Hero in addition to his other types. When you do, exile that card.";
const PAINTERS_SERVANT_ORACLE: &str = "As this creature enters, choose a color.\nAll cards that aren't on the battlefield, spells, and permanents are the chosen color in addition to their other colors.";
const ZOMBIFY_ORACLE: &str = "Return target creature card from your graveyard to the battlefield.";
const FOURTEENTH_DOCTOR_ORACLE: &str = "When you cast this spell, reveal the top fourteen cards of your library. Put all Doctor cards revealed this way into your graveyard and the rest on the bottom of your library in a random order.\nYou may have The Fourteenth Doctor enter as a copy of a Doctor card in your graveyard that was put there from your library this turn. If you do, it gains haste until end of turn.";

fn pass_all_players_until_prompt_or_settled(runner: &mut GameRunner) {
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve stack");
            }
            _ => return,
        }
    }
    panic!(
        "stack did not settle or pause: {:?}",
        runner.state().waiting_for
    );
}

/// Submit `action`, keeping the events it published.
fn act_recording(runner: &mut GameRunner, events: &mut Vec<GameEvent>, action: GameAction) {
    let result = runner.act(action).expect("the action is accepted");
    events.extend(result.events);
}

/// CR 122.6 + CR 614.5: each separate placement of counters on `entrant`, in
/// order. Final counter totals cannot tell one placement of N from N placements,
/// and only the former gives a counter replacement a single opportunity.
fn counter_placements(events: &[GameEvent], entrant: ObjectId) -> Vec<(CounterType, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CounterAdded {
                object_id,
                counter_type,
                count,
                ..
            } if *object_id == entrant => Some((counter_type.clone(), *count)),
            _ => None,
        })
        .collect()
}

/// How a test carries a paused copied entry choice to its answer.
#[derive(Clone, Copy)]
enum ChoiceCarry {
    Live,
    /// Through the engine's persisted-state encode/decode, as a save or P2P
    /// restore taken at the prompt would.
    SaveAndRestore,
}

fn carry_choice(runner: &mut GameRunner, carry: ChoiceCarry) {
    if let ChoiceCarry::SaveAndRestore = carry {
        let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
            .expect("the paused choice saves");
        let restored = serde_json::from_str::<PersistedGameState>(&saved)
            .expect("the paused choice decodes")
            .into_game_state()
            .expect("the paused choice restores");
        *runner = GameRunner::from_state(restored);
    }
}

/// CR 614.1c + CR 614.12a + CR 707.5: when Clone copies Canker Abomination
/// (which pauses for a linked "as this enters, choose an opponent" prompt)
/// while Renata, Called to the Hunt is on the battlefield in a three-player
/// game where neither opponent controls a creature, Clone keeps Renata's
/// independent +1/+1 counter and gets 0 -1/-1 counters.
#[test]
fn clone_copying_canker_abomination_keeps_renata_counter_after_opponent_choice() {
    clone_copies_canker_beside_renata(ChoiceCarry::Live, 0);
}

/// CR 614.1c: a pending "enters with an additional +1/+1 counter" owed to the
/// entering Clone is collected before the copied choice pauses and placed with
/// Renata's counter once it is answered, exactly once.
#[test]
fn clone_copying_canker_abomination_keeps_a_pending_etb_counter_after_opponent_choice() {
    clone_copies_canker_beside_renata(ChoiceCarry::Live, 1);
}

/// CR 614.1c + CR 614.12a: the counters delivery collected before the copied
/// choice paused survive a save taken at that choice.
#[test]
fn clone_copying_canker_abomination_keeps_renata_counter_across_save_and_restore() {
    clone_copies_canker_beside_renata(ChoiceCarry::SaveAndRestore, 1);
}

fn clone_copies_canker_beside_renata(carry: ChoiceCarry, pending_plus_counters: u32) {
    let mut scenario = GameScenario::new_n_player(3, 1);
    scenario.at_phase(Phase::PreCombatMain);

    scenario
        .add_creature_from_oracle(P0, "Renata, Called to the Hunt", 0, 3, RENATA_ORACLE)
        .as_enchantment()
        .as_legendary();
    let canker = scenario
        .add_creature_from_oracle(P0, "Canker Abomination", 6, 6, CANKER_ABOMINATION_ORACLE)
        .id();
    let clone = scenario
        .add_creature_to_hand_from_oracle(P0, "Clone", 0, 0, CLONE_ORACLE)
        .id();

    let mut runner = scenario.build();
    if pending_plus_counters > 0 {
        runner.state_mut().pending_etb_counters.push((
            clone,
            CounterType::Plus1Plus1,
            pending_plus_counters,
        ));
    }
    runner
        .act(GameAction::CastSpell {
            object_id: clone,
            card_id: runner.state().objects[&clone].card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Clone");
    pass_all_players_until_prompt_or_settled(&mut runner);

    // Accept Clone's optional copy replacement (Renata's mandatory +1/+1 counter
    // and Clone's optional copy may present an ordering choice or direct optional).
    let mut events = Vec::new();
    let mut saw_copy_choice = false;
    let mut saw_opponent_choice = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                // Accept Clone's copy replacement (or pick the first candidate if ordering).
                let idx = candidates
                    .iter()
                    .position(|c| c.description.contains("copy") || c.source_name == "Clone")
                    .unwrap_or(0);
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseReplacement { index: idx },
                );
            }
            WaitingFor::CopyTargetChoice {
                source_id,
                valid_targets,
                ..
            } => {
                assert_eq!(source_id, clone);
                assert!(valid_targets.contains(&canker));
                saw_copy_choice = true;
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(canker)),
                    },
                );
            }
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::Opponent { .. },
                options,
                ..
            } => {
                assert_eq!(player, P0);
                assert_eq!(options.len(), 2, "three-player game offers both opponents");
                saw_opponent_choice = true;
                carry_choice(&mut runner, carry);
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseOption {
                        choice: P1.0.to_string(),
                    },
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                act_recording(&mut runner, &mut events, GameAction::PassPriority);
            }
            other => panic!("unexpected prompt while resolving Clone: {other:?}"),
        }
    }

    assert!(saw_copy_choice, "Clone must prompt for copy target");
    assert!(
        saw_opponent_choice,
        "copied Canker Abomination must prompt for opponent choice"
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, clone), Zone::Battlefield);
    let obj = &runner.state().objects[&clone];
    assert_eq!(obj.name, "Canker Abomination");
    assert_eq!(
        counter_placements(&events, clone),
        vec![(CounterType::Plus1Plus1, 1 + pending_plus_counters)],
        "Renata's and any pending counter are one placement"
    );
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1 + pending_plus_counters,
        "Clone must keep Renata's and any pending +1/+1 counter after the copied opponent choice"
    );
    assert!(
        runner.state().pending_etb_counters.is_empty(),
        "the pending counter is consumed by the entry"
    );
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied()
            .unwrap_or(0),
        0,
        "neither opponent controls a creature, so Clone gets 0 -1/-1 counters"
    );
}

/// CR 614.1c + CR 122.6 + CR 707.5: independent counters from both replacement
/// effects (Renata) and continuous `EntersWithAdditionalCounters` statics
/// (Deanna Troi), plus copy-exception counters (Spark Double), all coalesce
/// with the copied linked-choice counters (Canker Abomination reading P1's
/// single creature -> 1 -1/-1 counter cancels 1 of the 3 +1/+1 counters).
#[test]
fn spark_double_copying_canker_abomination_merges_renata_static_and_copied_counters() {
    spark_double_copies_beside_renata_and_deanna_troi(SparkDoubleDonor::CankerAbomination);
}

/// CR 614.1c + CR 122.6 + CR 614.5: the same three +1/+1 contributions are one
/// placement when the copy has no entry choice and enters without pausing.
#[test]
fn spark_double_copying_a_vanilla_creature_places_its_entry_counters_once() {
    spark_double_copies_beside_renata_and_deanna_troi(SparkDoubleDonor::GrizzlyBears);
}

#[derive(Clone, Copy, PartialEq)]
enum SparkDoubleDonor {
    /// Copied choice: the counters wait for the opponent to be chosen.
    CankerAbomination,
    /// No entry choice: delivery places the counters itself.
    GrizzlyBears,
}

fn spark_double_copies_beside_renata_and_deanna_troi(donor: SparkDoubleDonor) {
    let mut scenario = GameScenario::new_n_player(3, 2);
    scenario.at_phase(Phase::PreCombatMain);

    scenario
        .add_creature_from_oracle(P0, "Renata, Called to the Hunt", 0, 3, RENATA_ORACLE)
        .as_enchantment()
        .as_legendary();
    scenario
        .add_creature_from_oracle(P0, "Deanna Troi, Psychic Counsel", 2, 3, DEANNA_TROI_ORACLE)
        .as_legendary();
    let copied = match donor {
        SparkDoubleDonor::CankerAbomination => scenario
            .add_creature_from_oracle(P0, "Canker Abomination", 6, 6, CANKER_ABOMINATION_ORACLE)
            .id(),
        SparkDoubleDonor::GrizzlyBears => scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
    };
    // P1 controls 1 creature; P2 controls 0 creatures.
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let spark_double = scenario
        .add_creature_to_hand_from_oracle(P0, "Spark Double", 0, 0, SPARK_DOUBLE_ORACLE)
        .id();

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spark_double,
            card_id: runner.state().objects[&spark_double].card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Spark Double");
    pass_all_players_until_prompt_or_settled(&mut runner);

    let mut events = Vec::new();
    let mut saw_copy_choice = false;
    let mut saw_opponent_choice = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let idx = candidates
                    .iter()
                    .position(|c| {
                        c.description.contains("copy")
                            || c.source_name == "Spark Double"
                            || c.source_name == "Superior Spider-Man"
                    })
                    .unwrap_or(0);
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseReplacement { index: idx },
                );
            }
            WaitingFor::CopyTargetChoice { source_id, .. } => {
                assert_eq!(source_id, spark_double);
                saw_copy_choice = true;
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(copied)),
                    },
                );
            }
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Opponent { .. },
                ..
            } => {
                saw_opponent_choice = true;
                act_recording(
                    &mut runner,
                    &mut events,
                    GameAction::ChooseOption {
                        choice: P1.0.to_string(),
                    },
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                act_recording(&mut runner, &mut events, GameAction::PassPriority);
            }
            other => panic!("unexpected prompt while resolving Spark Double: {other:?}"),
        }
    }

    assert!(saw_copy_choice);
    let pauses = donor == SparkDoubleDonor::CankerAbomination;
    assert_eq!(saw_opponent_choice, pauses);
    assert_settled(&runner);
    assert_eq!(zone(&runner, spark_double), Zone::Battlefield);
    // 1 (Renata) + 1 (Deanna Troi static) + 1 (Spark Double exception) as ONE
    // +1/+1 placement, then Canker Abomination's one -1/-1 counter for P1's bear.
    let mut expected = vec![(CounterType::Plus1Plus1, 3)];
    if pauses {
        expected.push((CounterType::Minus1Minus1, 1));
    }
    assert_eq!(counter_placements(&events, spark_double), expected);
    let obj = &runner.state().objects[&spark_double];
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        if pauses { 2 } else { 3 },
    );
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied()
            .unwrap_or(0),
        0,
        "CR 704.5q: the -1/-1 counter cancels against one +1/+1 counter"
    );
}

/// CR 603.12 + CR 614.12a + CR 707.5: Superior Spider-Man copying Canker
/// Abomination from a graveyard while Renata is on the battlefield keeps
/// Renata's +1/+1 counter across the copied opponent choice AND runs its
/// "When you do, exile that card" rider against the graveyard donor (never
/// against Superior Spider-Man itself).
#[test]
fn superior_spider_man_copying_canker_abomination_keeps_renata_counter_and_exiles_donor() {
    let mut scenario = GameScenario::new_n_player(3, 3);
    scenario.at_phase(Phase::PreCombatMain);

    scenario
        .add_creature_from_oracle(P0, "Renata, Called to the Hunt", 0, 3, RENATA_ORACLE)
        .as_enchantment()
        .as_legendary();
    let canker_in_gy = {
        let mut b = scenario.add_creature_to_graveyard(P1, "Canker Abomination", 6, 6);
        b.from_oracle_text(CANKER_ABOMINATION_ORACLE);
        b.id()
    };
    let spidey = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Superior Spider-Man",
            0,
            0,
            SUPERIOR_SPIDER_MAN_ORACLE,
        )
        .id();

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spidey,
            card_id: runner.state().objects[&spidey].card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Superior Spider-Man");
    pass_all_players_until_prompt_or_settled(&mut runner);

    let mut saw_copy_choice = false;
    let mut saw_opponent_choice = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let idx = candidates
                    .iter()
                    .position(|c| {
                        c.description.contains("copy")
                            || c.source_name == "Spark Double"
                            || c.source_name == "Superior Spider-Man"
                    })
                    .unwrap_or(0);
                runner
                    .act(GameAction::ChooseReplacement { index: idx })
                    .expect("choose replacement");
            }
            WaitingFor::CopyTargetChoice { source_id, .. } => {
                assert_eq!(source_id, spidey);
                saw_copy_choice = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(canker_in_gy)),
                    })
                    .expect("choose Canker Abomination in graveyard");
            }
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Opponent { .. },
                ..
            } => {
                saw_opponent_choice = true;
                runner
                    .act(GameAction::ChooseOption {
                        choice: PlayerId(2).0.to_string(),
                    })
                    .expect("choose opponent P2");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Superior Spider-Man: {other:?}"),
        }
    }

    assert!(saw_copy_choice);
    assert!(saw_opponent_choice);
    assert_settled(&runner);
    assert_eq!(
        zone(&runner, spidey),
        Zone::Battlefield,
        "Superior Spider-Man stays on the battlefield"
    );
    assert_eq!(
        zone(&runner, canker_in_gy),
        Zone::Exile,
        "Mind Swap's 'When you do, exile that card' rider must exile the graveyard donor"
    );
    let obj = &runner.state().objects[&spidey];
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Superior Spider-Man keeps Renata's +1/+1 counter"
    );
    assert_eq!(
        obj.counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied()
            .unwrap_or(0),
        0
    );
}

/// CR 603.12 + CR 614.12a + CR 707.5: Superior Spider-Man returned by Zombify
/// (an effect's zone move, not a resolving permanent spell) and copying
/// Painter's Servant still exiles Painter's Servant with Mind Swap's rider
/// after the copied "choose a color" (which reads no counters) is answered.
#[test]
fn zombify_superior_spider_man_copying_painters_servant_exiles_donor_after_color_choice() {
    let mut scenario = scenario();
    let spidey = {
        let mut b = scenario.add_creature_to_graveyard(P0, "Superior Spider-Man", 4, 4);
        b.from_oracle_text(SUPERIOR_SPIDER_MAN_ORACLE);
        b.id()
    };
    let servant_in_gy = {
        let mut b = scenario.add_creature_to_graveyard(P1, "Painter's Servant", 1, 3);
        b.from_oracle_text(PAINTERS_SERVANT_ORACLE);
        b.id()
    };
    let zombify = scenario
        .add_spell_to_hand_from_oracle(P0, "Zombify", false, ZOMBIFY_ORACLE)
        .id();

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: zombify,
            card_id: runner.state().objects[&zombify].card_id,
            targets: vec![spidey],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Zombify targeting Superior Spider-Man");
    pass_all_players_until_prompt_or_settled(&mut runner);

    let mut saw_copy_choice = false;
    let mut saw_color_choice = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("accept Mind Swap");
            }
            WaitingFor::CopyTargetChoice { source_id, .. } => {
                assert_eq!(source_id, spidey);
                saw_copy_choice = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(servant_in_gy)),
                    })
                    .expect("copy Painter's Servant");
            }
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Color { .. },
                ..
            } => {
                saw_color_choice = true;
                runner
                    .act(GameAction::ChooseOption {
                        choice: "Blue".to_string(),
                    })
                    .expect("choose Blue for Painter's Servant");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Zombify: {other:?}"),
        }
    }

    assert!(saw_copy_choice);
    assert!(saw_color_choice);
    assert_settled(&runner);
    assert_eq!(zone(&runner, spidey), Zone::Battlefield);
    assert_eq!(
        zone(&runner, servant_in_gy),
        Zone::Exile,
        "DeliveryTail must survive Painter's Servant's post-counter color choice and exile the donor"
    );
    assert_eq!(
        runner.state().objects[&spidey].chosen_color(),
        Some(ManaColor::Blue),
        "Painter's Servant's chosen color must be recorded on Superior Spider-Man"
    );
}

/// CR 603.12 + CR 614.1c + CR 707.5: Superior Spider-Man returned by Zombify
/// and copying Canker Abomination pauses for the copied opponent choice before
/// its counters; once answered it keeps Renata's +1/+1 counter and Mind Swap's
/// "When you do, exile that card" exiles the graveyard donor.
#[test]
fn zombify_superior_spider_man_copying_canker_keeps_renata_counter_and_exiles_donor() {
    let mut scenario = GameScenario::new_n_player(3, 4);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Renata, Called to the Hunt", 0, 3, RENATA_ORACLE)
        .as_enchantment()
        .as_legendary();
    let spidey = {
        let mut b = scenario.add_creature_to_graveyard(P0, "Superior Spider-Man", 4, 4);
        b.from_oracle_text(SUPERIOR_SPIDER_MAN_ORACLE);
        b.id()
    };
    let canker_in_gy = {
        let mut b = scenario.add_creature_to_graveyard(P1, "Canker Abomination", 6, 6);
        b.from_oracle_text(CANKER_ABOMINATION_ORACLE);
        b.id()
    };
    let zombify = scenario
        .add_spell_to_hand_from_oracle(P0, "Zombify", false, ZOMBIFY_ORACLE)
        .id();

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: zombify,
            card_id: runner.state().objects[&zombify].card_id,
            targets: vec![spidey],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Zombify targeting Superior Spider-Man");
    pass_all_players_until_prompt_or_settled(&mut runner);

    let mut prompts = Vec::new();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                prompts.push("Replacement");
                let idx = candidates
                    .iter()
                    .position(|c| c.source_name == "Superior Spider-Man")
                    .unwrap_or(0);
                runner
                    .act(GameAction::ChooseReplacement { index: idx })
                    .expect("accept Mind Swap");
            }
            WaitingFor::CopyTargetChoice { source_id, .. } => {
                prompts.push("CopyTarget");
                assert_eq!(source_id, spidey);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(canker_in_gy)),
                    })
                    .expect("copy Canker Abomination");
            }
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Opponent { .. },
                ..
            } => {
                prompts.push("Opponent");
                runner
                    .act(GameAction::ChooseOption {
                        choice: PlayerId(2).0.to_string(),
                    })
                    .expect("choose opponent P2");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Zombify: {other:?}"),
        }
    }

    assert!(prompts.contains(&"CopyTarget"), "prompts: {prompts:?}");
    assert!(prompts.contains(&"Opponent"), "prompts: {prompts:?}");
    assert_settled(&runner);
    assert_eq!(zone(&runner, spidey), Zone::Battlefield);
    assert_eq!(
        zone(&runner, canker_in_gy),
        Zone::Exile,
        "Mind Swap's rider exiles the graveyard donor after the copied choice"
    );
    let counters = runner.state().objects[&spidey].counters(Reader::Outside);
    assert_eq!(counters.get(&CounterType::Plus1Plus1).copied(), Some(1));
    assert_eq!(counters.get(&CounterType::Minus1Minus1).copied(), None);
}

/// CR 614.12a + CR 707.5 + CR 608.2c: The Fourteenth Doctor's self-referential
/// post-copy rider ("If you do, it gains haste until end of turn") binds
/// `SelfRef` to the entering Doctor rather than to the copied graveyard card.
#[test]
fn the_fourteenth_doctor_copying_graveyard_doctor_gains_haste() {
    let mut scenario = scenario();
    let tenth_doctor = {
        let mut b = scenario.add_creature_to_library_top(P0, "The Tenth Doctor", 3, 5);
        b.as_legendary().with_subtypes(vec!["Time Lord", "Doctor"]);
        b.id()
    };
    let fourteenth = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "The Fourteenth Doctor",
            3,
            4,
            FOURTEENTH_DOCTOR_ORACLE,
        )
        .as_legendary()
        .with_subtypes(vec!["Time Lord", "Doctor"])
        .id();

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: fourteenth,
            card_id: runner.state().objects[&fourteenth].card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast The Fourteenth Doctor");
    pass_all_players_until_prompt_or_settled(&mut runner);

    let mut saw_copy_choice = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("accept Fourteenth Doctor copy replacement");
            }
            WaitingFor::CopyTargetChoice {
                source_id,
                valid_targets,
                ..
            } => {
                assert_eq!(source_id, fourteenth);
                assert_eq!(valid_targets, vec![tenth_doctor]);
                saw_copy_choice = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(tenth_doctor)),
                    })
                    .expect("copy The Tenth Doctor");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving The Fourteenth Doctor: {other:?}"),
        }
    }

    assert!(saw_copy_choice);
    assert_settled(&runner);
    assert_eq!(zone(&runner, tenth_doctor), Zone::Graveyard);
    assert_eq!(zone(&runner, fourteenth), Zone::Battlefield);
    let obj = &runner.state().objects[&fourteenth];
    assert_eq!(obj.name, "The Tenth Doctor");
    assert!(
        obj.has_keyword(&Keyword::Haste),
        "The Fourteenth Doctor's 'If you do, it gains haste' rider must grant haste to itself"
    );
}
