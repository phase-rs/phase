//! "For each of those tokens, you may put an Aura card from your hand and/or
//! graveyard onto the battlefield attached to it." — the per-token iteration
//! engine: the token run's population (U2) and the iteration member as the
//! forwarded Attach host, with one "you may" per token (U4).
//!
//! Liberated Livestock (verbatim Oracle text, MTGJSON): "When this creature
//! dies, create a 1/1 white Cat creature token with lifelink, a 1/1 white Bird
//! creature token with flying, and a 2/4 white Ox creature token. For each of
//! those tokens, you may put an Aura card from your hand and/or graveyard onto
//! the battlefield attached to it." Rulings (2023-09-01): (L1) more tokens than
//! expected (Doubling Season) means an Aura may be put attached to each of the
//! additional tokens as well; (L2) an Aura that can't legally be attached to
//! the token doesn't enter the battlefield and stays in its previous zone.
//!
//! THE PRODUCTION PARSE. Every row runs on Liberated Livestock as the
//! production parser reads its verbatim text: the dies trigger, its three
//! token clauses and the per-token consumer of the second sentence. The
//! reviewed contract [`livestock_consumer`] (the production parse of "You may
//! put an Aura card from your hand and/or graveyard onto the battlefield."
//! iterated over the run's published population, forwarding its moved card
//! into an `Attach` onto the iteration member) is kept, and every board
//! asserts the parsed consumer equal to it with descriptions cleared
//! ([`assert_parse_is_instrument`], row R-EQ).
//!
//! Contract under test (CR 608.2c, CR 400.7, ruling L1): the population the
//! consumer iterates is the union, over the run's token events, of the
//! token-creation ledger (`last_created_token_ids`) as each event's delivery
//! leaves it — on every pause/resume shape — narrowed to the battlefield. Each
//! row derives the expected population from the card (the tokens this
//! resolution created that are on the battlefield) and never asserts a token
//! name list, so it holds under the engine's per-node event model.

use std::collections::BTreeSet;

use engine::game::ability_utils::build_resolved_from_def;
use engine::game::effects::resolve_ability_chain;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::game::zones::create_object;
use engine::parser::oracle::parse_oracle_text;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, AttachCardinality, AttachSelection, Effect, QuantityExpr,
    QuantityRef, RepeatForTiming, SubAbilityLink, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// Verbatim Oracle text (MTGJSON 5.3.0+20261101).
const LIVESTOCK: &str = "When this creature dies, create a 1/1 white Cat creature token with lifelink, a 1/1 white Bird creature token with flying, and a 2/4 white Ox creature token. For each of those tokens, you may put an Aura card from your hand and/or graveyard onto the battlefield attached to it.";
/// The consumer's body, as the printed clause reads once its "for each" head
/// and its host ("attached to it") are factored out.
const PUT_AURA: &str =
    "You may put an Aura card from your hand and/or graveyard onto the battlefield.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const PARALLEL_LIVES: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";
const HALVING_SEASON: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const CHATTERFANG: &str = "Forestwalk (This creature can't be blocked as long as defending player controls a Forest.)\nIf one or more tokens would be created under your control, those tokens plus that many 1/1 green Squirrel creature tokens are created instead.\n{B}, Sacrifice X Squirrels: Target creature gets +X/-X until end of turn.";
const GRUMGULLY: &str =
    "Each other non-Human creature you control enters with an additional +1/+1 counter on it.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.";
const DIVINE_VISITATION: &str = "If one or more creature tokens would be created under your control, that many 4/4 white Angel creature tokens with flying and vigilance are created instead.";
const JINNIE_FAY: &str = "If you would create one or more tokens, you may instead create that many 2/2 green Cat creature tokens with haste or that many 3/1 green Dog creature tokens with vigilance.";
const MOONLIT_MEDITATION: &str = "Enchant artifact or creature you control\nThe first time you would create one or more tokens each turn, you may instead create that many tokens that are copies of enchanted permanent.";
const ACADEMY_MANUFACTOR: &str =
    "If you would create a Clue, Food, or Treasure token, instead create one of each.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const BIG_SCORE: &str = "As an additional cost to cast this spell, discard a card.\nDraw two cards and create two Treasure tokens. (They're artifacts with \"{T}, Sacrifice this token: Add one mana of any color.\")";
const HALLOWED_MOONLIGHT: &str =
    "Until end of turn, if a creature would enter and it wasn't cast, exile it instead.\nDraw a card.";

// ---------------------------------------------------------------------------
// The instrument
// ---------------------------------------------------------------------------

/// The consumer the parser is chartered to produce for Livestock's second
/// sentence: the production parse of [`PUT_AURA`], iterated once per member of
/// the run's published population (the unbound sentinel set, bound at
/// resolution), forwarding the moved Aura into an `Attach` onto the member.
fn livestock_consumer() -> AbilityDefinition {
    let mut consumer = parse_effect_chain(PUT_AURA, AbilityKind::Spell);
    // S-INSTR: the clause's zones and optionality come from the parser.
    let Effect::ChangeZone {
        destination,
        target,
        ..
    } = consumer.effect.as_ref()
    else {
        panic!("the put clause parses to a ChangeZone; got {consumer:#?}");
    };
    assert_eq!(*destination, Zone::Battlefield);
    let target_text = format!("{target:?}");
    assert!(
        target_text.contains("InAnyZone")
            && target_text.contains("Hand")
            && target_text.contains("Graveyard"),
        "S-INSTR: the put clause names hand and graveyard; got {target:?}"
    );
    assert!(consumer.optional, "S-INSTR: \"you may\" parses as optional");
    assert!(
        consumer.sub_ability.is_none(),
        "the clause has no tail of its own"
    );
    consumer.sub_link = SubAbilityLink::SequentialSibling;
    consumer.repeat_for = Some(QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount {
            filter: TargetFilter::reveal_population_on_battlefield(TrackedSetId(0)),
        },
    });
    // CR 608.2c + CR 101.4: a leading "for each <count>, <instruction>" makes
    // every iteration an instance of one instruction (`RepeatForTiming`'s own
    // definition). Runtime-inert for this consumer: the only reader,
    // `simultaneous_unless::admits`, also needs a `player_scope` and a scoped
    // `unless_pay`, which the consumer has neither of.
    consumer.repeat_timing = RepeatForTiming::SimultaneousInstances;
    consumer.forward_result = true;
    consumer.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Attach {
            attachment: TargetFilter::SelfRef,
            target: TargetFilter::ParentTarget,
            selection: AttachSelection::AtResolution {
                count: AttachCardinality::One,
            },
        },
    )));
    consumer
}

/// The last `Token` node of Livestock's parsed dies-trigger chain.
fn last_token(def: &mut AbilityDefinition) -> &mut AbilityDefinition {
    let continues = def
        .sub_ability
        .as_deref()
        .is_some_and(|sub| matches!(sub.effect.as_ref(), Effect::Token { .. }));
    if continues {
        last_token(def.sub_ability.as_deref_mut().expect("checked"))
    } else {
        def
    }
}

/// `def` with `description` cleared on it and on every `sub_ability` /
/// `else_ability` below it (the phase-2 equality scope: descriptions are
/// display text, every other field is the contract).
fn without_descriptions(def: &AbilityDefinition) -> AbilityDefinition {
    let mut def = def.clone();
    def.description = None;
    def.sub_ability = def
        .sub_ability
        .as_deref()
        .map(|sub| Box::new(without_descriptions(sub)));
    def.else_ability = def
        .else_ability
        .as_deref()
        .map(|other| Box::new(without_descriptions(other)));
    def
}

/// R-EQ: Liberated Livestock's dies trigger as the production parser reads
/// it is Cat -> Bird -> Ox `Token`s joined by continuation steps, and the Ox's
/// tail is the reviewed consumer ([`livestock_consumer`]), equal in every
/// field but `description`.
fn assert_parse_is_instrument(parsed_execute: &AbilityDefinition) {
    let mut execute = parsed_execute.clone();
    let mut names = Vec::new();
    let mut node = Some(&execute);
    while let Some(def) = node {
        if let Effect::Token {
            name, attach_to, ..
        } = def.effect.as_ref()
        {
            assert!(
                attach_to.is_none(),
                "no Livestock token is created attached"
            );
            names.push(name.clone());
            if let Some(sub) = def.sub_ability.as_deref() {
                if matches!(sub.effect.as_ref(), Effect::Token { .. }) {
                    assert_eq!(sub.sub_link, SubAbilityLink::ContinuationStep);
                }
            }
        }
        node = def.sub_ability.as_deref();
    }
    assert_eq!(names, ["Cat", "Bird", "Ox"], "P0-1: the run's three tokens");
    let ox = last_token(&mut execute);
    let consumer = ox
        .sub_ability
        .as_deref()
        .expect("the second sentence trails");
    assert_eq!(
        without_descriptions(consumer),
        without_descriptions(&livestock_consumer()),
        "R-EQ: the parsed consumer is the reviewed instrument"
    );
}

/// The head instruction alone (the Cat clause, its tail cleared), for reading
/// the ledger right after one creation event completes.
fn livestock_head(parsed_execute: &AbilityDefinition) -> AbilityDefinition {
    let mut head = parsed_execute.clone();
    head.sub_ability = None;
    head
}

/// Put Liberated Livestock (its verbatim text, parsed by the production
/// parser) on `controller`'s battlefield as printed (4/6, CR 208.1).
/// [`parsed_livestock`] checks its parse once the board is built.
fn add_livestock(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Liberated Livestock", 4, 6, LIVESTOCK)
        .id()
}

/// `id`'s parsed dies-trigger execute, asserted to be the reviewed shape
/// ([`assert_parse_is_instrument`]). The object is not modified.
fn parsed_livestock(runner: &GameRunner, id: ObjectId) -> AbilityDefinition {
    let parsed = runner.state().objects[&id].base_trigger_definitions[0]
        .execute
        .as_deref()
        .expect("the dies trigger executes")
        .clone();
    assert_parse_is_instrument(&parsed);
    parsed
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// A prompt the resolution raised, in order.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    /// A replacement ordering prompt (CR 616.1), with the offered sources.
    Order(Vec<String>),
    /// An optional replacement's accept/decline prompt.
    OptionalReplacement(String),
    /// The consumer's own "you may" (an `OptionalEffectChoice` of the
    /// Livestock trigger), with its display subject.
    Consumer(Option<ObjectId>),
    /// Any other optional effect.
    Optional(ObjectId),
    /// A resolution-time pick among cards.
    Zone(Vec<ObjectId>),
    /// A copy-source choice.
    Copy(Vec<ObjectId>),
    /// A choose-one-of-branch prompt.
    Branch(usize),
    /// A CR 303.4f host choice for an Aura entering unattached.
    AuraHost,
    /// A named choice.
    Named(Vec<String>),
    /// A target choice.
    Target,
}

type OrderPolicy = Box<dyn FnMut(&[String]) -> usize>;

/// How each kind of prompt is answered.
struct Script {
    order: OrderPolicy,
    accept_replacement: Box<dyn FnMut(&str) -> bool>,
    consumer: Box<dyn FnMut(usize) -> bool>,
    zone: Box<dyn FnMut(&[ObjectId]) -> Vec<ObjectId>>,
    copy: Box<dyn FnMut(&[ObjectId]) -> Option<ObjectId>>,
    branch: Box<dyn FnMut(usize) -> usize>,
    /// Stop at the first consumer prompt, unanswered.
    stop_at_consumer: bool,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            order: Box::new(|_| 0),
            accept_replacement: Box::new(|_| true),
            consumer: Box::new(|_| true),
            zone: Box::new(|cards| vec![cards[0]]),
            copy: Box::new(|valid| valid.first().copied()),
            branch: Box::new(|_| 0),
            stop_at_consumer: false,
        }
    }
}

struct Drive {
    seen: Vec<Seen>,
    events: Vec<GameEvent>,
}

impl Drive {
    fn consumer_prompts(&self) -> usize {
        self.seen
            .iter()
            .filter(|seen| matches!(seen, Seen::Consumer(_)))
            .count()
    }
    fn count(&self, pred: impl Fn(&Seen) -> bool) -> usize {
        self.seen.iter().filter(|seen| pred(seen)).count()
    }
}

fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let result = runner
        .act(action.clone())
        .unwrap_or_else(|err| panic!("{action:?} is accepted: {err:?}"));
    events.extend(result.events);
}

fn trigger_on_stack(runner: &GameRunner, source: ObjectId) -> bool {
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == source)
}

/// Answer every prompt with `script` until `source`'s trigger has resolved
/// (it was put on the stack and has left it, with priority back), or until the
/// first consumer prompt when `script.stop_at_consumer`.
fn drive(runner: &mut GameRunner, source: ObjectId, script: &mut Script) -> Drive {
    let mut seen = Vec::new();
    let mut events = Vec::new();
    let mut was_on_stack = trigger_on_stack(runner, source);
    for _ in 0..400 {
        was_on_stack |= trigger_on_stack(runner, source);
        let waiting = runner.state().waiting_for.clone();
        match waiting {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if was_on_stack && !trigger_on_stack(runner, source) {
                    return Drive { seen, events };
                }
                if runner.state().stack.is_empty() {
                    return Drive { seen, events };
                }
                act(runner, GameAction::PassPriority, &mut events);
            }
            WaitingFor::ReplacementChoice {
                candidates, kind, ..
            } => {
                let index = match kind {
                    ReplacementChoiceKind::Order => {
                        let sources: Vec<String> =
                            candidates.iter().map(|c| c.source_name.clone()).collect();
                        let index = (script.order)(&sources);
                        seen.push(Seen::Order(sources));
                        index
                    }
                    ReplacementChoiceKind::OptionalBranch => {
                        let name = candidates[0].source_name.clone();
                        let accept = (script.accept_replacement)(&name);
                        seen.push(Seen::OptionalReplacement(name));
                        if accept {
                            0
                        } else {
                            candidates.len() - 1
                        }
                    }
                    ReplacementChoiceKind::SearchFoundDestination => {
                        panic!("no search on these boards")
                    }
                };
                act(runner, GameAction::ChooseReplacement { index }, &mut events);
            }
            WaitingFor::OptionalEffectChoice {
                source_id,
                decision_subject_id,
                player,
                ..
            } => {
                if source_id == source {
                    assert_eq!(player, P0, "the instruction's controller chooses");
                    if script.stop_at_consumer {
                        seen.push(Seen::Consumer(decision_subject_id));
                        return Drive { seen, events };
                    }
                    let nth = seen
                        .iter()
                        .filter(|seen| matches!(seen, Seen::Consumer(_)))
                        .count();
                    seen.push(Seen::Consumer(decision_subject_id));
                    let accept = (script.consumer)(nth);
                    act(
                        runner,
                        GameAction::DecideOptionalEffect { accept },
                        &mut events,
                    );
                } else {
                    seen.push(Seen::Optional(source_id));
                    act(
                        runner,
                        GameAction::DecideOptionalEffect { accept: true },
                        &mut events,
                    );
                }
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                let picked = (script.zone)(&cards);
                seen.push(Seen::Zone(cards));
                act(
                    runner,
                    GameAction::SelectCards { cards: picked },
                    &mut events,
                );
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                let pick = (script.copy)(&valid_targets);
                seen.push(Seen::Copy(valid_targets));
                act(
                    runner,
                    GameAction::ChooseTarget {
                        target: pick.map(TargetRef::Object),
                    },
                    &mut events,
                );
            }
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                let index = (script.branch)(branches.len());
                seen.push(Seen::Branch(branches.len()));
                act(runner, GameAction::ChooseBranch { index }, &mut events);
            }
            WaitingFor::ReturnAsAuraTarget { legal_targets, .. } => {
                seen.push(Seen::AuraHost);
                act(
                    runner,
                    GameAction::ChooseTarget {
                        target: legal_targets.first().cloned(),
                    },
                    &mut events,
                );
            }
            WaitingFor::NamedChoice { options, .. } => {
                let choice = options
                    .first()
                    .cloned()
                    .expect("a named choice offers options");
                seen.push(Seen::Named(options));
                act(runner, GameAction::ChooseOption { choice }, &mut events);
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                seen.push(Seen::Target);
                runner
                    .choose_first_legal_target()
                    .expect("a legal target exists");
            }
            other => panic!("unexpected decision {other:?}; seen so far {seen:?}"),
        }
    }
    panic!(
        "the resolution never settled; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// Move `id` to its owner's graveyard through the production zone-change
/// pipeline and collect the dies trigger it fires.
fn dies(runner: &mut GameRunner, id: ObjectId) {
    let mut moved = Vec::new();
    assert!(
        !move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::effect(id, Zone::Graveyard, id),
            &mut moved
        ),
        "the death must terminate"
    );
    assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    process_triggers(runner.state_mut(), &moved);
}

/// Resolve a one-instruction ability parsed from `oracle` for `controller`,
/// driving its prompts with the default script.
fn resolve_spell_text(runner: &mut GameRunner, controller: PlayerId, oracle: &str, name: &str) {
    let parsed = parse_oracle_text(oracle, name, &[], &["Sorcery".to_string()], &[]);
    let def = parsed
        .abilities
        .first()
        .unwrap_or_else(|| panic!("{name} parses to an ability"));
    let src = create_object(
        runner.state_mut(),
        CardId(9_000),
        controller,
        name.to_string(),
        Zone::Stack,
    );
    let ability = build_resolved_from_def(def, src, controller);
    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .unwrap_or_else(|err| panic!("{name} resolves: {err:?}"));
}

// ---------------------------------------------------------------------------
// Boards
// ---------------------------------------------------------------------------

/// The replacement / setup environment a row's dies trigger resolves under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Env {
    Plain,
    /// P0 resolved Raise the Alarm earlier this turn (two Soldiers named by the
    /// ledger when the trigger begins).
    RaiseTheAlarm,
    DoublingSeason,
    Chatterfang,
    /// Chatterfang + Grumgully + Hardened Scales + Branching Evolution.
    Compound,
    /// Parallel Lives (P0) + Halving Season (P1).
    ParallelHalving,
    DivineVisitation,
    /// Esix with Grizzly Bears as a copy source.
    EsixBears,
    /// Esix with no other creature; P1's Big Score seeded the ledger.
    EsixAlone,
    /// Esix alone + Doubling Season (an ordering answer precedes the accept).
    EsixAloneDoubling,
    JinnieFay,
    /// Moonlit Meditation enchanting P0's Grizzly Bears.
    Moonlit,
    /// P1's Crafty Cutpurse resolved this turn.
    Cutpurse,
    /// Esix with P0's Xantcha, Sleeper Agent as the copy source.
    EsixXantcha,
    /// Esix with Tough Cookie and Academy Manufactor.
    EsixCookieManufactor,
    /// P0's Hallowed Moonlight resolved this turn.
    HallowedMoonlight,
}

struct Board {
    runner: GameRunner,
    livestock: ObjectId,
    parsed: AbilityDefinition,
    auras: Vec<ObjectId>,
    /// Named permanents of the environment (copy sources, statics' hosts).
    named: Vec<(&'static str, ObjectId)>,
    /// Battlefield before the dies trigger resolves.
    before: BTreeSet<ObjectId>,
    /// P0's hand size after the setup (Hallowed Moonlight's draw).
    hand_after_setup: usize,
}

impl Board {
    fn named(&self, name: &str) -> ObjectId {
        self.named
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, id)| *id)
            .unwrap_or_else(|| panic!("no {name} on this board"))
    }
}

fn board(env: Env, auras: &[(&str, Zone)]) -> Board {
    let db = shared_card_db().expect("the Livestock rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let livestock = add_livestock(&mut scenario, P0);
    let aura_ids: Vec<ObjectId> = auras
        .iter()
        .map(|(name, zone)| scenario.add_real_card(P0, name, *zone, db))
        .collect();
    let mut named = Vec::new();
    let mut spells = Vec::new();
    let mut casts = Vec::new();
    match env {
        Env::Plain => {}
        Env::RaiseTheAlarm => casts.push(
            scenario
                .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
                .id(),
        ),
        Env::DoublingSeason => {
            scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
        }
        Env::Chatterfang => {
            scenario.add_creature_from_oracle(
                P0,
                "Chatterfang, Squirrel General",
                3,
                3,
                CHATTERFANG,
            );
        }
        Env::Compound => {
            scenario.add_creature_from_oracle(
                P0,
                "Chatterfang, Squirrel General",
                3,
                3,
                CHATTERFANG,
            );
            scenario.add_creature_from_oracle(P0, "Grumgully, the Generous", 3, 3, GRUMGULLY);
            scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
            scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
        }
        Env::ParallelHalving => {
            scenario.add_enchantment_from_oracle(P0, "Parallel Lives", PARALLEL_LIVES);
            scenario.add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON);
        }
        Env::DivineVisitation => {
            scenario.add_enchantment_from_oracle(P0, "Divine Visitation", DIVINE_VISITATION);
        }
        Env::EsixBears => {
            scenario.add_real_card(P0, "Esix, Fractal Bloom", Zone::Battlefield, db);
            let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
            named.push(("Grizzly Bears", bears));
        }
        Env::EsixAlone | Env::EsixAloneDoubling => {
            scenario.add_real_card(P0, "Esix, Fractal Bloom", Zone::Battlefield, db);
            if env == Env::EsixAloneDoubling {
                scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
            }
            spells.push(("Big Score", P1, BIG_SCORE));
        }
        Env::JinnieFay => {
            let jinnie = scenario
                .add_creature_from_oracle(P0, "Jinnie Fay, Jetmir's Second", 3, 3, JINNIE_FAY)
                .id();
            named.push(("Jinnie Fay, Jetmir's Second", jinnie));
        }
        Env::Moonlit => {
            let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
            let moonlit = scenario
                .add_enchantment_from_oracle(P0, "Moonlit Meditation", MOONLIT_MEDITATION)
                .id();
            named.push(("Grizzly Bears", bears));
            named.push(("Moonlit Meditation", moonlit));
        }
        Env::Cutpurse => {
            let cutpurse = scenario.add_real_card(P1, "Crafty Cutpurse", Zone::Hand, db);
            named.push(("Crafty Cutpurse", cutpurse));
        }
        Env::EsixXantcha => {
            scenario.add_real_card(P0, "Esix, Fractal Bloom", Zone::Battlefield, db);
            let xantcha =
                scenario.add_real_card(P0, "Xantcha, Sleeper Agent", Zone::Battlefield, db);
            named.push(("Xantcha, Sleeper Agent", xantcha));
        }
        Env::EsixCookieManufactor => {
            let esix = scenario.add_real_card(P0, "Esix, Fractal Bloom", Zone::Battlefield, db);
            let cookie = scenario.add_real_card(P0, "Tough Cookie", Zone::Battlefield, db);
            let manufactor = scenario
                .add_creature_from_oracle(P0, "Academy Manufactor", 1, 3, ACADEMY_MANUFACTOR)
                .id();
            named.push(("Esix, Fractal Bloom", esix));
            named.push(("Tough Cookie", cookie));
            named.push(("Academy Manufactor", manufactor));
        }
        Env::HallowedMoonlight => {
            let hallowed = scenario
                .add_spell_to_hand_from_oracle(P0, "Hallowed Moonlight", true, HALLOWED_MOONLIGHT)
                .id();
            named.push(("Hallowed Moonlight", hallowed));
            casts.push(hallowed);
        }
    }
    // Hands to draw from (Big Score, Hallowed Moonlight).
    scenario.with_library_top(P0, &["Library One", "Library Two", "Library Three"]);
    scenario.with_library_top(P1, &["Library One", "Library Two", "Library Three"]);
    let mut runner = scenario.build();
    let parsed = parsed_livestock(&runner, livestock);
    if env == Env::Moonlit {
        runner.attach_as_bestowed_aura(
            named
                .iter()
                .find(|(n, _)| *n == "Moonlit Meditation")
                .unwrap()
                .1,
            named.iter().find(|(n, _)| *n == "Grizzly Bears").unwrap().1,
        );
    }
    if env == Env::Cutpurse {
        let cutpurse = named[0].1;
        let mut moved = Vec::new();
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::effect(cutpurse, Zone::Battlefield, cutpurse),
            &mut moved
        ));
        process_triggers(runner.state_mut(), &moved);
        let mut script = Script::default();
        let _ = drive(&mut runner, cutpurse, &mut script);
        assert!(
            runner.state().stack.is_empty(),
            "reach guard: Crafty Cutpurse's enters trigger resolved"
        );
    }
    for spell in casts {
        runner.cast(spell).resolve();
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                && runner.state().stack.is_empty(),
            "the setup spell settles; waiting_for = {:?}",
            runner.state().waiting_for
        );
    }
    for (name, controller, oracle) in spells {
        resolve_spell_text(&mut runner, controller, oracle, name);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{name} settles; waiting_for = {:?}",
            runner.state().waiting_for
        );
    }
    let before: BTreeSet<ObjectId> = runner.state().battlefield.iter().copied().collect();
    let hand_after_setup = runner.state().players[0].hand.len();
    Board {
        runner,
        livestock,
        parsed,
        auras: aura_ids,
        named,
        before,
        hand_after_setup,
    }
}

/// The derived population: the tokens this resolution created that are on
/// the battlefield (CR 608.2c, 111.1, 614.1a, 614.6, 616.1; ruling L1).
fn derived_population(board: &Board) -> Vec<ObjectId> {
    let state = board.runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| !board.before.contains(id) && state.objects[id].is_token)
        .collect()
}

/// Livestock dies and its trigger resolves under `script`.
fn run(board: &mut Board, script: &mut Script) -> Drive {
    dies(&mut board.runner, board.livestock);
    drive(&mut board.runner, board.livestock, script)
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

/// The observation rule: one consumer prompt per derived token, and each
/// derived token holds exactly one of the board's Auras (`creature_only`:
/// only the derived CREATURE tokens can hold Pacifism, CR 303.4i).
fn assert_each_token_got_one_aura(board: &Board, drive: &Drive, creature_only: bool) {
    let derived = derived_population(board);
    let state = board.runner.state();
    assert!(!derived.is_empty(), "reach guard: the run created tokens");
    assert_eq!(
        drive.consumer_prompts(),
        derived.len(),
        "one \"you may\" per token of the run; seen {:?}",
        drive.seen
    );
    let mut hosts = Vec::new();
    for aura in &board.auras {
        let obj = &state.objects[aura];
        if obj.zone == Zone::Battlefield {
            match obj.attached_to {
                Some(AttachTarget::Object(host)) => hosts.push(host),
                other => panic!("an Aura on the battlefield is attached; got {other:?}"),
            }
        }
    }
    for token in &derived {
        let is_creature = state.objects[token]
            .card_types
            .core_types
            .contains(&CoreType::Creature);
        let expected = usize::from(!creature_only || is_creature);
        assert_eq!(
            hosts.iter().filter(|host| *host == token).count(),
            expected,
            "token {token:?} ({}) holds {expected} Aura(s); hosts = {hosts:?}",
            state.objects[token].name
        );
    }
    for host in &hosts {
        assert!(
            derived.contains(host),
            "an Aura went to {host:?} ({}), which is not one of those tokens",
            state.objects[host].name
        );
    }
}

fn pacifisms(n: usize) -> Vec<(&'static str, Zone)> {
    vec![("Pacifism", Zone::Hand); n]
}

// ---------------------------------------------------------------------------
// Row helpers
// ---------------------------------------------------------------------------

/// The derived tokens named `name`.
fn derived_named(board: &Board, name: &str) -> Vec<ObjectId> {
    let state = board.runner.state();
    derived_population(board)
        .into_iter()
        .filter(|id| state.objects[id].name == name)
        .collect()
}

fn the_derived(board: &Board, name: &str) -> ObjectId {
    let found = derived_named(board, name);
    assert_eq!(found.len(), 1, "exactly one {name} token of the run");
    found[0]
}

fn attached_to(board: &Board, aura: ObjectId) -> Option<ObjectId> {
    match board.runner.state().objects[&aura].attached_to {
        Some(AttachTarget::Object(host)) => Some(host),
        _ => None,
    }
}

/// Whether `events` hold a zone change of `id` into or out of the battlefield.
fn crossed_battlefield(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, from, to, .. }
                if *object_id == id
                    && (*to == Zone::Battlefield || *from == Some(Zone::Battlefield))
        )
    })
}

/// A pick policy that takes the first of `preference` still offered.
fn prefer(preference: Vec<ObjectId>) -> Box<dyn FnMut(&[ObjectId]) -> Vec<ObjectId>> {
    Box::new(move |cards| {
        let pick = preference
            .iter()
            .copied()
            .find(|id| cards.contains(id))
            .unwrap_or(cards[0]);
        vec![pick]
    })
}

/// A pick policy for the `EffectZoneChoice` prompts in order: the n-th prompt
/// picks `sequence[n]`, which must be offered.
fn picks(sequence: Vec<ObjectId>) -> Box<dyn FnMut(&[ObjectId]) -> Vec<ObjectId>> {
    let mut next = 0;
    Box::new(move |cards| {
        let pick = sequence[next];
        next += 1;
        assert!(cards.contains(&pick), "{pick:?} is offered: {cards:?}");
        vec![pick]
    })
}

/// A consumer policy from a fixed list of answers (later prompts decline).
fn answers(list: &'static [bool]) -> Box<dyn FnMut(usize) -> bool> {
    Box::new(move |nth| list.get(nth).copied().unwrap_or(false))
}

fn order_first(source: &'static str) -> OrderPolicy {
    Box::new(move |sources| {
        sources
            .iter()
            .position(|s| s == source)
            .unwrap_or_else(|| panic!("{source} is offered: {sources:?}"))
    })
}

/// Accept only the first offer of an optional replacement; decline later ones.
fn accept_first_offer() -> Box<dyn FnMut(&str) -> bool> {
    let mut offered = 0;
    Box::new(move |_| {
        offered += 1;
        offered == 1
    })
}

// ---------------------------------------------------------------------------
// U2: the population is exactly the tokens the run created
// ---------------------------------------------------------------------------

/// R2 (CR 608.2c, CR 111.1): the population is the run's own tokens, not the
/// Soldiers Raise the Alarm created earlier this turn (named by the ledger when
/// the trigger begins).
#[test]
fn r2_population_is_the_runs_tokens() {
    let mut board = board(Env::RaiseTheAlarm, &pacifisms(3));
    let soldiers: Vec<ObjectId> = board
        .before
        .iter()
        .copied()
        .filter(|id| board.runner.state().objects[id].name == "Soldier")
        .collect();
    assert_eq!(soldiers.len(), 2, "reach guard: the two Soldiers exist");
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(drive.consumer_prompts(), 3);
    assert_each_token_got_one_aura(&board, &drive, false);
    for soldier in soldiers {
        assert!(board.runner.state().objects[&soldier]
            .attachments
            .is_empty());
    }
}

/// R6a (ruling L1, CR 614.1a): Doubling Season doubles each creation, so six
/// tokens and six iterations.
#[test]
fn r6a_doubling_season_six_iterations() {
    let mut board = board(Env::DoublingSeason, &pacifisms(6));
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(derived_population(&board).len(), 6);
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R6b (Chatterfang ruling, CR 614.1a): the Squirrels are tokens the
/// creation produced, so each gets its own iteration.
#[test]
fn r6b_chatterfang_squirrels_are_iterated() {
    let mut board = board(Env::Chatterfang, &pacifisms(6));
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(derived_named(&board, "Squirrel").len(), 3);
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R6c (CR 616.1, CR 614.5): every creation pauses on the counter-replacement
/// ordering; the tokens delivered after each answer still join the
/// population.
#[test]
fn r6c_compound_delivery_pauses() {
    let mut board = board(Env::Compound, &pacifisms(6));
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(
        drive.count(|seen| matches!(seen, Seen::Order(_))),
        6,
        "reach guard: two ordering prompts per creation (P0-4)"
    );
    assert_eq!(derived_population(&board).len(), 6);
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R6d (CR 616.1): Parallel Lives first, then Halving Season, at each
/// creation: one token each, delivered after the ordering answer.
#[test]
fn r6d_parallel_then_halving() {
    let mut board = board(Env::ParallelHalving, &pacifisms(3));
    let mut script = Script {
        order: order_first("Parallel Lives"),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::Order(_))) >= 1);
    assert_eq!(derived_population(&board).len(), 3);
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R7 (CR 616.1, CR 608.2c): Halving Season first halves each one-token
/// creation to nothing: no token, no iteration. Paired positive: R6d.
#[test]
fn r7_halving_first_creates_nothing() {
    let mut board = board(Env::ParallelHalving, &pacifisms(3));
    let mut script = Script {
        order: order_first("Halving Season"),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::Order(_))) >= 1);
    assert!(derived_population(&board).is_empty());
    assert_eq!(drive.consumer_prompts(), 0, "seen {:?}", drive.seen);
    for aura in &board.auras {
        assert_eq!(board.runner.state().objects[aura].zone, Zone::Hand);
    }
}

/// R6e (Esix; CR 614.1a, CR 614.6): the copies Esix's substitute created
/// are "those tokens" too.
#[test]
fn r6e_esix_copies_are_iterated() {
    let mut board = board(Env::EsixBears, &pacifisms(6));
    let bears = board.named("Grizzly Bears");
    let mut script = Script {
        copy: Box::new(move |valid| {
            assert!(valid.contains(&bears));
            Some(bears)
        }),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Copy(_))), 1);
    assert!(!derived_named(&board, "Grizzly Bears").is_empty());
    assert_each_token_got_one_aura(&board, &drive, false);
    assert!(board.runner.state().objects[&bears].attachments.is_empty());
}

/// R6f (CR 609.3, CR 614.1a): Esix accepted with no other creature prevents
/// the Cat's creation; declining the next offer delivers the Bird and the Ox.
/// P1's Big Score Treasures (named by the ledger before) are never iterated.
#[test]
fn r6f_esix_without_copy_source_accept_then_decline() {
    let mut board = board(Env::EsixAlone, &pacifisms(3));
    let treasures: Vec<ObjectId> = board
        .before
        .iter()
        .copied()
        .filter(|id| board.runner.state().objects[id].name == "Treasure")
        .collect();
    assert_eq!(treasures.len(), 2, "reach guard: Big Score resolved");
    let mut script = Script {
        accept_replacement: accept_first_offer(),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1);
    assert!(
        derived_named(&board, "Cat").is_empty(),
        "the Cat was prevented"
    );
    assert_eq!(derived_population(&board).len(), 2);
    assert_each_token_got_one_aura(&board, &drive, false);
    for treasure in treasures {
        assert!(board.runner.state().battlefield.contains(&treasure));
    }
}

/// R6f, accept-every-offer variant: accept every offer: the population is
/// whatever the creations delivered (no Treasure iterated).
#[test]
fn r6f_esix_without_copy_source_accept_all() {
    let mut board = board(Env::EsixAlone, &pacifisms(3));
    let treasures: Vec<ObjectId> = board
        .before
        .iter()
        .copied()
        .filter(|id| board.runner.state().objects[id].name == "Treasure")
        .collect();
    assert_eq!(treasures.len(), 2, "reach guard: Big Score resolved");
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1);
    let derived = derived_population(&board);
    assert_eq!(
        drive.consumer_prompts(),
        derived.len(),
        "one \"you may\" per token the creations delivered; seen {:?}",
        drive.seen
    );
    for aura in &board.auras {
        if board.runner.state().objects[aura].zone != Zone::Battlefield {
            continue;
        }
        let host = attached_to(&board, *aura).expect("an Aura on the battlefield is attached");
        assert!(
            derived.contains(&host),
            "an Aura's host is a token the run delivered; host {host:?}"
        );
        assert!(!treasures.contains(&host), "no Treasure is iterated");
    }
}

/// R6f, decline-all variant: the three tokens are created as printed.
#[test]
fn r6f_esix_without_copy_source_decline_all() {
    let mut board = board(Env::EsixAlone, &pacifisms(3));
    let mut script = Script {
        accept_replacement: Box::new(|_| false),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(derived_population(&board).len(), 3);
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// Resolve Livestock's head instruction alone (the Cat clause) on `board`,
/// after Livestock has died without collecting its trigger.
fn resolve_head(board: &mut Board, script: &mut Script) -> Drive {
    let mut moved = Vec::new();
    let _ = move_object_for_test(
        board.runner.state_mut(),
        ZoneMoveRequest::effect(board.livestock, Zone::Graveyard, board.livestock),
        &mut moved,
    );
    let head = livestock_head(&board.parsed);
    let ability = build_resolved_from_def(&head, board.livestock, P0);
    let mut events = Vec::new();
    resolve_ability_chain(board.runner.state_mut(), &ability, &mut events, 0)
        .expect("the head resolves");
    drive(&mut board.runner, board.livestock, script)
}

/// R6f-L (CR 609.3, CR 614.6): a creation prevented at a replacement answer
/// created nothing, so the token ledger must not still name an earlier
/// event's tokens (P1's Big Score Treasures).
#[test]
fn r6f_l_prevented_answer_clears_the_ledger() {
    let mut board = board(Env::EsixAlone, &[]);
    let treasures = board.runner.state().last_created_token_ids.clone();
    assert_eq!(
        treasures.len(),
        2,
        "reach guard: the ledger names the Treasures"
    );
    let drive = resolve_head(&mut board, &mut Script::default());
    assert_eq!(
        drive.seen,
        vec![Seen::OptionalReplacement("Esix, Fractal Bloom".into())]
    );
    assert!(
        board.runner.state().last_created_token_ids.is_empty(),
        "CR 609.3: nothing was created; ledger = {:?}",
        board.runner.state().last_created_token_ids
    );
    for treasure in treasures {
        assert!(board.runner.state().battlefield.contains(&treasure));
    }
}

/// R6f-L, Doubling Season variant: an ordering answer precedes the Esix
/// accept, in both orders.
#[test]
fn r6f_l_prevented_after_an_ordering_answer() {
    for first in ["Doubling Season", "Esix, Fractal Bloom"] {
        let mut board = board(Env::EsixAloneDoubling, &[]);
        assert_eq!(board.runner.state().last_created_token_ids.len(), 2);
        let mut script = Script {
            order: order_first(first),
            ..Script::default()
        };
        let drive = resolve_head(&mut board, &mut script);
        assert!(drive.count(|seen| matches!(seen, Seen::Order(_))) >= 1);
        assert!(drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1);
        assert!(
            board.runner.state().last_created_token_ids.is_empty(),
            "{first} first: ledger = {:?}",
            board.runner.state().last_created_token_ids
        );
    }
}

/// R6f-L paired positive: with Grizzly Bears to copy, the same answer leaves
/// the ledger naming the copies it created.
#[test]
fn r6f_l_positive_copies_are_the_ledger() {
    let mut board = board(Env::EsixBears, &[]);
    let drive = resolve_head(&mut board, &mut Script::default());
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Copy(_))), 1);
    let state = board.runner.state();
    assert!(!state.last_created_token_ids.is_empty());
    for id in &state.last_created_token_ids {
        assert_eq!(state.objects[id].name, "Grizzly Bears");
        assert!(state.objects[id].is_token);
    }
}

/// R6g (Divine Visitation; CR 614.1a): each creation becomes that many
/// Angels; the Angels are those tokens.
#[test]
fn r6g_divine_visitation_angels() {
    let mut board = board(Env::DivineVisitation, &pacifisms(3));
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(derived_named(&board, "Angel").len(), 3);
    assert_eq!(
        derived_population(&board).len(),
        3,
        "no Cat, Bird or Ox exists"
    );
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R6h (Jinnie Fay; CR 614.1a, 614.6, 616.1f): every creation is offered the
/// substitute and pauses on its branch answer; the substitutes are those
/// tokens. Both branch arms are reached.
#[test]
fn r6h_jinnie_fay_substitutes() {
    let mut board = board(Env::JinnieFay, &pacifisms(6));
    let mut answered = 0;
    let mut script = Script {
        branch: Box::new(move |_| {
            answered += 1;
            usize::from(answered > 1)
        }),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1);
    assert!(drive.count(|seen| matches!(seen, Seen::Branch(_))) >= 2);
    assert_each_token_got_one_aura(&board, &drive, false);
    let state = board.runner.state();
    for id in derived_population(&board) {
        let token = &state.objects[&id];
        assert!(
            token.name == "Cat" && token.has_keyword(&Keyword::Haste) || token.name == "Dog",
            "every token is a substitute; got {}",
            token.name
        );
    }
    assert!(
        board.runner.state().objects[&board.named("Jinnie Fay, Jetmir's Second")]
            .attachments
            .is_empty()
    );
}

/// R6i (Moonlit Meditation; CR 614.1a, 614.6, 707.2): the first creation of
/// the turn becomes copies of the enchanted Grizzly Bears, delivered at the
/// accept answer; the enchanted permanent itself is not iterated.
#[test]
fn r6i_moonlit_meditation_copies() {
    let mut board = board(Env::Moonlit, &pacifisms(6));
    let bears = board.named("Grizzly Bears");
    let moonlit = board.named("Moonlit Meditation");
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    assert_eq!(
        drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))),
        1
    );
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Copy(_))), 0);
    assert!(!derived_named(&board, "Grizzly Bears").is_empty());
    assert_each_token_got_one_aura(&board, &drive, false);
    assert_eq!(
        board.runner.state().objects[&bears].attachments,
        vec![moonlit]
    );
}

/// R6j (CR 614.1a): declining each optional substitute delivers the printed
/// tokens after the answer; the Cat, the Bird and the Ox are those tokens.
#[test]
fn r6j_declined_substitutes() {
    for env in [Env::EsixBears, Env::JinnieFay, Env::Moonlit] {
        let mut board = board(env, &pacifisms(3));
        let mut script = Script {
            accept_replacement: Box::new(|_| false),
            ..Script::default()
        };
        let drive = run(&mut board, &mut script);
        assert_settled(&board.runner);
        assert!(
            drive.count(|seen| matches!(seen, Seen::OptionalReplacement(_))) >= 1,
            "{env:?}: reach guard"
        );
        for name in ["Cat", "Bird", "Ox"] {
            let token = the_derived(&board, name);
            assert_eq!(board.runner.state().objects[&token].attachments.len(), 1);
        }
        assert_eq!(
            derived_population(&board).len(),
            3,
            "{env:?}: no substitute"
        );
        assert_each_token_got_one_aura(&board, &drive, false);
    }
}

/// R6k (Crafty Cutpurse; CR 111.2, 614.1a): the tokens are created under
/// P1's control and are still "those tokens"; P0 decides each "you may" and
/// its Auras enchant P1's tokens.
#[test]
fn r6k_crafty_cutpurse_redirect() {
    let mut board = board(Env::Cutpurse, &pacifisms(3));
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    let state = board.runner.state();
    let derived = derived_population(&board);
    assert_eq!(derived.len(), 3);
    for id in &derived {
        assert_eq!(state.objects[id].controller, P1, "CR 111.2 as replaced");
    }
    for aura in &board.auras {
        assert_eq!(state.objects[aura].controller, P0);
    }
    assert_each_token_got_one_aura(&board, &drive, false);
}

/// R6k, Kaya's Ghostform variant (CR 303.4i, ruling L2): "Enchant creature or
/// planeswalker you control" can't enchant P1's Cat, so it stays in P0's
/// hand; the Pacifisms chosen for the Bird and the Ox enter attached.
#[test]
fn r6k_kayas_ghostform_denied_on_opponents_token() {
    let mut board = board(
        Env::Cutpurse,
        &[
            ("Kaya's Ghostform", Zone::Hand),
            ("Pacifism", Zone::Hand),
            ("Pacifism", Zone::Hand),
        ],
    );
    let ghostform = board.auras[0];
    let enchant = board.runner.state().objects[&ghostform]
        .keywords
        .iter()
        .find_map(|kw| match kw {
            Keyword::Enchant(filter) => Some(filter.clone()),
            _ => None,
        })
        .expect("reach guard: Kaya's Ghostform has its Enchant keyword");
    assert!(
        matches!(&enchant, TargetFilter::Or { filters } if filters.len() == 2),
        "reach guard: Enchant creature or planeswalker you control; got {enchant:?}"
    );
    let mut script = Script {
        zone: picks(vec![ghostform, board.auras[1], board.auras[2]]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.consumer_prompts(), 3);
    assert_eq!(board.runner.state().objects[&ghostform].zone, Zone::Hand);
    assert!(!crossed_battlefield(&drive.events, ghostform));
    let cat = the_derived(&board, "Cat");
    let bird = the_derived(&board, "Bird");
    let ox = the_derived(&board, "Ox");
    assert_eq!(board.runner.state().objects[&cat].controller, P1);
    assert!(board.runner.state().objects[&cat].attachments.is_empty());
    assert_eq!(attached_to(&board, board.auras[1]), Some(bird));
    assert_eq!(attached_to(&board, board.auras[2]), Some(ox));
}

/// R6k-x (Xantcha; CR 707.2, 614.12, 614.1a): Esix's copy of Xantcha carries
/// Xantcha's own entry replacement; the copy is one of those tokens whoever
/// controls it.
#[test]
fn r6k_x_esix_copy_of_xantcha() {
    let mut board = board(Env::EsixXantcha, &pacifisms(6));
    let xantcha = board.named("Xantcha, Sleeper Agent");
    let mut script = Script {
        copy: Box::new(move |valid| {
            assert!(valid.contains(&xantcha));
            Some(xantcha)
        }),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Copy(_))), 1);
    let copies = derived_named(&board, "Xantcha, Sleeper Agent");
    assert!(!copies.is_empty(), "reach guard: the copy was created");
    eprintln!(
        "R6k-x: copy controller = {:?}",
        copies
            .iter()
            .map(|id| board.runner.state().objects[id].controller)
            .collect::<Vec<_>>()
    );
    assert_each_token_got_one_aura(&board, &drive, false);
    assert!(board.runner.state().objects[&xantcha]
        .attachments
        .is_empty());
}

/// R6l (Academy Manufactor on Esix's copy of Tough Cookie; CR 616.1f, 707.2,
/// 614.1a): every token the modified creation delivered is iterated; only the
/// creature tokens can hold Pacifism (CR 303.4i, ruling L2). The population is
/// read when Livestock's trigger has left the stack: the copies' own "create a
/// Food token" triggers go on the stack only afterwards (CR 603.3).
#[test]
fn r6l_manufactor_on_esix_copy() {
    let mut board = board(Env::EsixCookieManufactor, &pacifisms(8));
    let cookie = board.named("Tough Cookie");
    let mut script = Script {
        copy: Box::new(move |valid| {
            assert!(valid.contains(&cookie));
            Some(cookie)
        }),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(!trigger_on_stack(&board.runner, board.livestock));
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Copy(_))), 1);
    let state = board.runner.state();
    assert!(
        derived_population(&board).iter().any(|id| state.objects[id]
            .card_types
            .subtypes
            .iter()
            .any(|s| s == "Food")),
        "reach guard: a Food token was created"
    );
    assert_each_token_got_one_aura(&board, &drive, true);
    for name in ["Tough Cookie", "Academy Manufactor", "Esix, Fractal Bloom"] {
        assert!(state.objects[&board.named(name)].attachments.is_empty());
    }
}

/// R6m (Hallowed Moonlight; CR 614.1a, 111.7, 704.5d, 400.7): every creature
/// token the trigger would create is exiled instead, so no token is on the
/// battlefield and nothing is iterated. Paired positive: R2's three prompts.
#[test]
fn r6m_hallowed_moonlight_exiles_the_tokens() {
    let mut board = board(Env::HallowedMoonlight, &pacifisms(3));
    let hallowed = board.named("Hallowed Moonlight");
    assert_eq!(
        board.runner.state().objects[&hallowed].zone,
        Zone::Graveyard
    );
    assert_eq!(
        board.hand_after_setup, 4,
        "reach guard: three Pacifisms and the drawn card"
    );
    let drive = run(&mut board, &mut Script::default());
    assert_settled(&board.runner);
    let created_elsewhere = drive
        .events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::TokenCreated { object_id, .. }
            if !board.runner.state().battlefield.contains(object_id))
        })
        .count();
    assert_eq!(
        created_elsewhere, 3,
        "reach guard: three creations were exiled"
    );
    assert!(derived_population(&board).is_empty());
    assert_eq!(drive.consumer_prompts(), 0, "seen {:?}", drive.seen);
    for aura in &board.auras {
        assert_eq!(board.runner.state().objects[aura].zone, Zone::Hand);
    }
}

/// R10: two Livestock deaths in one turn build disjoint populations.
#[test]
fn r10_two_deaths_disjoint_populations() {
    let db = shared_card_db().expect("fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = add_livestock(&mut scenario, P0);
    let second = add_livestock(&mut scenario, P0);
    let auras: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_real_card(P0, "Pacifism", Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    parsed_livestock(&runner, first);
    parsed_livestock(&runner, second);
    let start: BTreeSet<ObjectId> = runner.state().battlefield.iter().copied().collect();
    dies(&mut runner, first);
    let one = drive(&mut runner, first, &mut Script::default());
    let after_first: BTreeSet<ObjectId> = runner.state().battlefield.iter().copied().collect();
    let first_tokens: BTreeSet<ObjectId> = after_first
        .iter()
        .copied()
        .filter(|id| !start.contains(id) && runner.state().objects[id].is_token)
        .collect();
    dies(&mut runner, second);
    let two = drive(&mut runner, second, &mut Script::default());
    assert_settled(&runner);
    let state = runner.state();
    let second_tokens: BTreeSet<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| !after_first.contains(id) && state.objects[id].is_token)
        .collect();
    assert_eq!(one.consumer_prompts(), 3);
    assert_eq!(two.consumer_prompts(), 3);
    assert_eq!(first_tokens.len(), 3);
    assert_eq!(second_tokens.len(), 3);
    for token in first_tokens.iter().chain(second_tokens.iter()) {
        assert_eq!(state.objects[token].attachments.len(), 1, "{token:?}");
    }
    for aura in auras {
        assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
    }
}

// ---------------------------------------------------------------------------
// U4: per-token "you may" and the member as the Attach host
// ---------------------------------------------------------------------------

/// R3 (CR 608.2d): each token gets its own "you may": the first decision is
/// the Cat's prompt; accept, decline, accept.
#[test]
fn r3_each_token_has_its_own_you_may() {
    let mut board = board(
        Env::Plain,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let (pacifism, rancor) = (board.auras[0], board.auras[1]);
    let mut script = Script {
        consumer: answers(&[true, false, true]),
        zone: prefer(vec![pacifism, rancor]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(
        matches!(drive.seen.first(), Some(Seen::Consumer(_))),
        "the first decision is the Cat's own prompt; seen {:?}",
        drive.seen
    );
    assert_eq!(drive.consumer_prompts(), 3);
    let (cat, bird, ox) = (
        the_derived(&board, "Cat"),
        the_derived(&board, "Bird"),
        the_derived(&board, "Ox"),
    );
    assert_eq!(attached_to(&board, pacifism), Some(cat));
    assert!(board.runner.state().objects[&bird].attachments.is_empty());
    assert_eq!(attached_to(&board, rancor), Some(ox));
}

/// R3, decline-all: nothing moves; three prompts were seen.
#[test]
fn r3_decline_all_moves_nothing() {
    let mut board = board(
        Env::Plain,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let mut script = Script {
        consumer: answers(&[]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.consumer_prompts(), 3);
    assert_eq!(
        board.runner.state().objects[&board.auras[0]].zone,
        Zone::Hand
    );
    assert_eq!(
        board.runner.state().objects[&board.auras[1]].zone,
        Zone::Graveyard
    );
}

/// R4 (CR 303.4f: the host is specified; CR 608.2c): each Aura attaches to
/// the token whose iteration picked it, from hand and from graveyard, with no
/// host prompt; a moved Aura is not offered again.
#[test]
fn r4_each_aura_attaches_to_its_own_token() {
    let mut board = board(
        Env::Plain,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let (pacifism, rancor) = (board.auras[0], board.auras[1]);
    let mut script = Script {
        zone: prefer(vec![pacifism, rancor]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::AuraHost)), 0);
    let zones: Vec<&Vec<ObjectId>> = drive
        .seen
        .iter()
        .filter_map(|seen| match seen {
            Seen::Zone(cards) => Some(cards),
            _ => None,
        })
        .collect();
    assert!(
        zones
            .first()
            .is_some_and(|cards| cards.contains(&pacifism) && cards.contains(&rancor)),
        "reach guard: the Cat's pick offered both; seen {:?}",
        drive.seen
    );
    assert!(zones.iter().skip(1).all(|cards| !cards.contains(&pacifism)));
    let (cat, bird) = (the_derived(&board, "Cat"), the_derived(&board, "Bird"));
    assert_eq!(attached_to(&board, pacifism), Some(cat));
    assert_eq!(attached_to(&board, rancor), Some(bird));
    assert_eq!(
        board.runner.state().objects[&cat].attachments,
        vec![pacifism]
    );
    assert_eq!(
        board.runner.state().objects[&bird].attachments,
        vec![rancor]
    );
}

/// R4r: the resumed iterations bind their own member (the third Aura, picked
/// on a resumed iteration, goes to the Ox).
#[test]
fn r4r_resumed_iterations_bind_their_own_member() {
    let mut board = board(
        Env::Plain,
        &[
            ("Pacifism", Zone::Hand),
            ("Rancor", Zone::Graveyard),
            ("Holy Mantle", Zone::Hand),
        ],
    );
    let (pacifism, rancor, mantle) = (board.auras[0], board.auras[1], board.auras[2]);
    let mut script = Script {
        zone: prefer(vec![pacifism, rancor, mantle]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.consumer_prompts(), 3);
    let (cat, bird, ox) = (
        the_derived(&board, "Cat"),
        the_derived(&board, "Bird"),
        the_derived(&board, "Ox"),
    );
    assert_eq!(attached_to(&board, pacifism), Some(cat));
    assert_eq!(attached_to(&board, rancor), Some(bird));
    assert_eq!(attached_to(&board, mantle), Some(ox));
    // No token moved zones during the iterations: only the Auras moved.
    for token in [cat, bird, ox] {
        assert_eq!(board.runner.state().objects[&token].zone, Zone::Battlefield);
        assert!(!drive.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), .. }
                if *object_id == token
        )));
    }
}

/// RS1 (CR 303.4i): the paused pick for the Cat (Pacifism in hand and Rancor
/// in the graveyard eligible) delivers the Cat as host with no host prompt,
/// across a save/load at the pick.
#[test]
fn rs1_paused_pick_delivers_the_member_host_across_save() {
    let mut board = board(
        Env::Plain,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let rancor = board.auras[1];
    let mut stop = Script {
        stop_at_consumer: true,
        ..Script::default()
    };
    let _ = run(&mut board, &mut stop);
    let mut events = Vec::new();
    act(
        &mut board.runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "two candidates pause the Cat's pick; waiting_for = {:?}",
        board.runner.state().waiting_for
    );
    let saved = serde_json::to_string(&engine::types::game_state::PersistedGameState::capture(
        board.runner.state().clone(),
    ))
    .expect("the paused pick saves");
    let restored = serde_json::from_str::<engine::types::game_state::PersistedGameState>(&saved)
        .expect("decodes")
        .into_game_state()
        .expect("restores");
    board.runner = GameRunner::from_state(restored);
    act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![rancor],
        },
        &mut events,
    );
    let mut rest = Script {
        consumer: answers(&[]),
        ..Script::default()
    };
    let rest = drive(&mut board.runner, board.livestock, &mut rest);
    assert_settled(&board.runner);
    assert_eq!(rest.count(|seen| matches!(seen, Seen::AuraHost)), 0);
    let cat = the_derived(&board, "Cat");
    assert_eq!(attached_to(&board, rancor), Some(cat));
    assert!(board
        .runner
        .state()
        .resolving_continuation_attach_host
        .is_none());
}

/// RS2 (H1): after iteration 1's paused pick, iteration 2 (the Bird, a single
/// eligible Aura left: the shortcut) sees its own member.
#[test]
fn rs2_second_iteration_sees_its_own_member() {
    let mut board = board(
        Env::Plain,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let (pacifism, rancor) = (board.auras[0], board.auras[1]);
    let mut script = Script {
        consumer: answers(&[true, true, false]),
        zone: prefer(vec![rancor, pacifism]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(
        drive.count(|seen| matches!(seen, Seen::Zone(_))),
        1,
        "reach guard: iteration 1 paused, iteration 2 took the shortcut"
    );
    let (cat, bird) = (the_derived(&board, "Cat"), the_derived(&board, "Bird"));
    assert_eq!(attached_to(&board, rancor), Some(cat));
    assert_eq!(attached_to(&board, pacifism), Some(bird));
}

/// RS3 (ruling L2, CR 303.4i): Wild Growth ("Enchant land") in the graveyard,
/// chosen for the Cat through the multi-candidate pause (hand AND graveyard
/// candidates), stays in the graveyard with no battlefield entry and no host
/// prompt; the Pacifism from the hand chosen next enters attached.
#[test]
fn rs3_illegal_aura_stays_via_the_pause() {
    let mut board = board(
        Env::Plain,
        &[("Wild Growth", Zone::Graveyard), ("Pacifism", Zone::Hand)],
    );
    let (growth, pacifism) = (board.auras[0], board.auras[1]);
    let mut script = Script {
        consumer: answers(&[true, true, false]),
        zone: picks(vec![growth, pacifism]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert!(drive.count(|seen| matches!(seen, Seen::Zone(_))) >= 1);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::AuraHost)), 0);
    assert_eq!(board.runner.state().objects[&growth].zone, Zone::Graveyard);
    assert!(!crossed_battlefield(&drive.events, growth));
    let bird = the_derived(&board, "Bird");
    let cat = the_derived(&board, "Cat");
    assert!(board.runner.state().objects[&cat].attachments.is_empty());
    assert_eq!(
        attached_to(&board, pacifism),
        Some(bird),
        "paired positive: Pacifism chosen for the Bird enters attached to it"
    );
}

/// RS3, shortcut route: a lone Wild Growth in the graveyard chosen for the
/// Cat stays there.
#[test]
fn rs3_illegal_aura_stays_via_the_shortcut() {
    let mut board = board(Env::Plain, &[("Wild Growth", Zone::Graveyard)]);
    let growth = board.auras[0];
    let mut script = Script {
        consumer: answers(&[true]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.consumer_prompts(), 3);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Zone(_))), 0);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::AuraHost)), 0);
    assert_eq!(board.runner.state().objects[&growth].zone, Zone::Graveyard);
    assert!(!crossed_battlefield(&drive.events, growth));
}

/// RS4: inside a drained frame (the compound board's paused creations), the
/// Cat's iteration attaches its Aura to the Cat.
#[test]
fn rs4_member_host_after_a_drained_creation_pause() {
    let mut board = board(
        Env::Compound,
        &[("Pacifism", Zone::Hand), ("Rancor", Zone::Graveyard)],
    );
    let rancor = board.auras[1];
    let mut script = Script {
        consumer: answers(&[true]),
        zone: prefer(vec![rancor]),
        ..Script::default()
    };
    let drive = run(&mut board, &mut script);
    assert_settled(&board.runner);
    assert_eq!(drive.count(|seen| matches!(seen, Seen::Order(_))), 6);
    let cat = the_derived(&board, "Cat");
    assert_eq!(attached_to(&board, rancor), Some(cat));
}

// ---------------------------------------------------------------------------
// Parse identity and the reveal-before-run fixture
// ---------------------------------------------------------------------------

/// R-EQ (CR 608.2c, CR 608.2d, CR 303.4f): the production parse of Liberated
/// Livestock's second sentence is the reviewed instrument, every field but
/// `description` equal (the consumer subtree under the Ox).
#[test]
fn parse_equals_the_reviewed_instrument() {
    let board = board(Env::Plain, &[]);
    assert_parse_is_instrument(&board.parsed);
}

/// Synthetic: Dack Fayden, Helping Hand's first two sentences (its enters
/// trigger, "When Dack Fayden enters" replaced by "When this creature
/// enters") followed by Liberated Livestock's two sentences verbatim. No
/// printed card has a reveal-until before a token run; the nearest printed
/// cards are Dack Fayden, Helping Hand and Liberated Livestock.
const REVEAL_THEN_LIVESTOCK: &str = "When this creature enters, reveal cards from the top of your library until you reveal X creature cards, where X is the number of opponents you have. Put those creature cards onto the battlefield, then shuffle. Create a 1/1 white Cat creature token with lifelink, a 1/1 white Bird creature token with flying, and a 2/4 white Ox creature token. For each of those tokens, you may put an Aura card from your hand and/or graveyard onto the battlefield attached to it.";

/// R9n (CR 608.2c, CR 400.7): a reveal-until before a token run does not
/// capture the run's population sentinel. Two players (X = 1); Grizzly Bears
/// is P0's library; four Pacifisms in hand; every prompt accepted. The
/// consumer iterates exactly the Cat, Bird and Ox, and the revealed Grizzly
/// Bears is never a member.
#[test]
fn r9n_reveal_before_token_run_is_not_the_population() {
    let db = shared_card_db().expect("fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Reveal Livestock", 5, 4, REVEAL_THEN_LIVESTOCK)
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let auras: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_real_card(P0, "Pacifism", Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    assert!(
        runner.state().players[0].library.iter().eq([&bears]),
        "Grizzly Bears is P0's whole library"
    );

    // Reach guard (U-d): the parse carries the per-token consumer, of the
    // same shape as Liberated Livestock's own.
    let execute = runner.state().objects[&source].base_trigger_definitions[0]
        .execute
        .as_deref()
        .expect("the enters trigger executes")
        .clone();
    let consumer = std::iter::successors(Some(&execute), |def| def.sub_ability.as_deref())
        .find(|def| {
            def.repeat_for
                .as_ref()
                .is_some_and(QuantityExpr::iterates_published_population)
                && def.forward_result
        })
        .unwrap_or_else(|| panic!("the parse carries the per-token consumer: {execute:#?}"));
    assert_eq!(
        without_descriptions(consumer),
        without_descriptions(&livestock_consumer()),
        "the consumer has Liberated Livestock's own shape"
    );

    let before: BTreeSet<ObjectId> = runner.state().battlefield.iter().copied().collect();
    let mut moved = Vec::new();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(source, Zone::Battlefield, source),
        &mut moved
    ));
    process_triggers(runner.state_mut(), &moved);
    let drive = drive(&mut runner, source, &mut Script::default());
    assert_settled(&runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&bears].zone,
        Zone::Battlefield,
        "reach guard: the reveal resolved and put Grizzly Bears onto the battlefield"
    );
    assert_eq!(drive.consumer_prompts(), 3, "seen {:?}", drive.seen);
    let tokens: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| !before.contains(id) && state.objects[id].is_token)
        .collect();
    assert_eq!(tokens.len(), 3, "the run's three tokens");
    for name in ["Cat", "Bird", "Ox"] {
        let token = tokens
            .iter()
            .copied()
            .find(|id| state.objects[id].name == name)
            .unwrap_or_else(|| panic!("the {name} token"));
        let attachments = &state.objects[&token].attachments;
        assert_eq!(attachments.len(), 1, "{name} holds one Pacifism");
        assert!(auras.contains(&attachments[0]), "{name}: {attachments:?}");
    }
    assert!(
        state.objects[&bears].attachments.is_empty(),
        "the revealed Grizzly Bears is not a member"
    );
}
