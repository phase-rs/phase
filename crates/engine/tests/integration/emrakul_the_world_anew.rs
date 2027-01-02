//! Emrakul, the World Anew: the madness cost printed as a count, the cast trigger's "target
//! player" and the leaves-the-battlefield sacrifice, driven through `apply()`; and the
//! spell-scoped protection of Emrakul, the World Anew, Emrakul, the Aeons Torn and Devoted
//! Caretaker; and Emrakul, the World Anew's protection from permanents that were cast this turn.

use std::collections::HashMap;

use engine::game::casting::legal_target_slots_for_castable_spell;
use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::{
    all_preventing_protection_qualities, protection_source, ProtectionSourceRef,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    AlternativeCastKeyword, CastOfferKind, CastPaymentMode, CastingVariant, GameState,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// Verbatim Oracle text; the committed card fixture lacks both cards.
const EMRAKUL: &str = "When you cast this spell, gain control of all creatures target player controls.\nFlying, protection from spells and from permanents that were cast this turn\nWhen Emrakul leaves the battlefield, sacrifice all creatures you control.\nMadness\u{2014}Pay six {C}.";
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1.";

const PRIORITY: WaitingFor = WaitingFor::Priority { player: P0 };

fn add_emrakul_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id()
}

fn add(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    let db = shared_card_db().expect("the committed fixture holds this card");
    scenario.add_real_card(player, name, Zone::Battlefield, db)
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn madness_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Colorless; 6],
        generic: 0,
    }
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn controller_of(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

fn resolve_stack(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "stuck at {:?}",
        runner.state().waiting_for
    );
}

/// The cast trigger must be asking P0 for its "target player"; choose `player`.
#[track_caller]
fn choose_cast_trigger_target(runner: &mut GameRunner, player: PlayerId) {
    let WaitingFor::TriggerTargetSelection {
        player: chooser,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the cast trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, P0);
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[selection.current_slot].legal_targets;
    assert_eq!(legal.len(), 2, "{legal:?}");
    assert!(legal.contains(&TargetRef::Player(P0)), "{legal:?}");
    assert!(legal.contains(&TargetRef::Player(P1)), "{legal:?}");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("a player is a legal target");
}

/// P0 hard casts Emrakul with one Grizzly Bears of their own; P1 has two.
fn hard_cast() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add(&mut scenario, P0, "Grizzly Bears");
    let theirs = [
        add(&mut scenario, P1, "Grizzly Bears"),
        add(&mut scenario, P1, "Grizzly Bears"),
    ];
    let emrakul = add_emrakul_to_hand(&mut scenario);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 12));
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&emrakul].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: emrakul,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Emrakul");
    (runner, emrakul, theirs)
}

/// CR 115.1d + CR 603.3d: the chosen player is the one who loses their creatures.
#[test]
fn cast_trigger_takes_the_chosen_players_creatures() {
    let (mut runner, emrakul, theirs) = hard_cast();
    choose_cast_trigger_target(&mut runner, P1);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P0);
    }

    // The control change has no duration: it outlasts P0's turn.
    runner.advance_to_upkeep();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[])
        .expect("attacking is optional");
    runner.advance_to_upkeep();
    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.phase, state.active_player),
        (3, Phase::Upkeep, P1)
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P0);
    }
}

#[test]
fn cast_trigger_choosing_yourself_leaves_opponents_creatures() {
    let (mut runner, emrakul, theirs) = hard_cast();
    choose_cast_trigger_target(&mut runner, P0);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P1);
    }
}

/// Guard: the leaves-the-battlefield trigger sacrifices its controller's creatures only.
#[test]
fn leaves_battlefield_trigger_sacrifices_your_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = scenario
        .add_creature(P0, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id();
    let mut yours: Vec<ObjectId> = (0..3)
        .map(|_| add(&mut scenario, P0, "Grizzly Bears"))
        .collect();
    let theirs = add(&mut scenario, P1, "Grizzly Bears");
    let seer = scenario
        .add_creature_from_oracle(P0, "Viscera Seer", 1, 1, VISCERA_SEER)
        .id();
    yours.push(seer);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Viscera Seer");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![emrakul],
        })
        .expect("sacrifice Emrakul");
    resolve_stack(&mut runner);

    assert_eq!(runner.state().waiting_for, PRIORITY);
    assert_eq!(zone_of(&runner, emrakul), Zone::Graveyard);
    for creature in yours {
        assert_eq!(zone_of(&runner, creature), Zone::Graveyard);
    }
    assert_eq!(zone_of(&runner, theirs), Zone::Battlefield);
}

/// P0 discards Emrakul to Merfolk Looter with `pool` floating, up to the madness offer.
fn madness_offer(pool: Vec<ManaUnit>) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let looter = add(&mut scenario, P0, "Merfolk Looter");
    let theirs = add(&mut scenario, P1, "Grizzly Bears");
    let emrakul = add_emrakul_to_hand(&mut scenario);
    scenario.with_library_top(P0, &["Grizzly Bears"]);
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: looter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Merfolk Looter");
    for _ in 0..20 {
        let action = match &runner.state().waiting_for {
            WaitingFor::CastOffer { .. } => break,
            WaitingFor::Priority { .. } if zone_of(&runner, emrakul) == Zone::Graveyard => {
                panic!("Emrakul went to the graveyard with no madness offer")
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DiscardChoice { .. } => GameAction::SelectCards {
                cards: vec![emrakul],
            },
            prompt => panic!("no offer, but {prompt:?}"),
        };
        runner.act(action).expect("advance to the offer");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Madness {
                object_id: emrakul,
                cost: madness_cost(),
            },
        }
    );
    assert_eq!(zone_of(&runner, emrakul), Zone::Exile);
    (runner, emrakul, theirs)
}

fn cast_as_madness(runner: &GameRunner, emrakul: ObjectId) -> GameAction {
    GameAction::CastSpellAsMadness {
        object_id: emrakul,
        card_id: runner.state().objects[&emrakul].card_id,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// CR 702.35a + CR 107.4c: six colorless mana pays the madness cost, and the cast trigger
/// still fires.
#[test]
fn madness_cast_for_six_colorless() {
    let (mut runner, emrakul, theirs) = madness_offer(mana(ManaType::Colorless, 6));
    let madness_keywords = runner.state().objects[&emrakul]
        .keywords
        .iter()
        .filter(|keyword| matches!(keyword, Keyword::Madness(_)))
        .count();
    assert_eq!(madness_keywords, 1);

    let cast = cast_as_madness(&runner, emrakul);
    runner.act(cast).expect("six {C} pays the madness cost");
    choose_cast_trigger_target(&mut runner, P1);
    resolve_stack(&mut runner);

    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    assert_eq!(controller_of(&runner, theirs), P0);
}

/// CR 107.4c: {C} can be paid only with colorless mana.
#[test]
fn madness_cost_needs_six_colorless() {
    let mut five_and_green = mana(ManaType::Colorless, 5);
    five_and_green.extend(mana(ManaType::Green, 1));
    for pool in [mana(ManaType::Green, 6), five_and_green] {
        let (mut runner, emrakul, _) = madness_offer(pool);
        let offer = runner.state().waiting_for.clone();
        let cast = cast_as_madness(&runner, emrakul);
        let refused = runner.act(cast);
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(runner.state().waiting_for, offer);
        assert_eq!(zone_of(&runner, emrakul), Zone::Exile);
        assert_eq!(runner.state().players[0].mana_pool.total(), 6);
    }
}

#[test]
fn madness_decline_puts_emrakul_in_graveyard() {
    let (mut runner, emrakul, _) = madness_offer(mana(ManaType::Colorless, 6));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the madness cast");
    assert_eq!(runner.state().waiting_for, PRIORITY);
    assert_eq!(zone_of(&runner, emrakul), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].mana_pool.total(), 6);
}

// ---------------------------------------------------------------------------
// Spell-scoped protection (CR 702.16a + CR 112.1): "protection from spells" and its
// printed narrowings, on targeting, damage and the cast offers.
// ---------------------------------------------------------------------------

// Verbatim Oracle text; the committed card fixture lacks these cards or stores an older
// parse of them.
const AEONS_TORN: &str = "This spell can't be countered.\nWhen you cast this spell, take an extra turn after this one.\nFlying, protection from spells that are one or more colors, annihilator 6\nWhen Emrakul is put into a graveyard from anywhere, its owner shuffles their graveyard into their library.";
const ULAMOG: &str = "When you cast this spell, exile two target permanents.\nIndestructible\nWhenever Ulamog attacks, defending player exiles the top twenty cards of their library.";
const CARETAKER: &str = "{W}, {T}: Target permanent you control gains protection from instant spells and from sorcery spells until end of turn.";
const BURY_IN_BOOKS: &str = "This spell costs {2} less to cast if it targets an attacking creature.\nPut target creature into its owner's library second from the top.";

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the committed fixture holds this card");
    scenario.add_real_card(player, name, zone, db)
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn world_anew(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .id()
}

fn aeons_torn(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Emrakul, the Aeons Torn", 15, 15)
        .from_oracle_text_with_keywords(&["Annihilator", "Flying", "Protection"], AEONS_TORN)
        .as_legendary()
        .id()
}

fn caretaker(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Devoted Caretaker", 1, 2)
        .with_color(vec![ManaColor::White])
        .from_oracle_text(CARETAKER)
        .id()
}

fn pool(units: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    units
        .iter()
        .flat_map(|&(kind, count)| mana(kind, count))
        .collect()
}

fn add_mana(runner: &mut GameRunner, units: &[(ManaType, usize)]) {
    for unit in pool(units) {
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

#[track_caller]
fn start_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("start the cast");
}

#[track_caller]
fn activate(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the ability");
}

/// The legal targets of the single-slot target prompt the engine is asking.
#[track_caller]
fn prompt_targets(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    target_slots[selection.current_slot].legal_targets.clone()
}

#[track_caller]
fn choose(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("a listed target is legal");
}

#[track_caller]
fn assert_lists(legal: &[TargetRef], listed: &[ObjectId], unlisted: ObjectId) {
    for id in listed {
        assert!(legal.contains(&TargetRef::Object(*id)), "{legal:?}");
    }
    assert!(!legal.contains(&TargetRef::Object(unlisted)), "{legal:?}");
}

fn damage_on(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

fn can_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    engine::game::casting::can_cast_object_now(runner.state(), P0, spell)
}

/// The cast went through as an ordinary cast of the printed card.
#[track_caller]
fn assert_cast_normally(runner: &GameRunner, spell: ObjectId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell
            && matches!(
                entry.kind,
                StackEntryKind::Spell {
                    casting_variant: CastingVariant::Normal,
                    ..
                }
            )),
        "{:?}",
        runner.state().stack
    );
}

#[track_caller]
fn assert_alternative_offer(runner: &GameRunner, expected: AlternativeCastKeyword) {
    let WaitingFor::AlternativeCastChoice { keyword, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the {expected:?} offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*keyword, expected);
}

// 1
#[test]
fn murder_cannot_target_protection_from_spells() {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P1);
    let bears = [
        card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
        card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
    ];
    let murder = card(&mut scenario, P0, "Murder", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    let mut runner = scenario.build();

    start_cast(&mut runner, murder);
    assert_lists(&prompt_targets(&runner), &bears, emrakul);
    choose(&mut runner, TargetRef::Object(bears[0]));
    assert_eq!(runner.state().waiting_for, PRIORITY);
}

// 2
#[test]
fn murder_with_only_a_protected_creature_is_not_castable() {
    for with_bears in [false, true] {
        let mut scenario = main_phase();
        world_anew(&mut scenario, P1);
        if with_bears {
            card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
        }
        let murder = card(&mut scenario, P0, "Murder", Zone::Hand);
        scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
        let runner = scenario.build();
        assert_eq!(can_cast(&runner, murder), with_bears);
    }
}

// 3
#[test]
fn pyroclasm_damage_from_a_spell_is_prevented() {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P1);
    let spider = card(&mut scenario, P1, "Giant Spider", Zone::Battlefield);
    let pyroclasm = card(&mut scenario, P0, "Pyroclasm", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 2));
    let mut runner = scenario.build();

    start_cast(&mut runner, pyroclasm);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, pyroclasm), Zone::Graveyard);
    assert_eq!(damage_on(&runner, emrakul), 0);
    assert_eq!(damage_on(&runner, spider), 2);
    assert_eq!(zone_of(&runner, spider), Zone::Battlefield);
}

// 4: CR 702.16b — the source of a cast trigger is the spell.
#[test]
fn a_spells_cast_trigger_cannot_target_protection_from_spells() {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P1);
    let bears: Vec<ObjectId> = (0..3)
        .map(|_| card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield))
        .collect();
    let ulamog = scenario
        .add_creature_to_hand(P0, "Ulamog, the Ceaseless Hunger", 10, 10)
        .from_oracle_text_with_keywords(&["Indestructible"], ULAMOG)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    start_cast(&mut runner, ulamog);
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected the cast trigger's targets, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 2);
    for slot in target_slots {
        assert!(
            !slot.legal_targets.contains(&TargetRef::Object(emrakul)),
            "{:?}",
            slot.legal_targets
        );
    }
    assert_lists(&target_slots[0].legal_targets, &bears, emrakul);
    choose(&mut runner, TargetRef::Object(bears[0]));
    choose(&mut runner, TargetRef::Object(bears[1]));
    assert_eq!(runner.state().waiting_for, PRIORITY);
}

fn drive_to_retarget_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::CopyRetarget { .. } => return,
            ref other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("no retarget prompt opened");
}

// 5: CR 707.10 — a copy of a spell is a spell.
#[test]
fn a_spell_copy_cannot_be_retargeted_onto_protection_from_spells() {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P1);
    let spider = card(&mut scenario, P1, "Giant Spider", Zone::Battlefield);
    let shock = card(&mut scenario, P0, "Shock", Zone::Hand);
    let twincast = card(&mut scenario, P0, "Twincast", Zone::Hand);
    scenario.with_mana_pool(P0, pool(&[(ManaType::Red, 1), (ManaType::Blue, 2)]));
    let mut runner = scenario.build();

    start_cast(&mut runner, shock);
    choose(&mut runner, TargetRef::Player(P1));
    assert_eq!(runner.state().waiting_for, PRIORITY);
    start_cast(&mut runner, twincast);
    drive_to_retarget_prompt(&mut runner);
    let WaitingFor::CopyRetarget {
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    else {
        unreachable!()
    };
    assert_lists(
        &target_slots[*current_slot].legal_alternatives,
        &[spider],
        emrakul,
    );
}

// 6: guard — an ability of a permanent is not a spell.
#[test]
fn a_permanents_ability_can_target_protection_from_spells() {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P1);
    let pyromancer = card(&mut scenario, P0, "Prodigal Pyromancer", Zone::Battlefield);
    let mut runner = scenario.build();

    activate(&mut runner, pyromancer);
    choose(&mut runner, TargetRef::Object(emrakul));
    resolve_stack(&mut runner);
    assert_eq!(damage_on(&runner, emrakul), 1);
}

/// P1's Emrakul, the Aeons Torn and two Bears against `spell` in P0's hand.
fn against_aeons(
    spell: &str,
    mana_pool: Vec<ManaUnit>,
) -> (GameRunner, ObjectId, [ObjectId; 2], ObjectId) {
    let mut scenario = main_phase();
    let aeons = aeons_torn(&mut scenario, P1);
    let bears = [
        card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
        card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
    ];
    let spell = card(&mut scenario, P0, spell, Zone::Hand);
    scenario.with_mana_pool(P0, mana_pool);
    (scenario.build(), aeons, bears, spell)
}

// 7a
#[test]
fn a_colored_murder_cannot_target_aeons_torn() {
    let (mut runner, aeons, bears, murder) = against_aeons("Murder", mana(ManaType::Black, 3));
    start_cast(&mut runner, murder);
    assert_lists(&prompt_targets(&runner), &bears, aeons);
}

// 7b
#[test]
fn a_colored_shock_cannot_target_aeons_torn() {
    let (mut runner, aeons, bears, shock) = against_aeons("Shock", mana(ManaType::Red, 1));
    start_cast(&mut runner, shock);
    assert_lists(&prompt_targets(&runner), &bears, aeons);
}

// 7c: guard — a colorless spell is not one of the quality.
#[test]
fn colorless_ghostfire_damages_aeons_torn() {
    let (mut runner, aeons, _, ghostfire) = against_aeons("Ghostfire", mana(ManaType::Red, 3));
    start_cast(&mut runner, ghostfire);
    choose(&mut runner, TargetRef::Object(aeons));
    resolve_stack(&mut runner);
    assert_eq!(damage_on(&runner, aeons), 3);
}

// 7d
#[test]
fn colored_pyroclasm_damage_to_aeons_torn_is_prevented() {
    let (mut runner, aeons, bears, pyroclasm) = against_aeons("Pyroclasm", mana(ManaType::Red, 2));
    start_cast(&mut runner, pyroclasm);
    resolve_stack(&mut runner);
    for bear in bears {
        assert_eq!(zone_of(&runner, bear), Zone::Graveyard);
    }
    assert_eq!(damage_on(&runner, aeons), 0);
}

// 8: guard — a colored permanent is not a spell.
#[test]
fn a_colored_permanent_blocks_and_targets_aeons_torn() {
    let mut scenario = main_phase();
    let aeons = aeons_torn(&mut scenario, P0);
    let pyromancer = card(&mut scenario, P0, "Prodigal Pyromancer", Zone::Battlefield);
    let spider = card(&mut scenario, P1, "Giant Spider", Zone::Battlefield);
    let forests: Vec<ObjectId> = (0..6)
        .map(|_| card(&mut scenario, P1, "Forest", Zone::Battlefield))
        .collect();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(aeons, AttackTarget::Player(P1))])
        .expect("attack with Emrakul");
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: forests })
        .expect("sacrifice six Forests");
    assert_eq!(runner.state().waiting_for, PRIORITY);
    activate(&mut runner, pyromancer);
    choose(&mut runner, TargetRef::Object(aeons));
    resolve_stack(&mut runner);
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .declare_blockers(&[(spider, aeons)])
        .expect("a green creature may block it");
    assert_eq!(damage_on(&runner, aeons), 1);
}

// 9: CR 702.16g — "from instant spells and from sorcery spells" is two abilities.
#[test]
fn caretaker_stops_instant_and_sorcery_spells_only() {
    let mut scenario = main_phase();
    let caretaker = caretaker(&mut scenario);
    let pyromancer = card(&mut scenario, P0, "Prodigal Pyromancer", Zone::Battlefield);
    let protected = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let other = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let shock = card(&mut scenario, P0, "Shock", Zone::Hand);
    let pyroclasm = card(&mut scenario, P0, "Pyroclasm", Zone::Hand);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Red, 3)]));
    let mut runner = scenario.build();

    activate(&mut runner, caretaker);
    choose(&mut runner, TargetRef::Object(protected));
    resolve_stack(&mut runner);

    start_cast(&mut runner, shock);
    assert_lists(&prompt_targets(&runner), &[other], protected);
    choose(&mut runner, TargetRef::Player(P1));
    resolve_stack(&mut runner);

    activate(&mut runner, pyromancer);
    choose(&mut runner, TargetRef::Object(protected));
    resolve_stack(&mut runner);

    start_cast(&mut runner, pyroclasm);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, other), Zone::Graveyard);
    assert_eq!(zone_of(&runner, protected), Zone::Battlefield);
    assert_eq!(damage_on(&runner, protected), 1);
}

// 10: CR 608.2h — a departed spell is still a spell by last-known information.
#[test]
fn a_departed_spell_source_is_still_a_spell() {
    let mut scenario = main_phase();
    let aeons = aeons_torn(&mut scenario, P1);
    let bears = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let shock = card(&mut scenario, P0, "Shock", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    let mut runner = scenario.build();

    let commit = runner.cast(shock).target_object(bears).commit();
    let incarnation = commit.state().objects[&shock].incarnation;
    commit.resolve();

    let state = runner.state();
    assert_eq!(state.objects[&shock].zone, Zone::Graveyard);
    assert_ne!(state.objects[&shock].incarnation, incarnation);
    let source = protection_source(state, Some(shock), Some(incarnation));
    let ProtectionSourceRef::Lki(lki, _) = source else {
        panic!("the departed spell must be read from its exit record");
    };
    assert_eq!(lki.zone, Some(Zone::Stack));
    assert!(
        !all_preventing_protection_qualities(state, &state.objects[&aeons], source, None)
            .is_empty()
    );
}

// 11: guard — protection does not stop a counterspell aimed at the spell on the stack.
#[test]
fn counterspell_counters_an_emrakul_spell() {
    let mut scenario = main_phase();
    let emrakul = add_emrakul_to_hand(&mut scenario);
    let counterspell = card(&mut scenario, P0, "Counterspell", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 12));
    let mut runner = scenario.build();

    start_cast(&mut runner, emrakul);
    choose_cast_trigger_target(&mut runner, P0);
    assert_eq!(runner.state().waiting_for, PRIORITY);
    add_mana(&mut runner, &[(ManaType::Blue, 2)]);
    start_cast(&mut runner, counterspell);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, emrakul), Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// Offer gates that read targets for a card that has not been announced.
// ---------------------------------------------------------------------------

/// Murder on top of P0's library under Future Sight, against P1's Emrakul and `bears`.
fn library_murder(bears: usize) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = main_phase();
    card(&mut scenario, P0, "Future Sight", Zone::Battlefield);
    let emrakul = world_anew(&mut scenario, P1);
    let bears = (0..bears)
        .map(|_| card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield))
        .collect();
    let murder = card(&mut scenario, P0, "Murder", Zone::Library);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    (scenario.build(), emrakul, bears, murder)
}

// 12a
#[test]
fn library_murder_with_only_a_protected_creature_is_not_castable() {
    let (runner, _, _, murder) = library_murder(0);
    assert!(!can_cast(&runner, murder));
}

// 12b + 12c
#[test]
fn library_murder_targets_unprotected_creatures() {
    let (runner, _, _, murder) = library_murder(1);
    assert!(can_cast(&runner, murder));

    let (mut runner, emrakul, bears, murder) = library_murder(2);
    start_cast(&mut runner, murder);
    assert_lists(&prompt_targets(&runner), &bears, emrakul);
}

/// Boon Satyr in P0's hand against P1's Emrakul, the Aeons Torn and `bears`.
fn bestow_board(bears: usize) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = main_phase();
    let aeons = aeons_torn(&mut scenario, P1);
    let bears = (0..bears)
        .map(|_| card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield))
        .collect();
    let satyr = card(&mut scenario, P0, "Boon Satyr", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));
    (scenario.build(), aeons, bears, satyr)
}

// 13a
#[test]
fn bestow_is_not_offered_onto_protection_from_colored_spells() {
    let (mut runner, _, _, satyr) = bestow_board(0);
    start_cast(&mut runner, satyr);
    assert_cast_normally(&runner, satyr);
}

// 13b
#[test]
fn bestow_targets_unprotected_creatures() {
    let (mut runner, aeons, bears, satyr) = bestow_board(2);
    start_cast(&mut runner, satyr);
    assert_alternative_offer(&runner, AlternativeCastKeyword::Bestow);
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("choose bestow");
    assert_lists(&prompt_targets(&runner), &bears, aeons);
}

/// Gemrazer in P0's hand with P0's own Emrakul, and optionally P0's Bears.
fn mutate_board(with_bears: bool, green: usize) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase();
    world_anew(&mut scenario, P0);
    if with_bears {
        card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    }
    let gemrazer = card(&mut scenario, P0, "Gemrazer", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Green, green));
    (scenario.build(), gemrazer)
}

// 14a
#[test]
fn mutate_is_not_offered_onto_protection_from_spells() {
    let (mut runner, gemrazer) = mutate_board(false, 4);
    start_cast(&mut runner, gemrazer);
    assert_cast_normally(&runner, gemrazer);
}

// 14b
#[test]
fn mutate_is_offered_with_an_unprotected_creature() {
    let (mut runner, gemrazer) = mutate_board(true, 4);
    start_cast(&mut runner, gemrazer);
    assert_alternative_offer(&runner, AlternativeCastKeyword::Mutate);
}

// 14c + 14d
#[test]
fn mutate_alone_needs_an_unprotected_creature() {
    let (runner, gemrazer) = mutate_board(false, 3);
    assert!(!can_cast(&runner, gemrazer));

    let (runner, gemrazer) = mutate_board(true, 3);
    assert!(can_cast(&runner, gemrazer));
}

/// Caretaker protects P0's first Swamp, then Ruinous Path is cast.
fn awaken_after_caretaker(
    second_swamp: bool,
    omniscience: bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    if omniscience {
        card(&mut scenario, P0, "Omniscience", Zone::Battlefield);
    }
    let caretaker = caretaker(&mut scenario);
    let swamp = card(&mut scenario, P0, "Swamp", Zone::Battlefield);
    if second_swamp {
        card(&mut scenario, P0, "Swamp", Zone::Battlefield);
    }
    let bears = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let path = card(&mut scenario, P0, "Ruinous Path", Zone::Hand);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Black, 7)]));
    let mut runner = scenario.build();

    activate(&mut runner, caretaker);
    choose(&mut runner, TargetRef::Object(swamp));
    resolve_stack(&mut runner);
    start_cast(&mut runner, path);
    (runner, caretaker, bears)
}

// 15a
#[test]
fn awaken_is_not_offered_onto_a_protected_land() {
    let (runner, caretaker, bears) = awaken_after_caretaker(false, false);
    let legal = prompt_targets(&runner);
    assert_eq!(legal.len(), 2, "{legal:?}");
    for id in [caretaker, bears] {
        assert!(legal.contains(&TargetRef::Object(id)), "{legal:?}");
    }
}

// 15b
#[test]
fn awaken_is_offered_with_an_unprotected_land() {
    let (runner, _, _) = awaken_after_caretaker(true, false);
    assert_alternative_offer(&runner, AlternativeCastKeyword::Awaken);
}

/// The casting methods Omniscience's menu offers for Ruinous Path.
#[track_caller]
fn omniscience_awaken_menu(second_swamp: bool) -> Vec<CastingVariant> {
    let (runner, _, _) = awaken_after_caretaker(second_swamp, true);
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the casting-method menu, got {:?}",
            runner.state().waiting_for
        );
    };
    options.iter().map(|option| option.variant).collect()
}

// 15c: CR 702.16b + CR 601.2c, on the menu's own Awaken gate.
#[test]
fn the_omniscience_menu_has_no_awaken_for_a_protected_land() {
    let menu = omniscience_awaken_menu(false);
    assert!(menu.contains(&CastingVariant::Normal), "{menu:?}");
    assert!(!menu.contains(&CastingVariant::Awaken), "{menu:?}");
}

// 15d
#[test]
fn the_omniscience_menu_has_awaken_with_an_unprotected_land() {
    let menu = omniscience_awaken_menu(true);
    assert!(menu.contains(&CastingVariant::Awaken), "{menu:?}");
}

/// Emrakul (and optionally Bears) attack P1; Bury in Books is in P0's hand with {U}{C}{C}.
fn bury_during_combat(bears_attack: bool) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase();
    let emrakul = world_anew(&mut scenario, P0);
    let bears = bears_attack.then(|| card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield));
    card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let bury = scenario
        .add_spell_to_hand_from_oracle(P0, "Bury in Books", true, BURY_IN_BOOKS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 4,
        })
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    let attacks: Vec<_> = std::iter::once(emrakul)
        .chain(bears)
        .map(|id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack P1");
    assert_eq!(runner.state().waiting_for, PRIORITY);
    add_mana(
        &mut runner,
        &[(ManaType::Blue, 1), (ManaType::Colorless, 2)],
    );
    (runner, bury)
}

// 16a
#[test]
fn a_protected_attacker_gives_no_target_dependent_discount() {
    let (runner, bury) = bury_during_combat(false);
    assert!(!can_cast(&runner, bury));
}

// 16b
#[test]
fn an_unprotected_attacker_gives_the_target_dependent_discount() {
    let (runner, bury) = bury_during_combat(true);
    assert!(can_cast(&runner, bury));
}

// 17: CR 601.3d — flash only if the spell could target a commander.
#[test]
fn conditional_flash_ignores_a_protected_commander() {
    for bears_is_commander in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Upkeep);
        let ward = card(&mut scenario, P0, "Timely Ward", Zone::Hand);
        scenario
            .add_creature(P1, "Emrakul, the World Anew", 12, 12)
            .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
            .as_legendary()
            .commander();
        {
            let mut bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2);
            if bears_is_commander {
                bears.commander();
            }
        }
        scenario.with_mana_pool(P0, mana(ManaType::White, 3));
        let runner = scenario.build();
        assert_eq!(can_cast(&runner, ward), bears_is_commander);
    }
}

// The target preview reads the same targets as the cast it previews. A card on top of the
// library is previewed without being projected onto the stack.
#[test]
fn target_preview_leaves_out_a_protected_creature() {
    let (runner, emrakul, bears, murder) = library_murder(2);

    let slots = legal_target_slots_for_castable_spell(runner.state(), murder);

    assert_eq!(slots.len(), 1);
    assert_lists(&slots[0].legal_targets, &bears, emrakul);
}

// A modal spell has its own castability check. Both of Heartless Act's modes target a creature.
#[test]
fn modal_spell_with_only_a_protected_creature_is_not_castable() {
    let board = |bears: usize| {
        let mut scenario = main_phase();
        world_anew(&mut scenario, P1);
        for _ in 0..bears {
            card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
        }
        let act = card(&mut scenario, P0, "Heartless Act", Zone::Hand);
        scenario.with_mana_pool(P0, mana(ManaType::Black, 2));
        (scenario.build(), act)
    };

    let (runner, act) = board(1);
    assert!(can_cast(&runner, act));

    let (runner, act) = board(0);
    assert!(!can_cast(&runner, act));
}

// ---------------------------------------------------------------------------
// Protection from permanents that were cast this turn (CR 702.16a + CR 400.7),
// a separate ability from "protection from spells" (CR 702.16g).
// ---------------------------------------------------------------------------

// Verbatim Oracle text of the other cards.
const RAGING_GOBLIN: &str =
    "Haste (This creature can attack and {T} as soon as it comes under your control.)";
const SPECTRAL_SAILOR: &str = "Flash (You may cast this spell any time you could cast an instant.)\nFlying\n{3}{U}: Draw a card.";
const FLAMETONGUE_KAVU: &str = "When this creature enters, it deals 4 damage to target creature.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const ELVISH_PIPER: &str =
    "{G}, {T}: You may put a creature card from your hand onto the battlefield.";
const DOUBLE_MAJOR: &str = "Copy target creature spell you control, except it isn't legendary if the spell is legendary. (A copy of a creature spell becomes a token.)";
const CACKLING_COUNTERPART: &str =
    "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U}";
const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const GOBLIN_CHAINWHIRLER: &str = "First strike\nWhen this creature enters, it deals 1 damage to each opponent and each creature and planeswalker they control.";
const MURDER: &str = "Destroy target creature.";
const GOBLIN_ARSONIST: &str =
    "When this creature dies, you may have it deal 1 damage to any target.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const SIGARDAS_AID: &str = "You may cast Aura and Equipment spells as though they had flash.\nWhenever an Equipment you control enters, you may attach it to target creature you control.";
const SOUL_SUMMONS: &str = "Manifest the top card of your library. (Put it onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)";

/// Emrakul on the battlefield, not cast, with its printed mana cost.
fn printed_emrakul(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id()
}

fn bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

/// A creature card in P0's hand whose cast is free.
fn hand_creature(
    scenario: &mut GameScenario,
    name: &str,
    (power, toughness): (i32, i32),
    keywords: &[&str],
    text: &str,
) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, power, toughness)
        .from_oracle_text_with_keywords(keywords, text)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

/// An instant or sorcery card in P0's hand whose cast is free.
fn hand_spell(scenario: &mut GameScenario, name: &str, is_instant: bool, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn bonesplitter(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_to_hand_from_oracle(P0, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

/// Library cards, so that the turn-crossing rows can draw.
fn stock_libraries(scenario: &mut GameScenario) {
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_card_to_library_top(player, "Forest");
        }
    }
}

/// Pass priority and decline combat until `done`. Never answers any other choice.
#[track_caller]
fn walk(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        if done(runner.state()) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[])
                    .expect("attacking is optional");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("blocking is optional");
            }
            other => panic!("walk stopped at {other:?}"),
        }
    }
    panic!("walk never reached its goal");
}

fn settled(state: &GameState) -> bool {
    state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

fn next_p0_main(state: &GameState) -> bool {
    state.turn_number == 4 && state.phase == Phase::PreCombatMain && state.waiting_for == PRIORITY
}

fn asks_trigger_target(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. })
}

fn asks_optional_effect(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
}

/// Cast `spell`, choosing `pick` if the engine asks for a target.
#[track_caller]
fn cast_at(runner: &mut GameRunner, spell: ObjectId, pick: Option<ObjectId>) {
    start_cast(runner, spell);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        let pick = pick.expect("a targeted cast names its target");
        choose(runner, TargetRef::Object(pick));
    }
}

/// The legal targets of the triggered ability's target prompt.
#[track_caller]
fn trigger_targets(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a trigger target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    target_slots[selection.current_slot].legal_targets.clone()
}

#[track_caller]
fn block_options(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    let WaitingFor::DeclareBlockers {
        valid_block_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the blocker prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    valid_block_targets.clone()
}

fn attached_to(runner: &GameRunner, id: ObjectId) -> Option<AttachTarget> {
    runner.state().objects[&id].attached_to
}

/// P0 casts Raging Goblin against P1's Emrakul.
fn goblin_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    stock_libraries(&mut scenario);
    let emrakul = printed_emrakul(&mut scenario, P1);
    let goblin = hand_creature(
        &mut scenario,
        "Raging Goblin",
        (1, 1),
        &["Haste"],
        RAGING_GOBLIN,
    );
    let mut runner = scenario.build();
    cast_at(&mut runner, goblin, None);
    walk(&mut runner, settled);
    (runner, emrakul, goblin)
}

/// The Goblin attacks and Emrakul blocks it.
#[track_caller]
fn goblin_attacks_into_emrakul(runner: &mut GameRunner, emrakul: ObjectId, goblin: ObjectId) {
    walk(runner, |s| {
        matches!(
            s.waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        )
    });
    runner
        .declare_attackers(&[(goblin, AttackTarget::Player(P1))])
        .expect("haste lets the Goblin attack");
    walk(runner, |s| {
        matches!(s.waiting_for, WaitingFor::DeclareBlockers { .. })
    });
    runner
        .declare_blockers(&[(emrakul, goblin)])
        .expect("Emrakul blocks the Goblin");
    walk(runner, |s| {
        s.phase == Phase::PostCombatMain && matches!(s.waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(zone_of(runner, goblin), Zone::Graveyard);
    assert_eq!(runner.state().players[1].life, 20);
}

// CR 702.16e: combat damage.
#[test]
fn combat_damage_from_a_creature_cast_this_turn_is_prevented() {
    let (mut runner, emrakul, goblin) = goblin_board();
    goblin_attacks_into_emrakul(&mut runner, emrakul, goblin);
    assert_eq!(damage_on(&runner, emrakul), 0);
}

// The quality expires with the turn.
#[test]
fn combat_damage_from_a_creature_cast_on_an_earlier_turn_is_dealt() {
    let (mut runner, emrakul, goblin) = goblin_board();
    walk(&mut runner, next_p0_main);
    goblin_attacks_into_emrakul(&mut runner, emrakul, goblin);
    assert_eq!(damage_on(&runner, emrakul), 1);
}

// CR 702.16f: blocking.
#[test]
fn a_creature_cast_this_turn_cannot_block_emrakul() {
    let mut scenario = main_phase();
    stock_libraries(&mut scenario);
    let emrakul = printed_emrakul(&mut scenario, P0);
    let old = scenario
        .add_creature(P1, "Spectral Sailor", 1, 1)
        .from_oracle_text_with_keywords(&["Flash", "Flying"], SPECTRAL_SAILOR)
        .id();
    let new = scenario
        .add_creature_to_hand(P1, "Spectral Sailor", 1, 1)
        .from_oracle_text_with_keywords(&["Flash", "Flying"], SPECTRAL_SAILOR)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let attacks = [(emrakul, AttackTarget::Player(P1))];
    let blockers_asked =
        |s: &GameState| matches!(s.waiting_for, WaitingFor::DeclareBlockers { .. });
    let attack_asked = |s: &GameState| {
        matches!(
            s.waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        )
    };

    walk(&mut runner, attack_asked);
    runner.declare_attackers(&attacks).expect("Emrakul attacks");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    start_cast(&mut runner, new);
    walk(&mut runner, settled);
    walk(&mut runner, blockers_asked);

    let options = block_options(&runner);
    assert!(options[&old].contains(&emrakul), "{options:?}");
    assert!(
        !options.get(&new).is_some_and(|a| a.contains(&emrakul)),
        "{options:?}"
    );
    assert!(runner.declare_blockers(&[(new, emrakul)]).is_err());
    runner
        .declare_blockers(&[(old, emrakul)])
        .expect("the old Sailor blocks");

    walk(&mut runner, |s| s.turn_number == 4 && attack_asked(s));
    runner.declare_attackers(&attacks).expect("Emrakul attacks");
    walk(&mut runner, blockers_asked);
    let options = block_options(&runner);
    assert!(options[&new].contains(&emrakul), "{options:?}");
    runner
        .declare_blockers(&[(new, emrakul)])
        .expect("the Sailor blocks on a later turn");
}

// CR 702.16b + CR 400.7: targeting, before and after the source becomes a new object.
#[test]
fn an_etb_of_a_cast_creature_cannot_target_emrakul_but_can_after_a_blink() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let mine = [bears(&mut scenario, P0), bears(&mut scenario, P0)];
    let kavu = hand_creature(
        &mut scenario,
        "Flametongue Kavu",
        (4, 2),
        &[],
        FLAMETONGUE_KAVU,
    );
    let cloudshift = hand_spell(&mut scenario, "Cloudshift", true, CLOUDSHIFT);
    let mut runner = scenario.build();

    cast_at(&mut runner, kavu, None);
    walk(&mut runner, asks_trigger_target);
    assert_lists(&trigger_targets(&runner), &mine, emrakul);
    choose(&mut runner, TargetRef::Object(mine[0]));
    walk(&mut runner, settled);

    cast_at(&mut runner, cloudshift, Some(kavu));
    walk(&mut runner, asks_trigger_target);
    let legal = trigger_targets(&runner);
    assert!(legal.contains(&TargetRef::Object(emrakul)), "{legal:?}");
    choose(&mut runner, TargetRef::Object(emrakul));
    walk(&mut runner, settled);
    assert_eq!(damage_on(&runner, emrakul), 4);
}

// Guard: a permanent put onto the battlefield was not cast.
#[test]
fn a_creature_put_onto_the_battlefield_can_target_emrakul() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let piper = scenario
        .add_creature_from_oracle(P0, "Elvish Piper", 1, 1, ELVISH_PIPER)
        .id();
    let kavu = hand_creature(
        &mut scenario,
        "Flametongue Kavu",
        (4, 2),
        &[],
        FLAMETONGUE_KAVU,
    );
    scenario.with_mana_pool(P0, mana(ManaType::Green, 1));
    let mut runner = scenario.build();

    activate(&mut runner, piper);
    walk(&mut runner, asks_optional_effect);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("put the creature onto the battlefield");
    walk(&mut runner, asks_trigger_target);
    assert_eq!(zone_of(&runner, kavu), Zone::Battlefield);
    let legal = trigger_targets(&runner);
    assert!(legal.contains(&TargetRef::Object(emrakul)), "{legal:?}");
    choose(&mut runner, TargetRef::Object(emrakul));
    walk(&mut runner, settled);
    assert_eq!(damage_on(&runner, emrakul), 4);
}

// CR 608.3f + CR 707.10: a copy of a permanent spell was not cast.
#[test]
fn a_copy_of_a_creature_spell_was_not_cast() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let mine = [bears(&mut scenario, P0), bears(&mut scenario, P0)];
    let kavu = hand_creature(
        &mut scenario,
        "Flametongue Kavu",
        (4, 2),
        &[],
        FLAMETONGUE_KAVU,
    );
    let major = hand_spell(&mut scenario, "Double Major", true, DOUBLE_MAJOR);
    let mut runner = scenario.build();

    cast_at(&mut runner, kavu, None);
    cast_at(&mut runner, major, Some(kavu));
    walk(&mut runner, asks_trigger_target);
    assert_ne!(zone_of(&runner, kavu), Zone::Battlefield);
    let legal = trigger_targets(&runner);
    assert!(legal.contains(&TargetRef::Object(emrakul)), "{legal:?}");
    choose(&mut runner, TargetRef::Object(mine[0]));

    walk(&mut runner, asks_trigger_target);
    assert_eq!(zone_of(&runner, kavu), Zone::Battlefield);
    assert_lists(&trigger_targets(&runner), &mine[1..], emrakul);
    choose(&mut runner, TargetRef::Object(mine[1]));
    walk(&mut runner, settled);
}

// CR 111.1 + CR 110.1: a token copy of a cast creature was not cast.
#[test]
fn a_token_copy_of_a_cast_creature_was_not_cast() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let mine = [bears(&mut scenario, P0), bears(&mut scenario, P0)];
    let kavu = hand_creature(
        &mut scenario,
        "Flametongue Kavu",
        (4, 2),
        &[],
        FLAMETONGUE_KAVU,
    );
    let counterpart = hand_spell(
        &mut scenario,
        "Cackling Counterpart",
        true,
        CACKLING_COUNTERPART,
    );
    let mut runner = scenario.build();

    cast_at(&mut runner, kavu, None);
    walk(&mut runner, asks_trigger_target);
    assert_lists(&trigger_targets(&runner), &mine, emrakul);
    choose(&mut runner, TargetRef::Object(mine[0]));
    walk(&mut runner, settled);

    cast_at(&mut runner, counterpart, Some(kavu));
    walk(&mut runner, asks_trigger_target);
    let legal = trigger_targets(&runner);
    assert!(legal.contains(&TargetRef::Object(emrakul)), "{legal:?}");
    choose(&mut runner, TargetRef::Object(mine[1]));
    walk(&mut runner, settled);
}

// The cast stamp survives a pause for an as-enters choice.
#[test]
fn a_clone_cast_this_turn_cannot_target_emrakul() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let grizzly = bears(&mut scenario, P0);
    let kavu = scenario
        .add_creature_from_oracle(P0, "Flametongue Kavu", 4, 2, FLAMETONGUE_KAVU)
        .id();
    let clone = hand_creature(&mut scenario, "Clone", (0, 0), &[], CLONE);
    let mut runner = scenario.build();

    cast_at(&mut runner, clone, None);
    walk(&mut runner, |s| {
        matches!(s.waiting_for, WaitingFor::ReplacementChoice { .. })
    });
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("enter as a copy");
    if asks_optional_effect(runner.state()) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the copy");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyTargetChoice { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    choose(&mut runner, TargetRef::Object(kavu));
    walk(&mut runner, asks_trigger_target);
    assert_eq!(zone_of(&runner, clone), Zone::Battlefield);
    assert_eq!(runner.state().objects[&clone].name, "Flametongue Kavu");
    assert_lists(&trigger_targets(&runner), &[grizzly], emrakul);
}

// CR 608.2h: damage from a source that has left the battlefield.
#[test]
fn damage_from_a_departed_creature_cast_this_turn_is_prevented() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let grizzly = bears(&mut scenario, P1);
    let whirler = hand_creature(
        &mut scenario,
        "Goblin Chainwhirler",
        (3, 3),
        &["First strike"],
        GOBLIN_CHAINWHIRLER,
    );
    let murder = hand_spell(&mut scenario, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, whirler, None);
    walk(&mut runner, |s| {
        s.objects[&whirler].zone == Zone::Battlefield
            && !s.stack.is_empty()
            && s.waiting_for == PRIORITY
    });
    cast_at(&mut runner, murder, Some(whirler));
    walk(&mut runner, |s| s.objects[&whirler].zone == Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    walk(&mut runner, settled);

    assert_eq!(damage_on(&runner, emrakul), 0);
    assert_eq!(damage_on(&runner, grizzly), 1);
    assert_eq!(runner.state().players[1].life, 19);
}

// CR 608.2h + CR 702.16b: targeting by a source that has left the battlefield.
#[test]
fn a_dies_trigger_of_a_creature_cast_this_turn_cannot_target_emrakul() {
    let mut scenario = main_phase();
    let emrakul = printed_emrakul(&mut scenario, P1);
    let grizzly = bears(&mut scenario, P1);
    let arsonist = hand_creature(
        &mut scenario,
        "Goblin Arsonist",
        (1, 1),
        &[],
        GOBLIN_ARSONIST,
    );
    let murder = hand_spell(&mut scenario, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, arsonist, None);
    walk(&mut runner, settled);
    cast_at(&mut runner, murder, Some(arsonist));
    walk(&mut runner, asks_trigger_target);
    assert_eq!(zone_of(&runner, arsonist), Zone::Graveyard);
    let legal = trigger_targets(&runner);
    assert!(legal.contains(&TargetRef::Player(P1)), "{legal:?}");
    assert_lists(&legal, &[grizzly], emrakul);
}

// CR 702.16c-d: an Equipment cast this turn cannot be moved onto Emrakul.
#[test]
fn an_equipment_cast_this_turn_cannot_equip_emrakul() {
    let mut scenario = main_phase();
    stock_libraries(&mut scenario);
    let emrakul = printed_emrakul(&mut scenario, P0);
    let mine = [bears(&mut scenario, P0), bears(&mut scenario, P0)];
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let splitter = bonesplitter(&mut scenario);
    let mut runner = scenario.build();

    cast_at(&mut runner, splitter, None);
    walk(&mut runner, settled);
    activate(&mut runner, splitter);
    assert_lists(&prompt_targets(&runner), &mine, emrakul);
    choose(&mut runner, TargetRef::Object(mine[0]));
    walk(&mut runner, settled);
    assert_eq!(
        attached_to(&runner, splitter),
        Some(AttachTarget::Object(mine[0]))
    );

    walk(&mut runner, next_p0_main);
    activate(&mut runner, splitter);
    let legal = prompt_targets(&runner);
    assert!(legal.contains(&TargetRef::Object(emrakul)), "{legal:?}");
    choose(&mut runner, TargetRef::Object(emrakul));
    walk(&mut runner, settled);
    assert_eq!(
        attached_to(&runner, splitter),
        Some(AttachTarget::Object(emrakul))
    );
}

// CR 702.16c-d + CR 701.3a: attaching at resolution.
#[test]
fn sigardas_aid_cannot_attach_a_new_equipment_to_emrakul() {
    for onto_emrakul in [true, false] {
        let mut scenario = main_phase();
        scenario.add_enchantment_from_oracle(P0, "Sigarda's Aid", SIGARDAS_AID);
        let emrakul = printed_emrakul(&mut scenario, P0);
        let grizzly = bears(&mut scenario, P0);
        let splitter = bonesplitter(&mut scenario);
        let mut runner = scenario.build();
        let host = if onto_emrakul { emrakul } else { grizzly };

        cast_at(&mut runner, splitter, None);
        walk(&mut runner, asks_trigger_target);
        choose(&mut runner, TargetRef::Object(host));
        walk(&mut runner, asks_optional_effect);
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("attach it");
        walk(&mut runner, settled);

        assert_eq!(zone_of(&runner, splitter), Zone::Battlefield);
        assert_eq!(
            attached_to(&runner, splitter),
            (!onto_emrakul).then_some(AttachTarget::Object(grizzly))
        );
    }
}

/// P0 manifests Emrakul and equips the face-down 2/2 with a Bonesplitter cast
/// this turn.
fn manifested_emrakul_with_bonesplitter() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    stock_libraries(&mut scenario);
    let emrakul = scenario
        .add_creature_to_library_top(P0, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id();
    bears(&mut scenario, P0);
    for _ in 0..13 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let summons = hand_spell(&mut scenario, "Soul Summons", false, SOUL_SUMMONS);
    let splitter = bonesplitter(&mut scenario);
    let mut runner = scenario.build();

    cast_at(&mut runner, summons, None);
    walk(&mut runner, settled);
    let manifested = &runner.state().objects[&emrakul];
    assert_eq!(manifested.zone, Zone::Battlefield);
    assert!(manifested.face_down);
    assert_eq!(
        (
            manifested.power(Reader::Outside),
            manifested.toughness(Reader::Outside),
        ),
        (Some(2), Some(2))
    );

    cast_at(&mut runner, splitter, None);
    walk(&mut runner, settled);
    activate(&mut runner, splitter);
    choose(&mut runner, TargetRef::Object(emrakul));
    walk(&mut runner, settled);
    assert_eq!(
        attached_to(&runner, splitter),
        Some(AttachTarget::Object(emrakul))
    );
    (runner, emrakul, splitter)
}

#[track_caller]
fn turn_emrakul_face_up(runner: &mut GameRunner, emrakul: ObjectId) {
    runner
        .act(GameAction::TurnFaceUp {
            object_id: emrakul,
            x: Some(0),
        })
        .expect("pay the mana cost to turn Emrakul face up");
    let object = &runner.state().objects[&emrakul];
    assert!(!object.face_down);
    assert_eq!(object.name, "Emrakul, the World Anew");
    assert_eq!(runner.state().waiting_for, PRIORITY);
}

// CR 702.16d + CR 704.5n: an illegally attached Equipment becomes unattached.
#[test]
fn an_equipment_cast_this_turn_falls_off_emrakul_turned_face_up() {
    let (mut runner, emrakul, splitter) = manifested_emrakul_with_bonesplitter();
    turn_emrakul_face_up(&mut runner, emrakul);
    assert_eq!(attached_to(&runner, splitter), None);
    assert_eq!(zone_of(&runner, splitter), Zone::Battlefield);
    assert!(!runner.state().objects[&emrakul]
        .attachments
        .contains(&splitter));
    assert_eq!(
        runner.state().objects[&emrakul].power(Reader::Outside),
        Some(12)
    );
}

// Control for the row above: on a later turn the same Equipment stays.
#[test]
fn an_equipment_cast_earlier_stays_on_emrakul_turned_face_up() {
    let (mut runner, emrakul, splitter) = manifested_emrakul_with_bonesplitter();
    walk(&mut runner, next_p0_main);
    turn_emrakul_face_up(&mut runner, emrakul);
    assert_eq!(
        attached_to(&runner, splitter),
        Some(AttachTarget::Object(emrakul))
    );
    assert_eq!(
        runner.state().objects[&emrakul].power(Reader::Outside),
        Some(14)
    );
}
