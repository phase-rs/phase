//! CR 603.12: the "When <zone change> this way, <body>" reflexive triggered
//! ability class (#9762). The head names a zone change an earlier instruction
//! of the same resolution performed; the reflexive is created after it, its
//! targets are chosen as it is put on the stack (CR 603.3d), and its body reads
//! the moved objects through referents the stack object carries.
//!
//! Shapes the engine cannot carry fail closed at parse time (the gate's event
//! must come from the instruction just before it; the body's object reference
//! must not be an unbound parent target).

use engine::game::object_reads::Reader;
use std::collections::VecDeque;

use engine::game::combat::{has_cant_be_blocked_static, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, Effect, FilterProp, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// What happened while driving one resolution to an empty stack.
#[derive(Default)]
struct Drive {
    /// Zone of the watched object at each target prompt, in order.
    target_prompts: Vec<Zone>,
    /// Number of target slots offered at each target prompt, in order.
    target_slots: Vec<usize>,
    /// Cards offered at each `EffectZoneChoice`, in order.
    zone_choices: Vec<Vec<ObjectId>>,
    /// Distinct triggered abilities seen on top of the stack at a priority
    /// window.
    triggers_on_stack: usize,
    seen_triggers: Vec<ObjectId>,
    /// `DiscardChoice` prompts answered.
    discard_choices: usize,
    /// `OptionalEffectChoice` prompts answered.
    optional_prompts: usize,
    /// `ReplacementChoice` prompts answered.
    replacement_prompts: usize,
}

struct Plan {
    watched: ObjectId,
    targets: VecDeque<Vec<TargetRef>>,
    picks: Vec<ObjectId>,
    accept_optional: bool,
    apply_replacement: bool,
}

impl Plan {
    fn new(watched: ObjectId) -> Self {
        Self {
            watched,
            targets: VecDeque::new(),
            picks: Vec::new(),
            accept_optional: true,
            apply_replacement: true,
        }
    }
    fn decline_replacement(mut self) -> Self {
        self.apply_replacement = false;
        self
    }
    fn target(mut self, targets: Vec<TargetRef>) -> Self {
        self.targets.push_back(targets);
        self
    }
    fn picks(mut self, picks: Vec<ObjectId>) -> Self {
        self.picks = picks;
        self
    }
    fn decline_optional(mut self) -> Self {
        self.accept_optional = false;
        self
    }
}

fn pick(plan: &Plan, offered: &[ObjectId], count: usize) -> Vec<ObjectId> {
    plan.picks
        .iter()
        .copied()
        .filter(|card| offered.contains(card))
        .take(count)
        .collect()
}

fn drive(r: &mut GameRunner, mut plan: Plan) -> Drive {
    let mut out = Drive::default();
    for _ in 0..80 {
        if std::env::var_os("ZCR_TRACE").is_some() {
            let text = format!("{:?}", r.state().waiting_for);
            eprintln!("TRACE {}", &text[..text.len().min(400)]);
        }
        let result =
            match r.state().waiting_for.clone() {
                WaitingFor::TargetSelection { target_slots, .. }
                | WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                    out.target_prompts
                        .push(r.state().objects[&plan.watched].zone);
                    out.target_slots.push(target_slots.len());
                    let targets = plan.targets.pop_front().unwrap_or_default();
                    r.act(GameAction::SelectTargets { targets })
                }
                WaitingFor::DiscardChoice { cards, count, .. } => {
                    out.discard_choices += 1;
                    let chosen = pick(&plan, &cards, count);
                    r.act(GameAction::SelectCards { cards: chosen })
                }
                WaitingFor::EffectZoneChoice { cards, count, .. } => {
                    out.zone_choices.push(cards.clone());
                    let chosen = pick(&plan, &cards, count);
                    r.act(GameAction::SelectCards { cards: chosen })
                }
                WaitingFor::DigChoice {
                    cards, keep_count, ..
                } => {
                    let chosen = pick(&plan, &cards, keep_count);
                    r.act(GameAction::SelectCards { cards: chosen })
                }
                WaitingFor::ScryChoice { .. } => r.act(GameAction::SelectCards { cards: vec![] }),
                WaitingFor::OptionalEffectChoice { .. } => {
                    out.optional_prompts += 1;
                    r.act(GameAction::DecideOptionalEffect {
                        accept: plan.accept_optional,
                    })
                }
                WaitingFor::ReplacementChoice { candidates, .. } => {
                    out.replacement_prompts += 1;
                    let index = candidates
                        .iter()
                        .position(|candidate| {
                            (candidate.description == "Decline") != plan.apply_replacement
                        })
                        .unwrap_or(0);
                    r.act(GameAction::ChooseReplacement { index })
                }
                WaitingFor::ManaPayment { .. } => r.act(GameAction::PassPriority),
                WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    if let Some(entry) = r.state().stack.back().filter(|entry| {
                        matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                    }) {
                        if !out.seen_triggers.contains(&entry.id) {
                            out.seen_triggers.push(entry.id);
                            out.triggers_on_stack += 1;
                        }
                    }
                    r.act(GameAction::PassPriority)
                }
                other => panic!("unexpected prompt {other:?}"),
            };
        result.expect("action accepted");
    }
    out
}

fn cast(r: &mut GameRunner, spell: ObjectId) {
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("cast");
}

fn counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn spell_ability(text: &str, name: &str) -> AbilityDefinition {
    let parsed = parse_oracle_text(text, name, &[], &["Sorcery".to_string()], &[]);
    parsed
        .abilities
        .into_iter()
        .next()
        .expect("one spell ability")
}

/// The first `Unimplemented` name along the ability's sub chain.
fn unimplemented_name(def: &AbilityDefinition) -> Option<String> {
    let mut node = Some(def);
    while let Some(current) = node {
        if let Effect::Unimplemented { name, .. } = current.effect.as_ref() {
            return Some(name.clone());
        }
        node = current.sub_ability.as_deref();
    }
    None
}

/// Reach guard for a negative: the printed chain is the supported reflexive
/// shape (no `Unimplemented`, and a node gated by the `WhenYouDo` creation
/// marker with a zone-change event), so "nothing happened" can't come from a
/// fail-closed parse.
fn assert_supported_zone_change_reflexive(def: &AbilityDefinition) {
    assert_eq!(unimplemented_name(def), None, "supported chain: {def:?}");
    let mut node = Some(def);
    while let Some(current) = node {
        if current.condition.as_ref().is_some_and(|condition| {
            condition.has_when_you_do_marker() && condition.zone_changed_this_way_head().is_some()
        }) {
            return;
        }
        node = current.sub_ability.as_deref();
    }
    panic!("no zone-change reflexive gate in {def:?}");
}

// ---------------------------------------------------------------------------
// Discard heads
// ---------------------------------------------------------------------------

const GLACIAL_DRAGONHUNT: &str = "Draw a card, then you may discard a card. When you discard a nonland card this way, Glacial Dragonhunt deals 3 damage to target creature.";

fn glacial_fixture() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Glacial Dragonhunt", false, GLACIAL_DRAGONHUNT)
        .id();
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    s.add_card_to_library_top(P0, "Library Card");
    let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    (s.build(), spell, three, opp)
}

/// CR 603.12 + CR 603.3d: Glacial Dragonhunt announces no target as it is cast;
/// the reflexive asks for "target creature" after the nonland discard.
#[test]
fn glacial_dragonhunt_targets_after_the_discard() {
    let (mut r, spell, three, opp) = glacial_fixture();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(three)
            .target(vec![TargetRef::Object(opp)])
            .picks(vec![three]),
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard],
        "one target prompt, after the card was discarded"
    );
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 3);
}

/// CR 603.12: declining the optional discard means the event never happened.
#[test]
fn glacial_dragonhunt_decline_creates_no_reflexive() {
    assert_supported_zone_change_reflexive(&spell_ability(
        GLACIAL_DRAGONHUNT,
        "Glacial Dragonhunt",
    ));
    let (mut r, spell, three, opp) = glacial_fixture();
    cast(&mut r, spell);
    let out = drive(&mut r, Plan::new(three).decline_optional());
    assert_eq!(
        out.optional_prompts, 1,
        "reach: the optional discard was offered, then declined"
    );
    assert_eq!(
        out.discard_choices, 0,
        "declined before any card was chosen"
    );
    assert!(out.target_prompts.is_empty(), "no target prompt");
    assert_eq!(out.triggers_on_stack, 0, "no reflexive on the stack");
    assert_eq!(
        r.state().objects[&three].zone,
        Zone::Hand,
        "reach: nothing discarded"
    );
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 0);
}

/// Borborygmos and Fblthp's body: "twice that much" reads the number discarded
/// this way after the reflexive leaves the creating resolution.
#[test]
fn borborygmos_body_twice_that_much_survives_the_stack() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Draw a card, then you may discard any number of land cards. When you discard one or more cards this way, Probe deals twice that much damage to target creature.",
        )
        .id();
    let l1 = s.add_land_to_hand(P0, "Land One").id();
    let l2 = s.add_land_to_hand(P0, "Land Two").id();
    s.add_card_to_library_top(P0, "Library Card");
    let opp = s.add_creature(P1, "Opp Giant", 9, 9).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    let mut r = s.build();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(l1)
            .target(vec![TargetRef::Object(opp)])
            .picks(vec![l1, l2]),
    );
    assert_eq!(out.target_prompts, vec![Zone::Graveyard]);
    assert_eq!(
        r.state().objects[&opp].damage_marked(Reader::Outside),
        4,
        "twice the two discarded"
    );
}

// ---------------------------------------------------------------------------
// Redirected discards (CR 701.9a + CR 702.35a): a discarded card a
// replacement sends elsewhere is still discarded "this way".
// ---------------------------------------------------------------------------

const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

const LIBRARY_OF_LENG: &str = "You have no maximum hand size.\nIf an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.";

/// Probe P1: Glacial Dragonhunt's chosen discard is exiled by Rest in Peace on
/// its way out of the hand; the reflexive still triggers and deals 3.
#[test]
fn glacial_dragonhunt_reflexive_fires_when_rest_in_peace_exiles_the_discard() {
    let (mut r, spell, three, opp) = {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Glacial Dragonhunt", false, GLACIAL_DRAGONHUNT)
            .id();
        let three = s
            .add_spell_to_hand(P0, "Three Drop", false)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        s.add_card_to_library_top(P0, "Library Card");
        let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
        s.add_creature(P1, "Opp Cub", 1, 1);
        s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
        (s.build(), spell, three, opp)
    };
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(three)
            .target(vec![TargetRef::Object(opp)])
            .picks(vec![three]),
    );
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    assert_eq!(
        r.state().objects[&three].zone,
        Zone::Exile,
        "reach: Rest in Peace sent the discarded card to exile"
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Exile],
        "one target prompt, after the card was discarded into exile"
    );
    assert_eq!(out.triggers_on_stack, 1, "one reflexive on the stack");
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 3);
}

/// Control: a forced discard with no choice (the hand's only card) under Rest
/// in Peace publishes through the synchronous chain path, unchanged.
#[test]
fn forced_discard_under_rest_in_peace_fires_the_reflexive() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Discard a card. When you discard a nonland card this way, Probe deals 3 damage to target creature.",
        )
        .id();
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let mut r = s.build();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(three).target(vec![TargetRef::Object(opp)]),
    );
    assert_eq!(out.discard_choices, 0, "reach: no choice, a forced discard");
    assert_eq!(r.state().objects[&three].zone, Zone::Exile);
    assert_eq!(out.target_prompts, vec![Zone::Exile]);
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 3);
}

/// The replacement-paused path: Library of Leng asks whether the chosen discard
/// goes on top of the library instead (modelled as hand → graveyard →
/// library). Applied or declined, the card is discarded and the reflexive
/// triggers. No instruction precedes the discard, so only this discard can
/// satisfy the gate.
fn library_of_leng_discard(apply: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Discard a card. When you discard a card this way, Probe deals 3 damage to target creature.",
        )
        .id();
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    s.add_spell_to_hand(P0, "Two Drop", false)
        .with_mana_cost(ManaCost::generic(2));
    let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    s.add_enchantment_from_oracle(P0, "Library of Leng", LIBRARY_OF_LENG);
    let mut r = s.build();
    cast(&mut r, spell);
    let plan = Plan::new(three)
        .target(vec![TargetRef::Object(opp)])
        .picks(vec![three]);
    let plan = if apply {
        plan
    } else {
        plan.decline_replacement()
    };
    let out = drive(&mut r, plan);
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    assert_eq!(
        out.replacement_prompts, 1,
        "reach: the discard paused on Library of Leng's choice"
    );
    let landed = if apply {
        Zone::Library
    } else {
        Zone::Graveyard
    };
    assert_eq!(r.state().objects[&three].zone, landed);
    assert_eq!(out.target_prompts, vec![landed]);
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 3);
}

#[test]
fn library_of_leng_redirected_discard_still_triggers_the_reflexive() {
    library_of_leng_discard(true);
}

#[test]
fn library_of_leng_declined_discard_to_the_graveyard_is_unchanged() {
    library_of_leng_discard(false);
}

const VOHAR: &str = "{T}: Draw a card, then discard a card. If you discarded an instant or sorcery card this way, each opponent loses 1 life and you gain 1 life.\n{2}, Sacrifice Vohar: You may cast target instant or sorcery card from your graveyard this turn. If that spell would be put into your graveyard, exile it instead. Activate only as a sorcery.";

/// Vohar, Vodalian Desecrator: the "If" sibling over the same discard
/// completion. With Rest in Peace the discarded instant is exiled, and is still
/// "discarded this way".
fn vohar_discards_an_instant(rest_in_peace: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let vohar = s
        .add_creature_from_oracle(P0, "Vohar, Vodalian Desecrator", 1, 2, VOHAR)
        .id();
    let bolt = s.add_spell_to_hand(P0, "Bolt", true).id();
    s.add_creature_to_hand(P0, "Hand Bear", 2, 2);
    s.add_card_to_library_top(P0, "Library Card");
    if rest_in_peace {
        s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    }
    let mut r = s.build();
    let (p0, p1) = (r.life(P0), r.life(P1));
    r.act(GameAction::ActivateAbility {
        source_id: vohar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate");
    let out = drive(&mut r, Plan::new(bolt).picks(vec![bolt]));
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    let landed = if rest_in_peace {
        Zone::Exile
    } else {
        Zone::Graveyard
    };
    assert_eq!(r.state().objects[&bolt].zone, landed);
    assert_eq!(r.life(P1), p1 - 1, "each opponent loses 1 life");
    assert_eq!(r.life(P0), p0 + 1, "you gain 1 life");
}

#[test]
fn vohar_discarded_instant_drains() {
    vohar_discards_an_instant(false);
}

#[test]
fn vohar_discarded_instant_exiled_by_rest_in_peace_still_drains() {
    vohar_discards_an_instant(true);
}

// ---------------------------------------------------------------------------
// Printed discard-head reflexives through their production entry points
// ---------------------------------------------------------------------------

const EVIE_FRYE: &str = "Partner with Jacob Frye (When this creature enters, target player may put Jacob into their hand from their library, then shuffle.)\n{1}, {T}: Draw a card, then discard a card. When you discard a creature card this way, target creature you control can't be blocked this turn.";

/// Evie Frye's activated ability: the reflexive's target is chosen after the
/// creature card is discarded, and that creature can't be blocked.
#[test]
fn evie_frye_activation_reflexive_targets_after_the_discard() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let evie = s
        .add_creature_from_oracle(P0, "Evie Frye", 2, 1, EVIE_FRYE)
        .id();
    s.add_basic_land(P0, ManaColor::Blue);
    let ally = s.add_creature(P0, "Ally", 2, 2).id();
    let hand_bear = s.add_creature_to_hand(P0, "Hand Bear", 2, 2).id();
    s.add_card_to_library_top(P0, "Library Card");
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: evie,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate");
    let out = drive(
        &mut r,
        Plan::new(hand_bear)
            .target(vec![TargetRef::Object(ally)])
            .picks(vec![hand_bear]),
    );
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard],
        "one target prompt, after the creature card was discarded"
    );
    assert!(has_cant_be_blocked_static(r.state(), ally));
    assert!(!has_cant_be_blocked_static(r.state(), evie));
}

const SERUM_CORE_CHIMERA: &str = "Flying\nWhenever you cast a noncreature spell, put an oil counter on this creature.\nRemove three oil counters from this creature: Draw a card. Then you may discard a nonland card. When you discard a card this way, this creature deals 3 damage to target creature or planeswalker. Activate only as a sorcery.";

/// Serum-Core Chimera's oil-counter activation: the damage's target is chosen
/// after the optional nonland discard.
#[test]
fn serum_core_chimera_activation_reflexive_targets_after_the_discard() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let chimera = s
        .add_creature_from_oracle(P0, "Serum-Core Chimera", 2, 4, SERUM_CORE_CHIMERA)
        .id();
    s.with_counter(chimera, CounterType::Generic("oil".to_string()), 3);
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    s.add_card_to_library_top(P0, "Library Card");
    let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: chimera,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate");
    assert_eq!(
        r.state().objects[&chimera]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("oil".to_string()))
            .copied()
            .unwrap_or(0),
        0,
        "reach: the three oil counters were removed as the cost"
    );
    let out = drive(
        &mut r,
        Plan::new(three)
            .target(vec![TargetRef::Object(opp)])
            .picks(vec![three]),
    );
    assert_eq!(out.optional_prompts, 1, "reach: the optional discard");
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    assert_eq!(out.target_prompts, vec![Zone::Graveyard]);
    assert_eq!(r.state().objects[&opp].damage_marked(Reader::Outside), 3);
}

const TEO: &str = "Flying\nWhenever one or more creatures you control with flying attack, draw a card, then discard a card. When you discard a nonland card this way, put a +1/+1 counter on target creature you control.";

/// Teo, Spirited Glider's attack trigger: the counter's target is chosen after
/// the nonland discard.
#[test]
fn teo_attack_trigger_reflexive_targets_after_the_discard() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let teo = s
        .add_creature_from_oracle(P0, "Teo, Spirited Glider", 1, 4, TEO)
        .id();
    let ally = s.add_creature(P0, "Ally", 2, 2).id();
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    s.add_card_to_library_top(P0, "Library Card");
    let mut r = s.build();
    r.advance_to_phase(Phase::DeclareAttackers);
    r.declare_attackers(&[(teo, AttackTarget::Player(P1))])
        .expect("Teo attacks");
    let out = drive(
        &mut r,
        Plan::new(three)
            .target(vec![TargetRef::Object(ally)])
            .picks(vec![three]),
    );
    assert_eq!(out.discard_choices, 1, "reach: an actual discard choice");
    assert_eq!(out.target_prompts, vec![Zone::Graveyard]);
    assert_eq!(counters(&r, ally), 1);
    assert_eq!(counters(&r, teo), 0);
}

// ---------------------------------------------------------------------------
// Exile heads
// ---------------------------------------------------------------------------

const HIDETSUGU_BODY: &str = "Exile the top card of your library. You may play that card this turn. When you exile a nonland card this way, Probe deals damage equal to the exiled card's mana value to any target.";

/// Hidetsugu, Devouring Chaos's ability body: the play permission between the
/// exile and the head is not the exiling instruction (CR 608.2c), so the
/// reflexive still sees the exiled card, targets after the exile, and deals
/// that card's mana value.
#[test]
fn hidetsugu_body_reflexive_reads_the_exile_across_the_play_permission() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Probe", false, HIDETSUGU_BODY)
        .id();
    let top = s
        .add_spell_to_library_top(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let mut r = s.build();
    cast(&mut r, spell);
    let out = drive(&mut r, Plan::new(top).target(vec![TargetRef::Player(P1)]));
    assert_eq!(out.target_prompts, vec![Zone::Exile]);
    assert_eq!(r.life(P1), 17);
    assert!(
        !r.state().objects[&top].casting_permissions.is_empty(),
        "the play permission still stands"
    );
}

/// The "If" connector over the same ledger: a resolution-time condition after
/// the play permission (announced with the spell, CR 601.2c) now resolves.
#[test]
fn if_exiled_this_way_after_a_play_permission_resolves() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Exile the top card of your library. You may play that card this turn. If you exiled a nonland card this way, Probe deals 2 damage to target player.",
        )
        .id();
    let top = s
        .add_spell_to_library_top(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let mut r = s.build();
    cast(&mut r, spell);
    let out = drive(&mut r, Plan::new(top).target(vec![TargetRef::Player(P1)]));
    assert_eq!(
        out.target_prompts,
        vec![Zone::Library],
        "announced with the spell"
    );
    assert_eq!(r.state().objects[&top].zone, Zone::Exile);
    assert_eq!(r.life(P1), 18);
}

const AGATHA_BODY: &str = "Exile target card from a graveyard. When a creature card is exiled this way, put a +1/+1 counter on target creature you control.";

/// Agatha's Soul Cauldron's ability body: the parent announces its own target;
/// the reflexive announces a second one after the exile.
#[test]
fn agatha_body_reflexive_targets_after_a_creature_card_is_exiled() {
    for exile_a_creature in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Probe", false, AGATHA_BODY)
            .id();
        let dead = if exile_a_creature {
            s.add_creature_to_graveyard(P1, "Dead Bear", 2, 2).id()
        } else {
            s.add_spell_to_graveyard(P1, "Old Sorcery", false).id()
        };
        // A second graveyard card, so the spell's own target is a real choice.
        s.add_land_to_graveyard(P1, "Old Land");
        let bear = s.add_creature(P0, "Bear", 2, 2).id();
        s.add_creature(P0, "Cub", 1, 1);
        let mut r = s.build();
        cast(&mut r, spell);
        let out = drive(
            &mut r,
            Plan::new(dead)
                .target(vec![TargetRef::Object(dead)])
                .target(vec![TargetRef::Object(bear)]),
        );
        assert_eq!(r.state().objects[&dead].zone, Zone::Exile, "reach: exiled");
        if exile_a_creature {
            assert_eq!(out.target_prompts, vec![Zone::Graveyard, Zone::Exile]);
            assert_eq!(counters(&r, bear), 1);
        } else {
            // CR 603.12: a noncreature card exiled is not the trigger event.
            assert_eq!(out.target_prompts, vec![Zone::Graveyard]);
            assert_eq!(counters(&r, bear), 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Player-iterating producers
// ---------------------------------------------------------------------------

/// Augusta, Order Returned (MTGJSON 5.3.0+20261015), verbatim.
const AUGUSTA: &str = "Flying, vigilance\nWhenever Augusta attacks, each player exiles a card from their graveyard. When one or more nonland cards are exiled this way, put that many +1/+1 counters on target attacking creature.";

const AUGUSTA_PLAYERS: u8 = 4;
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const AUGUSTA_SEATS: [PlayerId; 4] = [P0, P1, P2, P3];

/// A graveyard card on an Augusta board.
#[derive(Clone, Copy)]
enum Grave {
    Sorcery,
    Creature,
    Land,
}

/// One seat's graveyard: the card it exiles and, when it holds a second card,
/// the one it keeps (a seat with two cards is prompted for its choice).
#[derive(Clone, Copy)]
struct Seat {
    exiled: Option<Grave>,
    kept: Option<Grave>,
}

const EMPTY: Seat = Seat {
    exiled: None,
    kept: None,
};

const fn exiles(card: Grave) -> Seat {
    Seat {
        exiled: Some(card),
        kept: None,
    }
}

const fn chooses(exiled: Grave, kept: Grave) -> Seat {
    Seat {
        exiled: Some(exiled),
        kept: Some(kept),
    }
}

struct AugustaBoard {
    runner: GameRunner,
    augusta: ObjectId,
    ally: ObjectId,
    /// Each seat's exiled card, in seat order.
    picks_by_seat: [Option<ObjectId>; 4],
    /// Every card a prompted seat keeps.
    unpicked: Vec<ObjectId>,
}

impl AugustaBoard {
    fn picks(&self) -> Vec<ObjectId> {
        self.picks_by_seat.iter().flatten().copied().collect()
    }
}

/// Four players; P0 controls Augusta and an "Ally" 2/2, and each seat's
/// graveyard holds the cards `seats` names.
fn augusta_board(seed: u64, seats: [Seat; 4]) -> AugustaBoard {
    let mut s = GameScenario::new_n_player(AUGUSTA_PLAYERS, seed);
    s.at_phase(Phase::PreCombatMain);
    let augusta = s
        .add_creature_from_oracle(P0, "Augusta, Order Returned", 1, 3, AUGUSTA)
        .id();
    let ally = s.add_creature(P0, "Ally", 2, 2).id();
    let mut add = |player, card: Grave| match card {
        Grave::Sorcery => s.add_spell_to_graveyard(player, "Old Sorcery", false).id(),
        Grave::Creature => s.add_creature_to_graveyard(player, "Dead Bear", 2, 2).id(),
        Grave::Land => s.add_land_to_graveyard(player, "Old Land").id(),
    };
    let mut picks_by_seat = [None; 4];
    let mut unpicked = Vec::new();
    for (seat, (player, spec)) in AUGUSTA_SEATS.into_iter().zip(seats).enumerate() {
        picks_by_seat[seat] = spec.exiled.map(|card| add(player, card));
        unpicked.extend(spec.kept.map(|card| add(player, card)));
    }
    AugustaBoard {
        runner: s.build(),
        augusta,
        ally,
        picks_by_seat,
        unpicked,
    }
}

/// Augusta and the Ally attack P1, which puts Augusta's trigger on the stack.
fn augusta_attacks(board: &mut AugustaBoard) {
    board.runner.advance_to_phase(Phase::DeclareAttackers);
    board
        .runner
        .declare_attackers(&[
            (board.augusta, AttackTarget::Player(P1)),
            (board.ally, AttackTarget::Player(P1)),
        ])
        .expect("Augusta and the Ally attack");
}

/// The reach guards every Augusta row shares: the printed text parses to the
/// supported reflexive, every seat exiled its pick, the kept cards stayed, and
/// the resolution completed.
fn assert_augusta_resolved(board: &AugustaBoard) {
    let parsed = parse_oracle_text(
        AUGUSTA,
        "Augusta, Order Returned",
        &["Flying".to_string(), "Vigilance".to_string()],
        &["Creature".to_string()],
        &[],
    );
    let execute = parsed.triggers[0].execute.as_deref().expect("trigger body");
    assert!(
        execute.player_scope.is_some(),
        "reach guard: the producer iterates players"
    );
    assert_supported_zone_change_reflexive(execute);
    let state = board.runner.state();
    for pick in board.picks() {
        assert_eq!(state.objects[&pick].zone, Zone::Exile, "every pick exiled");
    }
    for kept in &board.unpicked {
        assert_eq!(
            state.objects[kept].zone,
            Zone::Graveyard,
            "every unpicked card stays in its graveyard"
        );
    }
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the resolution completed: {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "the stack is empty");
}

/// The paused-route board: P0 {Sorcery}; P1 {Bear, Land}, exiles Bear; P2
/// {Land}; P3 {Sorcery, Land}, exiles Land. Two nonland cards are exiled, by
/// two owners, and the last seat exiles a land.
const PAUSED_BOARD: [Seat; 4] = [
    exiles(Grave::Sorcery),
    chooses(Grave::Creature, Grave::Land),
    exiles(Grave::Land),
    chooses(Grave::Land, Grave::Sorcery),
];

/// CR 603.12 + CR 603.2c + CR 608.2c + CR 608.2f (rulings: every chosen card
/// is exiled at the same time; the reflexive's target is chosen as it goes on
/// the stack): "each player exiles a card from their graveyard" is one action,
/// so "one or more nonland cards are exiled this way" is one event. One
/// reflexive is created, after the last seat's exile, and "that many" is the
/// number of nonland cards exiled across every player (2), not the last seat's
/// count, the player count or the cards exiled.
#[test]
fn augusta_counts_every_players_nonland_exile_once() {
    let mut board = augusta_board(11993, PAUSED_BOARD);
    let last_pick = board.picks_by_seat[3].expect("P3 exiles a card");
    augusta_attacks(&mut board);
    let ally = board.ally;
    let plan = Plan::new(last_pick)
        .picks(board.picks())
        .target(vec![TargetRef::Object(ally)]);
    let out = drive(&mut board.runner, plan);
    assert_augusta_resolved(&board);
    assert_eq!(out.zone_choices.len(), 2, "reach: P1 and P3 were prompted");
    assert_eq!(
        out.target_prompts,
        vec![Zone::Exile],
        "one target prompt, opened after the last seat's exile"
    );
    assert_eq!(
        out.triggers_on_stack, 2,
        "the attack trigger and exactly one reflexive"
    );
    assert_eq!(
        counters(&board.runner, ally),
        2,
        "that many = the nonland cards exiled"
    );
    assert_eq!(counters(&board.runner, board.augusta), 0);
}

/// CR 608.2f: with no seat prompted the clause resolves synchronously, and
/// "that many" is still every player's nonland exiles (3), not the last
/// seat's (1).
#[test]
fn augusta_counts_nonland_exiles_without_a_pause() {
    let mut board = augusta_board(
        11994,
        [
            exiles(Grave::Sorcery),
            exiles(Grave::Creature),
            exiles(Grave::Land),
            exiles(Grave::Sorcery),
        ],
    );
    augusta_attacks(&mut board);
    let ally = board.ally;
    let plan = Plan::new(ally).target(vec![TargetRef::Object(ally)]);
    let out = drive(&mut board.runner, plan);
    assert_augusta_resolved(&board);
    assert!(
        out.zone_choices.is_empty(),
        "reach: no seat was prompted (the synchronous route)"
    );
    assert_eq!(out.target_prompts.len(), 1, "one target prompt");
    assert_eq!(
        out.triggers_on_stack, 2,
        "the attack trigger and exactly one reflexive"
    );
    assert_eq!(counters(&board.runner, ally), 3);
    assert_eq!(counters(&board.runner, board.augusta), 0);
}

/// CR 603.12: every exiled card is a land, so no nonland card was exiled this
/// way and no reflexive is created.
#[test]
fn augusta_all_land_exiles_create_no_reflexive() {
    let mut board = augusta_board(
        11995,
        [
            exiles(Grave::Land),
            chooses(Grave::Land, Grave::Sorcery),
            exiles(Grave::Land),
            exiles(Grave::Land),
        ],
    );
    augusta_attacks(&mut board);
    let ally = board.ally;
    let plan = Plan::new(ally)
        .picks(board.picks())
        .target(vec![TargetRef::Object(ally)]);
    let out = drive(&mut board.runner, plan);
    assert_augusta_resolved(&board);
    assert_eq!(out.zone_choices.len(), 1, "reach: P1's choice was answered");
    assert!(out.target_prompts.is_empty(), "no target prompt");
    assert_eq!(out.triggers_on_stack, 1, "only the attack trigger");
    assert_eq!(counters(&board.runner, ally), 0);
    assert_eq!(counters(&board.runner, board.augusta), 0);
}

/// CR 603.12 + CR 608.2c: every graveyard is empty, so nothing was exiled
/// this way and no reflexive is created.
#[test]
fn augusta_empty_graveyards_create_no_reflexive() {
    let mut board = augusta_board(11996, [EMPTY; 4]);
    augusta_attacks(&mut board);
    let ally = board.ally;
    let out = drive(
        &mut board.runner,
        Plan::new(ally).target(vec![TargetRef::Object(ally)]),
    );
    assert_augusta_resolved(&board);
    assert!(out.zone_choices.is_empty(), "nothing to choose");
    assert!(out.target_prompts.is_empty(), "no target prompt");
    assert_eq!(
        out.triggers_on_stack, 1,
        "reach: the attack trigger resolved, and nothing else"
    );
    assert_eq!(counters(&board.runner, ally), 0);
    assert_eq!(counters(&board.runner, board.augusta), 0);
}

/// CR 608.2e + CR 101.4: a save/restore taken while P1 is choosing keeps the
/// earlier seats' part of the action, so the restored game still counts both
/// nonland cards.
#[test]
fn augusta_count_survives_save_and_restore_at_a_seats_choice() {
    let mut board = augusta_board(11997, PAUSED_BOARD);
    augusta_attacks(&mut board);
    for _ in 0..20 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { .. } => break,
            WaitingFor::Priority { .. } => {
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    let WaitingFor::EffectZoneChoice { player, cards, .. } =
        board.runner.state().waiting_for.clone()
    else {
        panic!("reach: the clause pauses for a seat's choice");
    };
    assert_eq!(player, P1, "reach: paused at P1's choice");
    let p1_pick = board.picks_by_seat[1].expect("P1 exiles a card");
    assert_eq!(cards.len(), 2, "P1 chooses between its two cards");
    assert!(cards.contains(&p1_pick));
    let json = serde_json::to_string(&PersistedGameState::capture(board.runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    board.runner = GameRunner::from_state(state);
    let ally = board.ally;
    let plan = Plan::new(ally)
        .picks(board.picks())
        .target(vec![TargetRef::Object(ally)]);
    drive(&mut board.runner, plan);
    assert_augusta_resolved(&board);
    assert_eq!(counters(&board.runner, ally), 2);
}

/// CR 603.2c + CR 603.12a: the players' exiles are one simultaneous action
/// with one occurrence per card, so a single-occurrence head after a
/// player-iterating producer would trigger once per card while the creation
/// gate makes one trigger: fails closed. SYNTHETIC text: no printed card has
/// this shape; the nearest printed card is Augusta, Order Returned.
#[test]
fn single_occurrence_head_after_a_player_iteration_fails_closed() {
    let single = spell_ability(
        "Each player exiles a card from their graveyard. When a card is exiled this way, you gain 1 life.",
        "Probe",
    );
    assert!(
        matches!(single.effect.as_ref(), Effect::ChangeZone { .. })
            && single.player_scope.is_some(),
        "reach guard: the head follows a player-iterated move: {single:?}"
    );
    assert_eq!(
        unimplemented_name(&single).as_deref(),
        Some("zone_change_reflexive_occurrence"),
        "{single:?}"
    );
}

// ---------------------------------------------------------------------------
// Sacrifice heads ("that many")
// ---------------------------------------------------------------------------

/// Probe board 3, Ravenous Rotbelly (fail closed): its reflexive body iterates
/// over players ("each opponent sacrifices that many"), and a player-scoped
/// reflexive body resolves inside the creating resolution instead of waiting
/// on the stack as its own object, so the printed card is not claimed. (Its
/// "up to three Zombies" head also offers only one; listed separately.)
#[test]
fn rotbelly_player_scoped_reflexive_body_fails_closed() {
    let parsed = parse_oracle_text(
        "When this creature enters, you may sacrifice up to three Zombies. When you sacrifice one or more Zombies this way, each opponent sacrifices that many creatures of their choice.",
        "Ravenous Rotbelly",
        &[],
        &["Creature".to_string()],
        &[],
    );
    let execute = parsed.triggers[0].execute.as_deref().expect("ETB body");
    assert!(
        matches!(execute.effect.as_ref(), Effect::Sacrifice { .. }),
        "reach guard: the producer is the printed sacrifice"
    );
    assert_eq!(
        unimplemented_name(execute).as_deref(),
        Some("zone_change_reflexive_scoped_body"),
        "{execute:?}"
    );
}

/// Nyssa of Traken's attack-trigger body: "that many" bounds both the
/// reflexive's target count (chosen as it goes on the stack) and its draw.
#[test]
fn nyssa_body_that_many_bounds_targets_and_draw() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Sacrifice any number of artifacts. When you sacrifice one or more artifacts this way, tap up to that many target creatures and draw that many cards.",
        )
        .id();
    let a1 = s.add_creature(P0, "Relic One", 0, 1).as_artifact().id();
    let a2 = s.add_creature(P0, "Relic Two", 0, 1).as_artifact().id();
    let o1 = s.add_creature(P1, "Opp One", 1, 1).id();
    let o2 = s.add_creature(P1, "Opp Two", 1, 1).id();
    s.add_creature(P1, "Opp Three", 1, 1);
    s.with_library_top(P0, &["Draw One", "Draw Two", "Draw Three"]);
    let mut r = s.build();
    let hand_before = r.state().players[0].hand.len();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(a1)
            .picks(vec![a1, a2])
            .target(vec![TargetRef::Object(o1), TargetRef::Object(o2)]),
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard],
        "targets after the sacrifice"
    );
    assert!(
        out.triggers_on_stack >= 1,
        "the reflexive went on the stack"
    );
    assert!(r.state().objects[&o1].tapped && r.state().objects[&o2].tapped);
    assert_eq!(
        r.state().players[0].hand.len(),
        hand_before - 1 + 2,
        "drew that many (two); the cast spell left the hand"
    );
}

/// CR 603.12 + CR 608.2c: on the inline sub-chain route the creation gate is
/// evaluated against the parent instruction, so the reflexive's "that many"
/// must count the head against that same ability. A head that reads the
/// parent's own target ("cards with the same name as that card") matches the
/// exiled card through the parent's target; counted against the unbound
/// reflexive (which has no target) it would match nothing, so the gate would
/// pass with "that many" at zero. SYNTHETIC text: no printed card has a
/// zone-change reflexive head that reads its ability's context. The nearest
/// printed card on this inline route is Agatha's Soul Cauldron, whose "Exile
/// target card from a graveyard" producer this text reuses with a bare type
/// head; the body is Nyssa of Traken's "that many" body (Nyssa itself reaches
/// its reflexive through the paused-sacrifice continuation, not this route).
#[test]
fn inline_reflexive_counts_the_head_against_the_ability_the_gate_read() {
    const TEXT: &str = "Exile target card from a graveyard. When one or more cards with the same name as that card are exiled this way, tap up to that many target creatures and draw that many cards.";
    let def = spell_ability(TEXT, "Probe");
    assert_supported_zone_change_reflexive(&def);
    let reflexive = def
        .sub_ability
        .as_deref()
        .expect("the reflexive follows the exile");
    assert!(
        matches!(
            reflexive
                .condition
                .as_ref()
                .and_then(AbilityCondition::zone_changed_this_way_head),
            Some(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Typed(typed),
                ..
            }) if typed.properties.contains(&FilterProp::SameNameAsParentTarget)
        ),
        "reach guard: the head reads the parent's target: {reflexive:?}"
    );

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Probe", false, TEXT)
        .id();
    let dead = s.add_creature_to_graveyard(P1, "Dead Bear", 2, 2).id();
    // A second graveyard card, so the spell's own target is a real choice.
    s.add_land_to_graveyard(P1, "Old Land");
    let o1 = s.add_creature(P1, "Opp One", 1, 1).id();
    let o2 = s.add_creature(P1, "Opp Two", 1, 1).id();
    s.with_library_top(P0, &["Draw One", "Draw Two"]);
    let mut r = s.build();
    let hand_before = r.state().players[0].hand.len();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(dead)
            .target(vec![TargetRef::Object(dead)])
            .target(vec![TargetRef::Object(o1)]),
    );
    let state = r.state();
    assert_eq!(state.objects[&dead].zone, Zone::Exile, "reach: exiled");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty(),
        "the resolution completed"
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard, Zone::Exile],
        "the reflexive offers one target, after the exile"
    );
    assert!(state.objects[&o1].tapped, "tapped up to that many (one)");
    assert!(!state.objects[&o2].tapped, "no other creature is tapped");
    assert_eq!(
        state.players[0].hand.len(),
        hand_before - 1 + 1,
        "drew that many (one); the cast spell left the hand"
    );
}

/// CR 603.12 + CR 608.2c: on the inline sub-chain route, "that many" is the
/// number of moved objects that match the head, not every object the producer
/// moved. The producer exiles two cards and only the creature card matches
/// "creature cards", so "that many" is one where the producer's total is two.
/// SYNTHETIC text: no printed card has a "one or more … this way" head
/// narrower than its producer's move with a "that many" body on this route.
/// The nearest printed card is Seasoned Cryomancer ("draw two cards, then
/// discard two cards. When you discard one or more nonland cards this way, tap
/// up to that many target creatures …"), whose reflexive fails closed on its
/// unbound "each of them" (`reflexive_with_an_unbound_recipient_fails_closed`);
/// the body is Nyssa of Traken's "that many" body.
#[test]
fn inline_reflexive_counts_only_the_moved_objects_matching_the_head() {
    const TEXT: &str = "Exile all cards from target player's graveyard. When one or more creature cards are exiled this way, tap up to that many target creatures and draw that many cards.";
    let def = spell_ability(TEXT, "Probe");
    assert_supported_zone_change_reflexive(&def);
    assert!(
        def.sub_ability.as_deref().is_some_and(|reflexive| reflexive
            .condition
            .as_ref()
            .and_then(AbilityCondition::zone_changed_this_way_head)
            .is_some()),
        "reach guard: the reflexive rides the exile as its sub: {def:?}"
    );

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Probe", false, TEXT)
        .id();
    let dead = s.add_creature_to_graveyard(P1, "Dead Bear", 2, 2).id();
    let old_land = s.add_land_to_graveyard(P1, "Old Land").id();
    let o1 = s.add_creature(P1, "Opp One", 1, 1).id();
    let o2 = s.add_creature(P1, "Opp Two", 1, 1).id();
    s.with_library_top(P0, &["Draw One", "Draw Two", "Draw Three"]);
    let mut r = s.build();
    let hand_before = r.state().players[0].hand.len();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(dead)
            .target(vec![TargetRef::Player(P1)])
            .target(vec![TargetRef::Object(o1)]),
    );
    let state = r.state();
    assert_eq!(
        (state.objects[&dead].zone, state.objects[&old_land].zone),
        (Zone::Exile, Zone::Exile),
        "reach: the producer exiled both cards, one of them a creature card"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty(),
        "the resolution completed"
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard, Zone::Exile],
        "the spell's player target, then the reflexive's after the exile"
    );
    assert_eq!(
        out.target_slots.last(),
        Some(&1),
        "up to that many (one) target creatures, not the two cards exiled"
    );
    assert!(state.objects[&o1].tapped, "tapped up to that many (one)");
    assert!(!state.objects[&o2].tapped, "no other creature is tapped");
    assert_eq!(
        state.players[0].hand.len(),
        hand_before - 1 + 1,
        "drew that many (one); the cast spell left the hand"
    );
}

// ---------------------------------------------------------------------------
// Look-back reads (CR 603.10a)
// ---------------------------------------------------------------------------

/// Nyssa of Traken (MTGJSON 5.3.0+20261015), verbatim.
const NYSSA_OF_TRAKEN: &str = "You have no maximum hand size.\nSonic Booster — Whenever Nyssa of Traken attacks, sacrifice any number of artifacts. When you sacrifice one or more artifacts this way, tap up to that many target creatures and draw that many cards.\nDoctor's companion (You can have two commanders if the other is the Doctor.)";

/// Mycosynth Lattice (MTGJSON 5.3.0+20261015), verbatim.
const MYCOSYNTH_LATTICE: &str = "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.";

/// Come Back Wrong (MTGJSON 5.3.0+20261015), verbatim.
const COME_BACK_WRONG: &str = "Destroy target creature. If a creature card is put into a graveyard this way, return it to the battlefield under your control. Sacrifice it at the beginning of your next end step.";

/// Smuggler's Copter (MTGJSON 5.3.0+20261015), verbatim.
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";

struct NyssaBoard {
    runner: GameRunner,
    nyssa: ObjectId,
    /// An artifact card.
    relic: ObjectId,
    /// A creature card, an artifact only through Mycosynth Lattice.
    bear: ObjectId,
    opponents: [ObjectId; 3],
}

/// P0 controls Nyssa of Traken, Mycosynth Lattice, an artifact ("Relic One")
/// and a creature ("Bear"), with three cards in its library; P1 controls three
/// creatures.
fn nyssa_lattice_board() -> NyssaBoard {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let nyssa = s
        .add_creature_from_oracle(P0, "Nyssa of Traken", 3, 4, NYSSA_OF_TRAKEN)
        .id();
    s.add_artifact_from_oracle(P0, "Mycosynth Lattice", MYCOSYNTH_LATTICE);
    let relic = s.add_creature(P0, "Relic One", 0, 1).as_artifact().id();
    let bear = s.add_creature(P0, "Bear", 2, 2).id();
    let opponents = [
        s.add_creature(P1, "Opp One", 1, 1).id(),
        s.add_creature(P1, "Opp Two", 1, 1).id(),
        s.add_creature(P1, "Opp Three", 1, 1).id(),
    ];
    s.with_library_top(P0, &["Draw One", "Draw Two", "Draw Three"]);
    NyssaBoard {
        runner: s.build(),
        nyssa,
        relic,
        bear,
        opponents,
    }
}

/// Nyssa attacks and P0 sacrifices `picks`, then targets `targets`. Returns the
/// drive record and the number of cards drawn. Reach guards: Lattice made the
/// Bear an artifact P0 could sacrifice, it is in the graveyard, and there it is
/// no longer an artifact (so only its look-back reading answers the head).
fn nyssa_sacrifices(
    board: &mut NyssaBoard,
    picks: Vec<ObjectId>,
    targets: Vec<TargetRef>,
) -> (Drive, usize) {
    board.runner.advance_to_phase(Phase::DeclareAttackers);
    board
        .runner
        .declare_attackers(&[(board.nyssa, AttackTarget::Player(P1))])
        .expect("Nyssa attacks");
    let hand_before = board.runner.state().players[0].hand.len();
    let out = drive(
        &mut board.runner,
        Plan::new(board.bear).picks(picks).target(targets),
    );
    let state = board.runner.state();
    assert!(
        out.zone_choices
            .first()
            .is_some_and(|offered| offered.contains(&board.bear)),
        "reach: Lattice made the Bear a sacrificeable artifact: {:?}",
        out.zone_choices
    );
    assert_eq!(state.objects[&board.bear].zone, Zone::Graveyard);
    assert!(
        !state.objects[&board.bear]
            .card_types
            .core_types
            .contains(&CoreType::Artifact),
        "reach: in the graveyard the Bear is no longer an artifact"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty(),
        "the resolution completed"
    );
    let drawn = state.players[0].hand.len() - hand_before;
    (out, drawn)
}

/// CR 603.10a + CR 608.2i (rulings: the number of targets doesn't change the
/// number drawn; Lattice makes only permanents artifacts): "When you sacrifice
/// one or more artifacts this way" looks back in time, so each sacrificed
/// permanent counts as it was when sacrificed. The Relic and the Bear (an
/// artifact through Lattice) are two artifacts: tap up to two, draw two.
#[test]
fn nyssa_counts_an_artifact_as_it_was_sacrificed() {
    let mut board = nyssa_lattice_board();
    let [o1, o2, _] = board.opponents;
    let picks = vec![board.relic, board.bear];
    let (out, drawn) = nyssa_sacrifices(
        &mut board,
        picks,
        vec![TargetRef::Object(o1), TargetRef::Object(o2)],
    );
    let state = board.runner.state();
    assert_eq!(state.objects[&board.relic].zone, Zone::Graveyard);
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard],
        "one target prompt, after the sacrifice"
    );
    assert_eq!(drawn, 2, "drew that many (two)");
    assert!(state.objects[&o1].tapped && state.objects[&o2].tapped);
}

/// CR 603.10a + CR 608.2i: the Bear alone was an artifact when sacrificed (it
/// was one through Lattice), so one artifact was sacrificed this way: the
/// reflexive triggers, taps up to one creature and draws one card.
#[test]
fn nyssa_reflexive_for_an_artifact_only_through_lattice() {
    let mut board = nyssa_lattice_board();
    let [o1, o2, _] = board.opponents;
    let picks = vec![board.bear];
    let (out, drawn) = nyssa_sacrifices(&mut board, picks, vec![TargetRef::Object(o1)]);
    let state = board.runner.state();
    assert_eq!(
        state.objects[&board.relic].zone,
        Zone::Battlefield,
        "reach: only the Bear was sacrificed"
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Graveyard],
        "one target prompt, after the sacrifice"
    );
    assert_eq!(drawn, 1, "drew that many (one)");
    assert!(state.objects[&o1].tapped, "the target is tapped");
    assert!(!state.objects[&o2].tapped, "no other creature is tapped");
}

/// P0 controls Smuggler's Copter, crewed by a "Crewer", and casts Come Back
/// Wrong at the Copter (`target_copter`) or at P1's "Bear". Returns the
/// resolved runner, the Copter and the Bear.
fn come_back_wrong_at(target_copter: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let copter = s
        .add_creature(P0, "Smuggler's Copter", 3, 3)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .from_oracle_text(SMUGGLERS_COPTER)
        .id();
    let crewer = s.add_creature(P0, "Crewer", 2, 2).id();
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Come Back Wrong", false, COME_BACK_WRONG)
        .id();
    let bear = s.add_creature(P1, "Bear", 2, 2).id();
    let mut r = s.build();
    // CR 702.122a: crew 1 with the 2/2.
    r.act(GameAction::CrewVehicle {
        vehicle_id: copter,
        creature_ids: vec![],
    })
    .expect("enter crew selection");
    r.act(GameAction::CrewVehicle {
        vehicle_id: copter,
        creature_ids: vec![crewer],
    })
    .expect("pay the crew cost");
    r.advance_until_stack_empty();
    assert!(
        r.state().objects[&copter]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach: the crewed Copter is an artifact creature"
    );
    let victim = if target_copter { copter } else { bear };
    cast(&mut r, spell);
    drive(
        &mut r,
        Plan::new(victim).target(vec![TargetRef::Object(victim)]),
    );
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }) && r.state().stack.is_empty(),
        "the spell resolved"
    );
    (r, copter, bear)
}

/// CR 109.2a + CR 400.7 + CR 702.122a: "If a creature card is put into a
/// graveyard this way" names a card in the graveyard. The destroyed crewed
/// Copter is a new object there whose crew effect has ended, an Artifact —
/// Vehicle card, so it is not returned. A destroyed creature card is (the
/// return path is reachable).
#[test]
fn come_back_wrong_does_not_return_a_crewed_vehicle() {
    let (r, copter, _) = come_back_wrong_at(true);
    assert_eq!(
        r.state().objects[&copter].zone,
        Zone::Graveyard,
        "the Copter stays in the graveyard"
    );
    assert!(
        r.state().players[0].graveyard.contains(&copter),
        "in its owner's graveyard"
    );

    let (r, _, bear) = come_back_wrong_at(false);
    assert_eq!(
        r.state().objects[&bear].zone,
        Zone::Battlefield,
        "a destroyed creature card returns"
    );
    assert_eq!(
        r.state().objects[&bear].controller,
        P0,
        "under your control"
    );
}

// ---------------------------------------------------------------------------
// Battlefield-entry heads
// ---------------------------------------------------------------------------

/// Adaptive Armorer / Masterpiece Vault shape ("When an Equipment enters this
/// way, attach it to target creature you control"), from a production
/// put-onto-battlefield producer: the moved Equipment is the attachment, the
/// host is the reflexive's own target chosen after the entry.
#[test]
fn entered_equipment_attaches_to_the_reflexive_target() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Put an Equipment card from your hand onto the battlefield. When an Equipment enters this way, attach it to target creature you control.",
        )
        .id();
    let equipment = s
        .add_artifact_to_hand_from_oracle(P0, "Hand Equipment", "Equip {2}")
        .with_subtypes(vec!["Equipment"])
        .id();
    // A second Equipment in hand, so the put-onto-the-battlefield instruction
    // pauses for its choice and the reflexive is created on the resumed path.
    let other_equipment = s
        .add_artifact_to_hand_from_oracle(P0, "Other Hand Equipment", "Equip {2}")
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Bear", 2, 2).id();
    s.add_creature(P0, "Cub", 1, 1);
    let mut r = s.build();
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(equipment)
            .picks(vec![equipment])
            .target(vec![TargetRef::Object(bear)]),
    );
    assert_eq!(
        out.zone_choices.len(),
        1,
        "reach: the producer paused for its choice"
    );
    assert_eq!(
        r.state().objects[&other_equipment].zone,
        Zone::Hand,
        "only the chosen Equipment moved"
    );
    assert_eq!(
        out.target_prompts,
        vec![Zone::Battlefield],
        "host chosen after entry"
    );
    assert_eq!(
        r.state().objects[&equipment].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(bear))
    );
}

/// Probe boards 1 and 2 (fail closed): Adaptive Armorer and Masterpiece Vault
/// put the drafted card onto the battlefield through the spellbook-draft
/// resume, which does not publish the zone-change ledger the gate reads, so
/// the reflexive could never be created; both printed cards are not claimed.
/// (Masterpiece Vault's "up to one target" host is moot behind that.)
#[test]
fn spellbook_draft_entry_reflexives_fail_closed() {
    for (name, text, types) in [
        (
            "Adaptive Armorer",
            "Vigilance\nWhen this creature enters, draft a card from Adaptive Armorer's spellbook and put it onto the battlefield. When an Equipment enters this way, attach it to target creature you control.",
            "Creature",
        ),
        (
            "Masterpiece Vault",
            "When this artifact is put into a graveyard from the battlefield, draft a card from Masterpiece Vault's spellbook and put it onto the battlefield. When an Equipment enters this way, attach it to up to one target creature you control.\n{5}: Sacrifice this artifact.",
            "Artifact",
        ),
    ] {
        let parsed = parse_oracle_text(text, name, &[], &[types.to_string()], &[]);
        let execute = parsed
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .expect("trigger body");
        assert!(
            matches!(execute.effect.as_ref(), Effect::DraftFromSpellbook { .. }),
            "reach guard: {name}'s producer is the spellbook draft"
        );
        assert_eq!(
            unimplemented_name(execute).as_deref(),
            Some("zone_change_reflexive_event_source"),
            "{name}: {execute:?}"
        );
    }
}

/// CR 603.12a: a move whose target is handed over by an earlier instruction
/// (an inherited parent target, "them") carries no cardinality the parser can
/// prove: "Tap two target creatures. Exile them." moves both creatures, and
/// "Tap target creature. Reveal the top two cards of your library. Exile them."
/// moves both revealed cards. A single-occurrence head after such a move would
/// trigger once per object while the creation gate makes one trigger, so it
/// fails closed, conservatively including the singular "return it" form. The
/// aggregate head stays supported and triggers once.
#[test]
fn single_occurrence_head_after_an_inherited_target_move_fails_closed() {
    for (text, earlier) in [
        (
            "Tap two target creatures. Exile them. When you exile a creature this way, you gain 1 life.",
            "the two-target tap",
        ),
        (
            "Tap target creature. Reveal the top two cards of your library. Exile them. When you exile a card this way, you gain 1 life.",
            "the reveal of two cards",
        ),
        (
            "Exile target creature, then return it to the battlefield under its owner's control. When a creature enters this way, you gain 1 life.",
            "the single-target exile",
        ),
    ] {
        let single = spell_ability(text, "Probe");
        let mut node = Some(&single);
        let mut producer = None;
        while let Some(current) = node {
            if matches!(current.effect.as_ref(), Effect::Unimplemented { .. }) {
                break;
            }
            producer = Some(current);
            node = current.sub_ability.as_deref();
        }
        let producer = producer.expect("a producer before the head");
        assert!(
            matches!(producer.effect.as_ref(), Effect::ChangeZone { .. }),
            "reach guard: the head follows a move of what {earlier} handed over: {single:?}"
        );
        assert_eq!(
            unimplemented_name(&single).as_deref(),
            Some("zone_change_reflexive_occurrence"),
            "{single:?}"
        );
    }
    let reveal = spell_ability(
        "Tap target creature. Reveal the top two cards of your library. Exile them. When you exile a card this way, you gain 1 life.",
        "Probe",
    );
    assert!(
        matches!(
            reveal.sub_ability.as_deref().map(|sub| sub.effect.as_ref()),
            Some(Effect::RevealTop { .. } | Effect::Dig { .. })
        ),
        "reach guard: the reveal-two instruction: {reveal:?}"
    );

    let aggregate = "Tap two target creatures. Exile them. When you exile one or more creatures this way, you gain 1 life.";
    assert_supported_zone_change_reflexive(&spell_ability(aggregate, "Probe"));
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Probe", false, aggregate)
        .id();
    let first = s.add_creature(P1, "First", 2, 2).id();
    let second = s.add_creature(P1, "Second", 2, 2).id();
    let mut r = s.build();
    let life = r.life(P0);
    cast(&mut r, spell);
    let out = drive(
        &mut r,
        Plan::new(first).target(vec![TargetRef::Object(first), TargetRef::Object(second)]),
    );
    assert_eq!(r.state().objects[&first].zone, Zone::Exile, "reach: exiled");
    assert_eq!(
        r.state().objects[&second].zone,
        Zone::Exile,
        "reach: exiled"
    );
    assert_eq!(out.triggers_on_stack, 1, "one reflexive on the stack");
    assert_eq!(r.life(P0), life + 1, "the aggregate head triggers once");

    let revealed = "Tap target creature. Reveal the top two cards of your library. Exile them. When you exile one or more cards this way, you gain 1 life.";
    assert_supported_zone_change_reflexive(&spell_ability(revealed, "Probe"));
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Probe", false, revealed)
        .id();
    let top_one = s.add_card_to_library_top(P0, "Top One");
    let top_two = s.add_card_to_library_top(P0, "Top Two");
    let opp = s.add_creature(P1, "Opp Creature", 2, 2).id();
    let mut r = s.build();
    let life = r.life(P0);
    cast(&mut r, spell);
    let out = drive(&mut r, Plan::new(opp).target(vec![TargetRef::Object(opp)]));
    assert!(r.state().objects[&opp].tapped, "reach: the tap resolved");
    assert_eq!(
        r.state().objects[&top_one].zone,
        Zone::Exile,
        "both revealed cards exiled"
    );
    assert_eq!(
        r.state().objects[&top_two].zone,
        Zone::Exile,
        "both revealed cards exiled"
    );
    assert_eq!(out.triggers_on_stack, 1, "one reflexive on the stack");
    assert_eq!(r.life(P0), life + 1, "the aggregate head triggers once");
}

/// Probe board 4 (CR 603.12a): "When you exile a card this way" counts one
/// occurrence, so after an instruction that exiles two cards it would trigger
/// twice, while the creation gate makes one trigger: fails closed. The
/// aggregate head ("one or more cards") is one event and triggers once.
#[test]
fn single_occurrence_head_after_a_multi_card_producer_fails_closed() {
    let single = spell_ability(
        "Exile the top two cards of your library. When you exile a card this way, you gain 1 life.",
        "Probe",
    );
    assert!(
        matches!(single.effect.as_ref(), Effect::ExileTop { .. }),
        "reach guard: the two-card exile"
    );
    assert_eq!(
        unimplemented_name(&single).as_deref(),
        Some("zone_change_reflexive_occurrence"),
        "{single:?}"
    );

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe",
            false,
            "Exile the top two cards of your library. When you exile one or more cards this way, you gain 1 life.",
        )
        .id();
    let first = s.add_card_to_library_top(P0, "First");
    s.add_card_to_library_top(P0, "Second");
    let mut r = s.build();
    let life = r.life(P0);
    cast(&mut r, spell);
    let out = drive(&mut r, Plan::new(first));
    assert_eq!(r.state().objects[&first].zone, Zone::Exile, "reach: exiled");
    assert_eq!(out.triggers_on_stack, 1, "one reflexive on the stack");
    assert_eq!(r.life(P0), life + 1, "the aggregate head triggers once");
}

/// CR 603.12: the reflexive survives a save/restore taken while its PRODUCER
/// is paused on the discard choice; after the restore the choice is answered
/// and the reflexive is created and targets as usual.
#[test]
fn reflexive_survives_save_and_restore_at_the_producers_discard_choice() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Glacial Dragonhunt", false, GLACIAL_DRAGONHUNT)
        .id();
    let three = s
        .add_spell_to_hand(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    s.add_spell_to_hand(P0, "Two Drop", false)
        .with_mana_cost(ManaCost::generic(2));
    s.add_card_to_library_top(P0, "Library Card");
    let opp = s.add_creature(P1, "Opp Giant", 4, 4).id();
    s.add_creature(P1, "Opp Cub", 1, 1);
    let mut r = s.build();
    cast(&mut r, spell);
    for _ in 0..8 {
        match r.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { .. } => break,
            WaitingFor::OptionalEffectChoice { .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional discard");
            }
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "reach: the producer is paused on its choice"
    );
    let json = serde_json::to_string(&PersistedGameState::capture(r.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    let mut restored = GameRunner::from_state(state);
    let out = drive(
        &mut restored,
        Plan::new(three)
            .picks(vec![three])
            .target(vec![TargetRef::Object(opp)]),
    );
    assert_eq!(out.target_prompts, vec![Zone::Graveyard]);
    assert_eq!(
        restored.state().objects[&opp].damage_marked(Reader::Outside),
        3
    );
}

/// CR 603.12 + CR 603.3d (fail closed): printed class members the reflexive
/// stack object cannot carry — Hans Eriksson (its event is put onto the
/// battlefield by a branch of the reveal, and "it fights" was left as the
/// parent's target), Three Dog ("a copy of that Aura" has no copy source), and
/// Saruman of Many Colors (its Mill producer is not on the `publishes_event`
/// allowlist).
#[test]
fn reflexive_with_an_object_the_stack_cannot_carry_fails_closed() {
    /// Every node of the body, through both branches.
    fn nodes(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        let mut out = vec![def];
        for child in [def.sub_ability.as_deref(), def.else_ability.as_deref()]
            .into_iter()
            .flatten()
        {
            out.extend(nodes(child));
        }
        out
    }
    fn enters_battlefield(e: &Effect) -> bool {
        matches!(
            e,
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            }
        )
    }
    fn sacrifices(e: &Effect) -> bool {
        matches!(e, Effect::Sacrifice { .. })
    }
    fn mills(e: &Effect) -> bool {
        matches!(e, Effect::Mill { .. })
    }
    /// (card name, expected gap, printed text, producer shape)
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        fn(&Effect) -> bool,
    );
    let cases: [Case; 3] = [
        (
            "Hans Eriksson",
            "zone_change_reflexive_event_source",
            "Whenever Hans Eriksson attacks, reveal the top card of your library. If it's a creature card, put it onto the battlefield tapped and attacking defending player or a planeswalker they control. Otherwise, put that card into your hand. When you put a creature card onto the battlefield this way, it fights Hans Eriksson.",
            enters_battlefield,
        ),
        (
            "Three Dog, Galaxy News DJ",
            "zone_change_reflexive_unbound_referent",
            "Whenever you attack, you may pay {2} and sacrifice an Aura attached to Three Dog. When you sacrifice an Aura this way, for each other attacking creature you control, create a token that's a copy of that Aura attached to that creature.",
            sacrifices,
        ),
        (
            "Saruman of Many Colors",
            "zone_change_reflexive_event_source",
            "Whenever you cast your second spell each turn, each opponent mills two cards. When one or more cards are milled this way, exile target enchantment, instant, or sorcery card with equal or lesser mana value than that spell from an opponent's graveyard. Copy the exiled card. You may cast the copy without paying its mana cost.",
            mills,
        ),
    ];
    for (name, expected_gap, text, producer) in cases {
        let parsed = parse_oracle_text(text, name, &[], &["Creature".to_string()], &[]);
        let body = parsed
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .expect("trigger body");
        let all = nodes(body);
        assert!(
            all.iter().any(|node| producer(node.effect.as_ref())),
            "{name}: reach guard, the producer is in the trigger body: {body:?}"
        );
        assert!(
            all.iter().any(|node| matches!(
                node.effect.as_ref(),
                Effect::Unimplemented { name: gap, description: Some(head) }
                    if gap == expected_gap && head.contains("this way")
            )),
            "{name}: the head clause fails closed as {expected_gap}: {body:?}"
        );
        assert!(
            all.iter().all(|node| !node
                .condition
                .as_ref()
                .is_some_and(|condition| condition.has_when_you_do_marker())),
            "{name}: no reflexive gate is claimed: {body:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Fail-closed shapes
// ---------------------------------------------------------------------------

/// CR 608.2c: the gate reads the zone change the instruction just before it
/// published. A different instruction in between ("then draw", "then seek"),
/// a cost-shaped discard under a sacrifice, or a delayed sacrifice leaves the
/// gate reading the wrong cards, so the reflexive is not claimed.
#[test]
fn reflexive_whose_event_is_not_the_preceding_instruction_fails_closed() {
    for (name, text) in [
        (
            "Fiery Encore",
            "Discard a card, then draw a card. When you discard a nonland card this way, Fiery Encore deals damage equal to that card's mana value to target creature or planeswalker.",
        ),
        (
            "Flamethrower Sonata",
            "Discard a card, then draw a card. When you discard an instant or sorcery card this way, Flamethrower Sonata deals damage equal to that card's mana value to target creature or planeswalker you don't control.",
        ),
        (
            "Summon: Kujata",
            "Discard a card, then draw two cards. When you discard a card this way, this creature deals damage equal to that card's mana value to each opponent.",
        ),
    ] {
        let def = spell_ability(text, name);
        assert_eq!(
            unimplemented_name(&def).as_deref(),
            Some("zone_change_reflexive_event_source"),
            "{name}: {def:?}"
        );
    }
    for (name, text, types) in [
        (
            "Chomping Mastasaur",
            "Whenever this creature enters or attacks, discard a card, then seek a nonland card. When you discard a card this way, this creature deals damage equal to the discarded card's mana value to any target.",
            "Creature",
        ),
        (
            "Argentum Masticore",
            "At the beginning of your upkeep, sacrifice this creature unless you discard a card. When you discard a card this way, destroy target nonland permanent an opponent controls with mana value less than or equal to the mana value of the discarded card.",
            "Creature",
        ),
        (
            "Goblin Crash Pilot",
            "Whenever this creature crews a Vehicle, that Vehicle gains haste until end of turn. At the beginning of the next end step, sacrifice that Vehicle. When you sacrifice a creature this way, it deals damage equal to its power to any target.",
            "Creature",
        ),
    ] {
        let parsed = parse_oracle_text(text, name, &[], &[types.to_string()], &[]);
        let execute = parsed.triggers[0].execute.as_deref().expect("trigger body");
        assert_eq!(
            unimplemented_name(execute).as_deref(),
            Some("zone_change_reflexive_event_source"),
            "{name}: {execute:?}"
        );
    }
}

/// CR 603.3d: a reflexive created by a zone change has no announced parent
/// target, so a body whose recipient was rebound to the parent's target can
/// never choose one. Not claimed.
#[test]
fn reflexive_with_an_unbound_recipient_fails_closed() {
    let parsed = parse_oracle_text(
        "When this creature enters, draw two cards, then discard two cards. When you discard one or more nonland cards this way, tap up to that many target creatures and put a stun counter on each of them.",
        "Seasoned Cryomancer",
        &[],
        &["Creature".to_string()],
        &[],
    );
    let execute = parsed.triggers[0].execute.as_deref().expect("ETB body");
    assert!(
        matches!(execute.effect.as_ref(), Effect::Draw { .. }),
        "reach guard: the printed ETB body"
    );
    assert_eq!(
        unimplemented_name(execute).as_deref(),
        Some("zone_change_reflexive_unbound_referent")
    );
}

/// CR 603.12 + CR 603.4: a zone-change intervening "if" on a reflexive would
/// share the root with a zone-change trigger event; the role is not
/// representable, so it fails closed instead of being settled as the event.
#[test]
fn zone_change_intervening_if_on_a_reflexive_fails_closed() {
    let def = spell_ability(
        "Exile target card from a graveyard. When you do, if a creature card was exiled this way, you gain 3 life.",
        "Probe",
    );
    assert_eq!(
        unimplemented_name(&def).as_deref(),
        Some("when_you_do_guard"),
        "{def:?}"
    );
}
