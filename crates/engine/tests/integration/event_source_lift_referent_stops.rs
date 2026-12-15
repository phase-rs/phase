//! The event-source anaphor lift stops at an exile-until loop and at a chosen
//! stack-object target.
//!
//! CR 608.2c: "The controller of the spell or ability follows its instructions
//! in the order written." A later "that card" / "it" names the object an
//! earlier instruction introduced. In an enters trigger the parser lifts an
//! unbound `ParentTarget` to the trigger's event object, and that lift must
//! stop where an instruction hands a new object to the next one:
//!
//! * an exile-until loop hands on the card it exiled (CR 701.13a) — Breaching
//!   Dragonstorm's "If you don't, put that card into your hand", Demonlord
//!   Belzenlok's "then put that card into your hand";
//! * "counter target spell" hands on the chosen spell (CR 115.1d), so
//!   Transcendent Dragon's "exile it instead" is a CR 614.1a replacement on the
//!   countered spell.
//!
//! Each test drives the real cast → ETB → resolution pipeline with verbatim
//! Oracle text. Trigger sources are set to cost {0} with
//! `CardBuilder::with_mana_cost(ManaCost::zero())` so no mana is needed; the
//! library hits have their printed mana costs. The additional-cost and X
//! regressions use the printed Dragonstorm mana cost as well.
//!
//! Rows:
//! * R1 / R2: the declined Dragonstorm and Belzenlok put the exiled card into
//!   hand; the trigger source stays on the battlefield.
//! * R3: Transcendent Dragon exiles the spell it countered.
//! * R4: the accepted Dragonstorm cast is untouched (CR 608.2n graveyard).
//! * H1: an exile-until loop with no hit puts nothing into hand (CR 609.3).
//! * H2: a spell that can't be countered is not countered this way (CR 101.2).
//! * R5: known-gap pin — Transcendent Dragon's free cast is not offered, in agreement with the `counter_exile_rider_tail_dropped` coverage gap; the change that makes the cast run inverts it.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BREACHING_DRAGONSTORM: &str = "When this enchantment enters, exile cards from the top of your library until you exile a nonland card. You may cast it without paying its mana cost if that spell's mana value is 8 or less. If you don't, put that card into your hand.\nWhen a Dragon you control enters, return this enchantment to its owner's hand.";
const DEMONLORD_BELZENLOK: &str = "Flying, trample\nWhen Demonlord Belzenlok enters, exile cards from the top of your library until you exile a nonland card, then put that card into your hand. If the card's mana value is 4 or greater, repeat this process. Demonlord Belzenlok deals 1 damage to you for each card put into your hand this way.";
const TRANSCENDENT_DRAGON: &str = "Flash\nFlying\nWhen this creature enters, if you cast it, counter target spell. If that spell is countered this way, exile it instead of putting it into its owner's graveyard, then you may cast it without paying its mana cost.";
const DIVINATION: &str = "Draw two cards.";
const CARNAGE_TYRANT: &str = "This spell can't be countered.\nTrample, hexproof";

fn resolved(events: &[GameEvent], kind: EffectKind) -> bool {
    events
        .iter()
        .any(|e| matches!(e, GameEvent::EffectResolved { kind: k, .. } if *k == kind))
}

fn resolved_from(events: &[GameEvent], kind: EffectKind, source: ObjectId) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            GameEvent::EffectResolved { kind: k, source_id, .. } if *k == kind && *source_id == source
        )
    })
}

fn countered(events: &[GameEvent], spell: ObjectId) -> bool {
    events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCountered { object_id, .. } if *object_id == spell))
}

fn moved(events: &[GameEvent], object: ObjectId, from: Zone, to: Zone) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            GameEvent::ZoneChanged { object_id, from: Some(f), to: t, .. }
                if *object_id == object && *f == from && *t == to
        )
    })
}

/// Divination at its printed {2}{U}.
fn divination_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 2,
    }
}

/// A library of four fillers, then Divination, then a basic land on top.
/// Returns (Divination, land).
fn library_land_over_divination(scenario: &mut GameScenario, land: &str) -> (ObjectId, ObjectId) {
    for i in 0..4 {
        scenario.add_spell_to_library_top(P0, &format!("Filler {i}"), false);
    }
    let divination = scenario
        .add_spell_to_library_top(P0, "Divination", false)
        .from_oracle_text(DIVINATION)
        .with_mana_cost(divination_cost())
        .id();
    let land = scenario.add_land_to_library_top(P0, land).id();
    (divination, land)
}

fn add_dragonstorm(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Breaching Dragonstorm", false, BREACHING_DRAGONSTORM)
        .as_enchantment()
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn resolve_dragonstorm_etb(hit: &str) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hit = scenario.add_real_card(P0, hit, Zone::Library, db);
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(storm).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
    (runner, hit)
}

/// CR 601.2e + CR 608.2d: Portal exceeds the cast ceiling, so the trigger
/// moves it to hand without prompting.
#[test]
fn breaching_dragonstorm_puts_an_ineligible_hit_into_hand() {
    let (runner, hit) = resolve_dragonstorm_etb("Portal to Phyrexia");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "an ineligible hit must skip the cast offer: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

fn answer_dragonstorm_cast_offer(runner: &mut GameRunner, accept: bool) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected Dragonstorm's cast offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer Dragonstorm's cast offer");
}

fn resolve_printed_dragonstorm(
    hit: &str,
    creature: Option<&str>,
    basic_lands: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    if basic_lands {
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let creature = creature.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
    let hit = scenario.add_real_card(P0, hit, Zone::Library, db);
    let storm = scenario.add_real_card(P0, "Breaching Dragonstorm", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(storm).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
    assert!(runner.state().players[0].mana_pool.is_empty());
    (runner, hit, creature)
}

/// CR 118.9d + CR 701.68b + CR 608.2d: the free cast still requires blight,
/// so the trigger puts Soul Immolation into hand if there is no creature.
#[test]
fn breaching_dragonstorm_skips_cast_with_unpayable_required_cost() {
    let (runner, hit, _) = resolve_printed_dragonstorm("Soul Immolation", None, false);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "an unpayable additional cost must skip the cast offer: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

#[test]
fn breaching_dragonstorm_offers_cast_with_payable_required_cost() {
    let (mut runner, hit, _) =
        resolve_printed_dragonstorm("Soul Immolation", Some("Colossal Dreadmaw"), false);
    assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
    answer_dragonstorm_cast_offer(&mut runner, true);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { player: P0, .. }
        ),
        "accepting the cast must reach the additional cost's X choice: {:?}",
        runner.state().waiting_for
    );
}

/// CR 601.2f + CR 701.67a: Killian reduces the generic waterbend cost
/// after Water Whip targets him, so Dragonstorm can offer that cast.
#[test]
fn breaching_dragonstorm_water_whip_uses_killians_reduction() {
    use engine::game::mana_sources::activatable_mana_actions_for_player;
    use engine::types::game_state::ConvokeMode;

    for mountain_count in [8, 6] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let killian = scenario
            .add_creature_from_oracle(
                P0,
                "Killian, Ink Duelist",
                2,
                2,
                "Lifelink\nMenace (This creature can't be blocked except by two or more creatures.)\nSpells you cast that target a creature cost {2} less to cast.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::White, ManaCostShard::Black],
            })
            .id();
        let mountains: Vec<_> = (0..mountain_count)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Red))
            .collect();
        let whip = scenario
            .add_spell_to_library_top(P0, "Water Whip", false)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue; 2],
            })
            .from_oracle_text("As an additional cost to cast this spell, waterbend {5}. (While paying a waterbend cost, you can tap your artifacts and creatures to help. Each one pays for {1}.)\nReturn up to two target creatures to their owners' hands. Draw two cards.")
            .id();
        let storm = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Breaching Dragonstorm",
                false,
                BREACHING_DRAGONSTORM,
            )
            .as_enchantment()
            .with_mana_cost(ManaCost::Cost {
                generic: 4,
                shards: vec![ManaCostShard::Red],
            })
            .id();
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        runner.advance_until_stack_empty();

        assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
        assert!(runner.state().players[0].mana_pool.is_empty());
        let untapped: Vec<_> = mountains
            .into_iter()
            .filter(|id| !runner.state().objects[id].tapped)
            .collect();
        assert_eq!(untapped.len(), mountain_count - 5);
        assert!(!runner.state().objects[&killian].tapped);
        if mountain_count == 6 {
            assert_eq!(runner.state().objects[&whip].zone, Zone::Hand);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            continue;
        }

        assert_eq!(runner.state().objects[&whip].zone, Zone::Exile);
        answer_dragonstorm_cast_offer(&mut runner, true);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(killian)],
            })
            .expect("target Killian with Water Whip");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode: Some(ConvokeMode::Waterbend),
            }
        ));
        assert_eq!(
            runner.state().pending_cast.as_ref().unwrap().cost,
            ManaCost::generic(3)
        );
        for mountain in untapped {
            let tap = activatable_mana_actions_for_player(runner.state(), P0)
                .into_iter()
                .find(|action| {
                    matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == mountain)
                })
                .expect("an untapped Mountain can fund waterbend");
            runner.act(tap).expect("tap Mountain for red mana");
        }
        if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            runner.act(GameAction::PassPriority).expect("pay waterbend");
        }
        assert!(runner.state().players[0].mana_pool.is_empty());
        assert!(!runner.state().objects[&killian].tapped);
        assert_eq!(runner.state().objects[&whip].zone, Zone::Stack);
        let spell = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == whip)
            .unwrap();
        assert_eq!(
            spell.ability().unwrap().targets,
            vec![TargetRef::Object(killian)]
        );
    }
}

/// CR 601.2c + CR 601.2h: Scapegoat may target zero creatures, then
/// sacrifice one to pay its required additional cost.
#[test]
fn breaching_dragonstorm_scapegoat_uses_first_payable_assignment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creatures: Vec<_> = (0..20)
        .map(|index| {
            scenario
                .add_creature(P0, &format!("Warrior {index}"), 1, 1)
                .id()
        })
        .collect();
    let hit = scenario
        .add_spell_to_library_top(P0, "Scapegoat", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .from_oracle_text(
            "As an additional cost to cast this spell, sacrifice a creature.\nReturn any number of target creatures you control to their owner's hand.",
        )
        .id();
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(storm).commit();
    let start = std::time::Instant::now();
    runner.advance_until_stack_empty();
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);

    answer_dragonstorm_cast_offer(&mut runner, true);
    let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Scapegoat must offer optional targets, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), creatures.len());
    assert!(target_slots.iter().all(|slot| slot.optional));
    runner
        .act(GameAction::SelectTargets {
            targets: Vec::new(),
        })
        .expect("announce zero Scapegoat targets");

    let WaitingFor::PayCost {
        player: P0,
        choices,
        count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Scapegoat must ask for one sacrifice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(creatures.iter().all(|id| choices.contains(id)));
    let sacrifice = creatures[0];
    runner
        .act(GameAction::SelectCards {
            cards: vec![sacrifice],
        })
        .expect("sacrifice one creature to cast Scapegoat");
    assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
    assert!(creatures[1..]
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
    assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
    let spell = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == hit)
        .unwrap();
    assert!(spell
        .ability()
        .expect("Scapegoat spell ability")
        .targets
        .is_empty());
}

/// CR 702.47a + CR 118.9d: having a splice option cannot make the host
/// spell's own required additional cost payable.
#[test]
fn breaching_dragonstorm_skips_call_for_blood_without_a_sacrifice() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature(P1, "Opposing Bear", 2, 2);
    scenario.add_real_card(P0, "Glacial Ray", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let hit = scenario.add_real_card(P0, "Call for Blood", Zone::Library, db);
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(storm).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

fn assert_dragonstorm_cast_target(runner: &GameRunner, hit: ObjectId, target: ObjectId) {
    assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
    let spell = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == hit)
        .expect("the exiled card is now a spell on the stack");
    assert_eq!(
        spell.ability().expect("targeted spell ability").targets,
        vec![TargetRef::Object(target)]
    );
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            actual_mana_spent: 0,
            ..
        }
    ));
    assert!(runner.state().players[0].mana_pool.is_empty());
}

/// CR 601.2c + CR 601.2f + CR 118.9d: targeting Killian makes the {1} branch free.
#[test]
fn breaching_dragonstorm_killian_reduces_caustic_exhale_additional_cost() {
    let (mut runner, hit, killian) =
        resolve_printed_dragonstorm("Caustic Exhale", Some("Killian, Ink Duelist"), false);
    answer_dragonstorm_cast_offer(&mut runner, true);
    assert_dragonstorm_cast_target(&runner, hit, killian.unwrap());
}

/// CR 118.9d + CR 608.2d: a free cast still requires a payable additional cost.
#[test]
fn breaching_dragonstorm_skips_caustic_exhale_without_a_payable_cost() {
    let (runner, hit, _) =
        resolve_printed_dragonstorm("Caustic Exhale", Some("Ornithopter"), false);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "a legal target alone must not make the additional cost payable: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

/// CR 107.3b + CR 608.2d: March cannot be offered if X=0 allows no target.
#[test]
fn breaching_dragonstorm_march_skips_offer_without_a_zero_value_target() {
    let (runner, hit, _) = resolve_printed_dragonstorm("March of Otherworldly Light", None, true);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "March at X=0 must skip the offer without a legal target: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

/// CR 107.3b + CR 601.2c: at X=0, March can target Ornithopter.
#[test]
fn breaching_dragonstorm_march_can_target_ornithopter() {
    let (mut runner, hit, ornithopter) =
        resolve_printed_dragonstorm("March of Otherworldly Light", Some("Ornithopter"), true);
    answer_dragonstorm_cast_offer(&mut runner, true);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: P0, .. }
        ),
        "accepting March must reach its optional exile cost: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("decline March's optional additional cost");
    assert_dragonstorm_cast_target(&runner, hit, ornithopter.unwrap());
}

/// CR 608.2g: a hit at the ceiling is cast during resolution without mana.
#[test]
fn breaching_dragonstorm_casts_an_accepted_hit_at_the_ceiling() {
    let (mut runner, hit) = resolve_dragonstorm_etb("Cityscape Leveler");
    assert!(runner.state().players[0].mana_pool.is_empty());
    answer_dragonstorm_cast_offer(&mut runner, true);
    assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
}

#[test]
fn breaching_dragonstorm_puts_a_declined_hit_at_the_ceiling_into_hand() {
    let (mut runner, hit) = resolve_dragonstorm_etb("Cityscape Leveler");
    answer_dragonstorm_cast_offer(&mut runner, false);
    assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
}

/// CR 709.3a: Fuss and Bother each qualify at their own mana value despite
/// the split card's combined mana value of nine.
#[test]
fn breaching_dragonstorm_offers_both_eligible_split_halves() {
    for (back_face, name) in [(false, "Fuss"), (true, "Bother")] {
        let (mut runner, hit) = resolve_dragonstorm_etb("Fuss");
        answer_dragonstorm_cast_offer(&mut runner, true);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == hit
            ),
            "expected a choice between split halves, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseModalFace { back_face })
            .expect("cast the chosen half");
        assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
        assert_eq!(runner.state().objects[&hit].name, name);
    }
}

/// R1 — CR 608.2c + CR 701.13a: declining the free cast puts the exiled card,
/// not the entering enchantment, into hand.
#[test]
fn breaching_dragonstorm_decline_puts_the_exiled_card_into_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (divination, land) = library_land_over_divination(&mut scenario, "Mountain");
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.cast(storm).decline_optional().resolve();

    // Reach guard: the loop ran and exiled the land above the hit.
    assert!(resolved(outcome.events(), EffectKind::ExileFromTopUntil));
    assert_eq!(outcome.zone_of(land), Zone::Exile);
    assert_eq!(
        outcome.zone_of(divination),
        Zone::Hand,
        "\"put that card into your hand\" names the exiled card"
    );
    assert_eq!(
        outcome.zone_of(storm),
        Zone::Battlefield,
        "the entering enchantment is not \"that card\""
    );
}

/// R2 — CR 608.2c + CR 701.13a: Belzenlok puts the exiled card into hand and
/// stays on the battlefield; the card's mana value 3 ends the process.
#[test]
fn demonlord_belzenlok_puts_the_exiled_card_into_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (divination, land) = library_land_over_divination(&mut scenario, "Swamp");
    let demon = scenario
        .add_creature_to_hand_from_oracle(P0, "Demonlord Belzenlok", 6, 6, DEMONLORD_BELZENLOK)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(demon).resolve();

    // Reach guard: the loop exiled the land, and the damage link ran.
    assert_eq!(outcome.zone_of(land), Zone::Exile);
    assert_eq!(outcome.life_delta(P0), -1);
    assert_eq!(
        outcome.zone_of(divination),
        Zone::Hand,
        "\"then put that card into your hand\" names the exiled card"
    );
    assert_eq!(
        outcome.zone_of(demon),
        Zone::Battlefield,
        "Belzenlok is not \"that card\""
    );
}

/// R3 — CR 608.2c + CR 614.1a: Transcendent Dragon's "exile it instead" puts the
/// spell it countered into exile, not its owner's graveyard (CR 701.6a).
#[test]
fn transcendent_dragon_exiles_the_spell_it_countered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let divination = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
        .with_mana_cost(ManaCost::zero())
        .id();
    let dragon = scenario
        .add_creature_to_hand_from_oracle(P0, "Transcendent Dragon", 4, 3, TRANSCENDENT_DRAGON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let mut pending = runner.cast(divination).commit();
    let outcome = pending.cast(dragon).target_objects(&[divination]).resolve();

    // Reach guard: the trigger countered Divination, which never resolved.
    assert!(countered(outcome.events(), divination));
    assert!(!resolved_from(
        outcome.events(),
        EffectKind::Draw,
        divination
    ));
    assert_eq!(
        outcome.zone_of(divination),
        Zone::Exile,
        "the countered spell is exiled instead of put into the graveyard"
    );
    assert_eq!(
        outcome.zone_of(dragon),
        Zone::Battlefield,
        "the entering Dragon is not \"it\""
    );
}

/// R5 — known-gap pin, not a correctness claim. By CR 608.2c the controller may
/// then cast the exiled spell free; the counter rider branch drops the
/// `ContinuationStep` tail that says so (`counter_exile_rider_runs_tail`), and
/// coverage reports the same tail as the `counter_exile_rider_tail_dropped`
/// resolver gap. This pins that the runtime agrees with that gap: with every
/// optional accepted, the cast is NOT offered. The change that makes the cast
/// run inverts this test. Precedent: `devious_cover_up_tail_is_parsed_but_inert`.
#[test]
fn transcendent_dragon_does_not_run_the_cast_coverage_reports_as_a_gap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let divination = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
        .with_mana_cost(ManaCost::zero())
        .id();
    let dragon = scenario
        .add_creature_to_hand_from_oracle(P0, "Transcendent Dragon", 4, 3, TRANSCENDENT_DRAGON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let mut pending = runner.cast(divination).commit();
    let outcome = pending
        .cast(dragon)
        .target_objects(&[divination])
        .accept_optional()
        .resolve();

    // Reach guard: the counter ran and its exile rider moved Divination.
    assert!(countered(outcome.events(), divination));
    assert_eq!(outcome.zone_of(divination), Zone::Exile);
    assert!(
        !moved(outcome.events(), divination, Zone::Exile, Zone::Stack),
        "the exiled spell is not cast"
    );
    assert!(!resolved(outcome.events(), EffectKind::CastFromZone));
    assert!(!resolved_from(
        outcome.events(),
        EffectKind::Draw,
        divination
    ));
    assert_eq!(outcome.zone_of(dragon), Zone::Battlefield);
}

/// R4 — CR 608.2n: accepting the free cast leaves the enchantment in play and
/// the cast spell resolves into its owner's graveyard.
#[test]
fn breaching_dragonstorm_accept_casts_the_exiled_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (divination, _land) = library_land_over_divination(&mut scenario, "Mountain");
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.cast(storm).accept_optional().resolve();

    // Reach guard: Divination left exile through the stack.
    assert!(moved(
        outcome.events(),
        divination,
        Zone::Exile,
        Zone::Stack
    ));
    assert_eq!(outcome.zone_of(storm), Zone::Battlefield);
    assert_eq!(outcome.zone_of(divination), Zone::Graveyard);
    assert_eq!(outcome.hand_drawn(P0), 2, "Divination drew two cards");
}

/// H1 — CR 609.3: with no nonland card in the library the loop exiles every
/// card and nothing is put into hand.
#[test]
fn breaching_dragonstorm_without_a_hit_puts_nothing_into_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lands: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_land_to_library_top(P0, "Mountain").id())
        .collect();
    let storm = add_dragonstorm(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.cast(storm).decline_optional().resolve();

    // Reach guard: the loop ran and exiled every land.
    assert!(resolved(outcome.events(), EffectKind::ExileFromTopUntil));
    for land in lands {
        assert_eq!(outcome.zone_of(land), Zone::Exile);
    }
    assert_eq!(outcome.zone_of(storm), Zone::Battlefield);
    assert_eq!(outcome.hand_drawn(P0), 0);
}

/// H2 — CR 101.2: a spell that can't be countered is not countered this way, so
/// the exile rider does not apply and the spell resolves.
#[test]
fn transcendent_dragon_cannot_counter_carnage_tyrant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tyrant = scenario
        .add_creature_to_hand_from_oracle(P0, "Carnage Tyrant", 7, 6, CARNAGE_TYRANT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let dragon = scenario
        .add_creature_to_hand_from_oracle(P0, "Transcendent Dragon", 4, 3, TRANSCENDENT_DRAGON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let mut pending = runner.cast(tyrant).commit();
    let outcome = pending.cast(dragon).target_objects(&[tyrant]).resolve();

    // Reach guard: the counter instruction ran.
    assert!(resolved(outcome.events(), EffectKind::Counter));
    assert!(!countered(outcome.events(), tyrant));
    assert_eq!(outcome.zone_of(tyrant), Zone::Battlefield);
    assert_eq!(outcome.zone_of(dragon), Zone::Battlefield);
}
