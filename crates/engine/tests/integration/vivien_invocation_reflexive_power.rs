//! CR 120.2b + CR 120.3f + CR 603.12 + CR 603.3d + CR 608.2h: Vivien's
//! Invocation's reflexive trigger pins BOTH the damage dealer (`DamageSource::Referent`)
//! and its power query (`ObjectScope::SpecificObject`) to the creature put onto
//! the battlefield by Dig — so source identity, deathtouch, lifelink, and LKI
//! after departure all come from that entering creature, not the sorcery spell.

use std::collections::HashSet;

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    DamageSource, Effect, ObjectScope, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Vivien's Invocation, verbatim from Scryfall.
const VIVIEN: &str = "Look at the top seven cards of your library. You may put a creature card \
from among them onto the battlefield. Put the rest on the bottom of your library in a random \
order. When a creature is put onto the battlefield this way, it deals damage equal to its power \
to target creature an opponent controls.";

/// Vampire Nighthawk, verbatim from Scryfall.
const VAMPIRE_NIGHTHAWK_ORACLE: &str = "Flying\n\
Deathtouch (Any amount of damage this deals to a creature is enough to destroy it.)\n\
Lifelink (Damage dealt by this creature also causes you to gain that much life.)";

/// Murder, verbatim from Scryfall.
const MURDER_ORACLE: &str = "Destroy target creature.";

/// Torpor Orb, verbatim from Scryfall.
const TORPOR_ORB_ORACLE: &str = "Creatures entering don't cause abilities to trigger.";

/// Craterhoof Behemoth, verbatim from Scryfall.
const CRATERHOOF_BEHEMOTH_ORACLE: &str = "Haste\n\
When this creature enters, creatures you control gain trample and get +X/+X until end of turn, where X is the number of creatures you control.";

/// Colossal Dreadmaw, verbatim from Scryfall.
const COLOSSAL_DREADMAW_ORACLE: &str = "Trample";

/// Elesh Norn, Grand Cenobite, verbatim from Scryfall.
const ELESH_NORN_ORACLE: &str = "Vigilance\n\
Other creatures you control get +2/+2.\n\
Creatures your opponents control get -2/-2.";

struct VivienFixture {
    runner: GameRunner,
    vivien: ObjectId,
    nighthawk: ObjectId,
    baloth: ObjectId,
    hill_giant: ObjectId,
    murder: Option<ObjectId>,
}

#[derive(Debug, Default)]
struct VivienDrive {
    dig_choices: usize,
    target_prompts: usize,
    reflexive_on_stack: usize,
    offered_targets: Vec<TargetRef>,
    damage_events: Vec<(ObjectId, TargetRef, u32)>,
}

fn build_vivien_fixture(include_murder: bool) -> VivienFixture {
    build_vivien_fixture_with_torpor_orb(include_murder, false)
}

fn build_vivien_fixture_with_torpor_orb(include_murder: bool, torpor_orb: bool) -> VivienFixture {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    if torpor_orb {
        scenario.add_artifact_from_oracle(P1, "Torpor Orb", TORPOR_ORB_ORACLE);
    }

    let vivien = scenario
        .add_spell_to_hand_from_oracle(P0, "Vivien's Invocation", false, VIVIEN)
        .id();
    let murder = include_murder.then(|| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
            .id()
    });

    // Top 7 cards of P0's library: six Forests plus Vampire Nighthawk (2/3
    // Flying, Deathtouch, Lifelink).
    for _ in 0..6 {
        scenario.add_land_to_library_top(P0, "Forest");
    }
    let nighthawk = scenario
        .add_creature_to_library_top(P0, "Vampire Nighthawk", 2, 3)
        .with_subtypes(vec!["Vampire", "Shaman"])
        .from_oracle_text_with_keywords(
            &["Flying", "Deathtouch", "Lifelink"],
            VAMPIRE_NIGHTHAWK_ORACLE,
        )
        .id();

    // P0 controls Rumbling Baloth (4/4 — must NOT be legal for "an opponent controls").
    let baloth = scenario
        .add_creature(P0, "Rumbling Baloth", 4, 4)
        .with_subtypes(vec!["Beast"])
        .id();
    // P1 controls Hill Giant (3/3 — power 3 != 2, toughness 3 > 2 so only
    // deathtouch from Vampire Nighthawk destroys it on 2 damage) and a vanilla
    // Grizzly Bears so target selection offers more than one legal opponent
    // creature.
    let hill_giant = scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id();
    let _bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    VivienFixture {
        runner: scenario.build(),
        vivien,
        nighthawk,
        baloth,
        hill_giant,
        murder,
    }
}

fn record_events(out: &mut VivienDrive, events: &[GameEvent]) {
    for event in events {
        if let GameEvent::DamageDealt {
            source_id,
            target,
            amount,
            ..
        } = event
        {
            out.damage_events
                .push((*source_id, target.clone(), *amount));
        }
    }
}

fn record_reflexive_stack_entries(
    runner: &GameRunner,
    vivien: ObjectId,
    seen: &mut HashSet<ObjectId>,
    out: &mut VivienDrive,
) {
    for entry in &runner.state().stack {
        if matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if source_id == vivien
        ) && seen.insert(entry.id)
        {
            out.reflexive_on_stack += 1;
        }
    }
}

/// CR 603.12 + CR 603.3d + CR 120.2b: the printed reflexive announces its own
/// target when the trigger is put on the stack, binds `damage_source` to the
/// entering permanent (`DamageSource::Referent`), and reads its anaphoric power.
#[test]
fn vivien_invocation_printed_reflexive_keeps_its_target() {
    let parsed = parse_oracle_text(
        VIVIEN,
        "Vivien's Invocation",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let spell_ability = parsed.abilities.first().expect("one spell ability");
    assert!(
        matches!(spell_ability.effect.as_ref(), Effect::Dig { .. }),
        "reach guard: the reflexive rides the Dig"
    );
    let reflexive = spell_ability
        .sub_ability
        .as_ref()
        .expect("reflexive clause");
    assert!(
        matches!(
            reflexive.effect.as_ref(),
            Effect::DealDamage {
                target: TargetFilter::Typed(_),
                damage_source: Some(DamageSource::Referent { object: None }),
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Anaphoric,
                        ..
                    }
                },
                ..
            }
        ),
        "expected DealDamage with typed target, Referent damage_source, and Power{{Anaphoric}}, got {:?}",
        reflexive.effect
    );
}

/// CR 120.2b + CR 120.3f + CR 603.12 + CR 603.3 + CR 702.2b + CR 702.15a:
/// Casting Vivien's Invocation through the full public pipeline and putting
/// Vampire Nighthawk (2/3 Deathtouch/Lifelink) onto the battlefield via Dig
/// creates a reflexive trigger that offers opponent's creatures (Hill Giant
/// 3/3 and Grizzly Bears, NOT P0's Rumbling Baloth) through normal pending-
/// trigger placement. Choosing Hill Giant, Vampire Nighthawk deals 2 damage
/// (its power), destroying Hill Giant via deathtouch and gaining P0 2 life via
/// lifelink.
#[test]
fn vivien_invocation_reflexive_trigger_deals_entering_creatures_power() {
    let mut fx = build_vivien_fixture(false);
    let life_before = fx.runner.life(P0);
    let mut out = VivienDrive::default();
    let mut seen_reflexives = HashSet::new();

    let card_id = fx.runner.state().objects[&fx.vivien].card_id;
    let res = fx
        .runner
        .act(GameAction::CastSpell {
            object_id: fx.vivien,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Vivien's Invocation");
    record_events(&mut out, &res.events);

    for _ in 0..32 {
        record_reflexive_stack_entries(&fx.runner, fx.vivien, &mut seen_reflexives, &mut out);
        match fx.runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(
                    cards.contains(&fx.nighthawk),
                    "Vampire Nighthawk must be among the top 7 cards looked at"
                );
                out.dig_choices += 1;
                let res = fx
                    .runner
                    .act(GameAction::SelectCards {
                        cards: vec![fx.nighthawk],
                    })
                    .expect("put Vampire Nighthawk onto the battlefield");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1);
                out.target_prompts += 1;
                out.offered_targets = target_slots[0].legal_targets.clone();
                assert!(
                    out.offered_targets
                        .contains(&TargetRef::Object(fx.hill_giant)),
                    "opponent's Hill Giant must be a legal target: {:?}",
                    out.offered_targets
                );
                assert!(
                    !out.offered_targets.contains(&TargetRef::Object(fx.baloth)),
                    "P0's own Rumbling Baloth must not be a legal target: {:?}",
                    out.offered_targets
                );
                let res = fx
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(fx.hill_giant)),
                    })
                    .expect("choose Hill Giant for the reflexive trigger");
                record_events(&mut out, &res.events);
            }
            WaitingFor::Priority { .. } if fx.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }

    assert!(fx.runner.state().stack.is_empty());
    assert!(matches!(
        fx.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(out.dig_choices, 1, "reach guard: DigChoice opened");
    assert_eq!(
        out.target_prompts, 1,
        "reach guard: reflexive prompted its legal opponent targets"
    );
    assert_eq!(out.reflexive_on_stack, 1, "one reflexive reached the stack");
    assert!(
        out.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx.nighthawk && *tgt == TargetRef::Object(fx.hill_giant) && *amt == 2
        }),
        "Vampire Nighthawk (not Vivien's Invocation) must deal 2 damage to Hill Giant; got {:?}",
        out.damage_events
    );
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].zone,
        Zone::Graveyard,
        "CR 702.2b + CR 704.5h: 2 deathtouch damage from Vampire Nighthawk destroys 3/3 Hill Giant"
    );
    assert_eq!(
        fx.runner.life(P0),
        life_before + 2,
        "CR 120.3f + CR 702.15a: Vampire Nighthawk's lifelink gains P0 2 life"
    );
    assert_eq!(
        fx.runner.state().objects[&fx.nighthawk].zone,
        Zone::Battlefield
    );
    assert_eq!(
        fx.runner.state().objects[&fx.nighthawk].damage_marked(Reader::Outside),
        0,
        "entering creature deals the damage and takes none"
    );
}

/// CR 603.3b + CR 603.12 + CR 608.2n: Vivien's Invocation's reflexive trigger
/// and Craterhoof Behemoth's enters trigger fire during the same resolution and
/// share one OrderTriggers choice. Putting the reflexive on top deals 5 damage
/// before Craterhoof's +1/+1 pump, leaving Colossal Dreadmaw alive with 5
/// damage; putting Craterhoof's pump on top makes the reflexive deal 6 damage
/// and destroys Dreadmaw.
#[test]
fn vivien_invocation_reflexive_is_ordered_with_the_entering_creatures_etb_trigger() {
    for reflexive_resolves_first in [true, false] {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let vivien = scenario
            .add_spell_to_hand_from_oracle(P0, "Vivien's Invocation", false, VIVIEN)
            .id();
        for _ in 0..6 {
            scenario.add_land_to_library_top(P0, "Forest");
        }
        let craterhoof = scenario
            .add_creature_to_library_top(P0, "Craterhoof Behemoth", 5, 5)
            .with_subtypes(vec!["Beast"])
            .from_oracle_text(CRATERHOOF_BEHEMOTH_ORACLE)
            .id();
        let dreadmaw = scenario
            .add_creature(P1, "Colossal Dreadmaw", 6, 6)
            .with_subtypes(vec!["Dinosaur"])
            .from_oracle_text(COLOSSAL_DREADMAW_ORACLE)
            .id();
        let _bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        let mut out = VivienDrive::default();
        let mut ordered = false;
        let mut target_prompted = false;

        let card_id = runner.state().objects[&vivien].card_id;
        let res = runner
            .act(GameAction::CastSpell {
                object_id: vivien,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Vivien's Invocation");
        record_events(&mut out, &res.events);

        for _ in 0..80 {
            match runner.state().waiting_for.clone() {
                WaitingFor::DigChoice { cards, .. } => {
                    assert!(cards.contains(&craterhoof));
                    let res = runner
                        .act(GameAction::SelectCards {
                            cards: vec![craterhoof],
                        })
                        .expect("put Craterhoof Behemoth onto the battlefield");
                    record_events(&mut out, &res.events);
                }
                WaitingFor::OrderTriggers { player, triggers } => {
                    assert!(!ordered, "both triggers share one ordering choice");
                    assert_eq!(player, P0);
                    assert_eq!(triggers.len(), 2);
                    let vivien_idx = triggers
                        .iter()
                        .position(|trigger| trigger.source_id == vivien)
                        .expect("Vivien's reflexive is in the ordering choice");
                    let craterhoof_idx = triggers
                        .iter()
                        .position(|trigger| trigger.source_id == craterhoof)
                        .expect("Craterhoof's enters trigger is in the ordering choice");
                    ordered = true;
                    // Position 0 is the bottom of the stack; the top trigger resolves first.
                    let order = if reflexive_resolves_first {
                        vec![craterhoof_idx, vivien_idx]
                    } else {
                        vec![vivien_idx, craterhoof_idx]
                    };
                    let res = runner
                        .act(GameAction::OrderTriggers { order })
                        .expect("choose the trigger order");
                    record_events(&mut out, &res.events);
                }
                WaitingFor::TriggerTargetSelection {
                    target_slots,
                    source_id,
                    ..
                } => {
                    assert_eq!(source_id, Some(vivien));
                    assert_eq!(target_slots.len(), 1);
                    assert!(target_slots[0]
                        .legal_targets
                        .contains(&TargetRef::Object(dreadmaw)));
                    target_prompted = true;
                    let res = runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(dreadmaw)),
                        })
                        .expect("choose Colossal Dreadmaw for Vivien's reflexive");
                    record_events(&mut out, &res.events);
                }
                WaitingFor::Priority { .. } => {
                    if ordered && runner.state().stack.is_empty() {
                        break;
                    }
                    let res = runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority");
                    record_events(&mut out, &res.events);
                }
                other => panic!(
                    "unexpected waiting state (reflexive first: {reflexive_resolves_first}): {other:?}"
                ),
            }
        }

        assert!(
            ordered,
            "reach guard: Vivien's reflexive shared the ordering choice"
        );
        assert!(
            target_prompted,
            "reach guard: the reflexive asked for its target after ordering"
        );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let expected_damage = if reflexive_resolves_first { 5 } else { 6 };
        assert!(
            out.damage_events.iter().any(|(src, tgt, amt)| {
                *src == craterhoof && *tgt == TargetRef::Object(dreadmaw) && *amt == expected_damage
            }),
            "Craterhoof must deal {expected_damage} damage (reflexive first: {reflexive_resolves_first}); got {:?}",
            out.damage_events
        );
        assert_eq!(
            runner.state().objects[&craterhoof].power(Reader::Outside),
            Some(6),
            "Craterhoof's pump resolved in both orderings"
        );
        if reflexive_resolves_first {
            assert_eq!(runner.state().objects[&dreadmaw].zone, Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&dreadmaw].damage_marked(Reader::Outside),
                5
            );
        } else {
            assert_eq!(runner.state().objects[&dreadmaw].zone, Zone::Graveyard);
        }
    }
}

/// CR 117.5 + CR 603.3d + CR 704.5f: Vivien's Invocation puts Elesh Norn,
/// Grand Cenobite onto the battlefield while the opponent controls only a
/// 2/2 Grizzly Bears. Elesh Norn's -2/-2 makes the Bears a 0/0, so state-based
/// actions remove it before the reflexive trigger is put on the stack. The
/// reflexive has no legal target and is removed; the Bears reaches the
/// graveyard without ever opening a target prompt.
#[test]
fn vivien_invocation_elesh_norn_kills_only_target_before_target_prompt() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let vivien = scenario
        .add_spell_to_hand_from_oracle(P0, "Vivien's Invocation", false, VIVIEN)
        .id();
    for _ in 0..6 {
        scenario.add_land_to_library_top(P0, "Forest");
    }
    let elesh_norn = scenario
        .add_creature_to_library_top(P0, "Elesh Norn, Grand Cenobite", 4, 7)
        .with_subtypes(vec!["Praetor"])
        .from_oracle_text(ELESH_NORN_ORACLE)
        .id();
    let bears = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let mut runner = scenario.build();
    let mut out = VivienDrive::default();
    let mut seen_reflexives = HashSet::new();

    let card_id = runner.state().objects[&vivien].card_id;
    let res = runner
        .act(GameAction::CastSpell {
            object_id: vivien,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Vivien's Invocation");
    record_events(&mut out, &res.events);

    for _ in 0..32 {
        record_reflexive_stack_entries(&runner, vivien, &mut seen_reflexives, &mut out);
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&elesh_norn));
                let res = runner
                    .act(GameAction::SelectCards {
                        cards: vec![elesh_norn],
                    })
                    .expect("put Elesh Norn, Grand Cenobite onto the battlefield");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                panic!(
                    "CR 117.5 + CR 603.3d: no target prompt may open after SBAs remove the Bears"
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let res = runner.act(GameAction::PassPriority).expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&elesh_norn].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "CR 704.5f: Elesh Norn's -2/-2 sends the 2/2 Bears to the graveyard"
    );
    assert_eq!(
        out.reflexive_on_stack, 0,
        "CR 603.3d: the reflexive has no legal target and is never put on the stack"
    );
    assert!(out.damage_events.is_empty());
}

/// CR 603.12 + CR 608.2c: Declining to put a creature onto the battlefield in
/// Vivien's Invocation's Dig creates no reflexive trigger and prompts no targets.
#[test]
fn vivien_invocation_declined_dig_creates_no_reflexive_trigger() {
    let mut fx = build_vivien_fixture(false);
    let life_before = fx.runner.life(P0);
    let mut out = VivienDrive::default();
    let mut seen_reflexives = HashSet::new();

    let card_id = fx.runner.state().objects[&fx.vivien].card_id;
    let res = fx
        .runner
        .act(GameAction::CastSpell {
            object_id: fx.vivien,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Vivien's Invocation");
    record_events(&mut out, &res.events);

    for _ in 0..32 {
        record_reflexive_stack_entries(&fx.runner, fx.vivien, &mut seen_reflexives, &mut out);
        match fx.runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&fx.nighthawk));
                out.dig_choices += 1;
                let res = fx
                    .runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("decline to put a creature onto the battlefield");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                panic!("declining Dig must not create a reflexive trigger target prompt");
            }
            WaitingFor::Priority { .. } if fx.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }

    assert!(fx.runner.state().stack.is_empty());
    assert_eq!(out.dig_choices, 1, "reach guard: DigChoice opened");
    assert_eq!(out.target_prompts, 0);
    assert_eq!(out.reflexive_on_stack, 0);
    assert!(out.damage_events.is_empty());
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].zone,
        Zone::Battlefield
    );
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(fx.runner.life(P0), life_before);
}

/// CR 101.2 + CR 603.6a + CR 603.12: Vivien's Invocation's "When a creature is
/// put onto the battlefield this way" reflexive is an enters-the-battlefield
/// triggered ability caused by that entering creature, so Torpor Orb stops it
/// from being created: Vampire Nighthawk still enters, but there is no reflexive
/// trigger, no target prompt, and no damage.
#[test]
fn vivien_invocation_reflexive_is_suppressed_by_torpor_orb() {
    let mut fx = build_vivien_fixture_with_torpor_orb(false, true);
    let life_before = fx.runner.life(P0);
    let hill_giant_controller = fx.runner.state().objects[&fx.hill_giant].controller;
    let mut out = VivienDrive::default();
    let mut seen_reflexives = HashSet::new();

    let card_id = fx.runner.state().objects[&fx.vivien].card_id;
    let res = fx
        .runner
        .act(GameAction::CastSpell {
            object_id: fx.vivien,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Vivien's Invocation");
    record_events(&mut out, &res.events);

    for _ in 0..32 {
        record_reflexive_stack_entries(&fx.runner, fx.vivien, &mut seen_reflexives, &mut out);
        match fx.runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&fx.nighthawk));
                out.dig_choices += 1;
                let res = fx
                    .runner
                    .act(GameAction::SelectCards {
                        cards: vec![fx.nighthawk],
                    })
                    .expect("put Vampire Nighthawk onto the battlefield");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                out.target_prompts += 1;
                panic!("Torpor Orb must suppress the reflexive trigger's target prompt");
            }
            WaitingFor::Priority { .. } if fx.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }

    assert_eq!(hill_giant_controller, P1);
    assert!(fx.runner.state().stack.is_empty());
    assert_eq!(out.dig_choices, 1, "reach guard: DigChoice opened");
    assert_eq!(
        out.target_prompts, 0,
        "CR 101.2: Torpor Orb suppresses the reflexive target prompt"
    );
    assert_eq!(
        out.reflexive_on_stack, 0,
        "CR 101.2: Torpor Orb suppresses the reflexive trigger"
    );
    assert!(out.damage_events.is_empty());
    assert_eq!(
        fx.runner.state().objects[&fx.nighthawk].zone,
        Zone::Battlefield,
        "Vivien's Invocation still puts Vampire Nighthawk onto the battlefield"
    );
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].zone,
        Zone::Battlefield
    );
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(fx.runner.life(P0), life_before);
}

/// CR 608.2h + CR 400.7 (Vivien's Invocation 2018-07-13 ruling): If the creature
/// put onto the battlefield leaves the battlefield before the reflexive trigger
/// resolves, its last known information on the battlefield still determines its
/// power (2), source identity, deathtouch, and lifelink.
#[test]
fn vivien_invocation_entering_creature_leaves_before_reflexive_uses_lki() {
    let mut fx = build_vivien_fixture(true);
    let murder = fx.murder.expect("Murder in hand");
    let life_before = fx.runner.life(P0);
    let mut out = VivienDrive::default();
    let mut seen_reflexives = HashSet::new();
    let mut murder_cast = false;
    let mut verified_departed_before_reflexive = false;

    let vivien_card_id = fx.runner.state().objects[&fx.vivien].card_id;
    let res = fx
        .runner
        .act(GameAction::CastSpell {
            object_id: fx.vivien,
            card_id: vivien_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Vivien's Invocation");
    record_events(&mut out, &res.events);

    for _ in 0..40 {
        record_reflexive_stack_entries(&fx.runner, fx.vivien, &mut seen_reflexives, &mut out);
        match fx.runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { .. } => {
                out.dig_choices += 1;
                let res = fx
                    .runner
                    .act(GameAction::SelectCards {
                        cards: vec![fx.nighthawk],
                    })
                    .expect("put Vampire Nighthawk onto the battlefield");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                out.target_prompts += 1;
                let res = fx
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(fx.hill_giant)),
                    })
                    .expect("choose Hill Giant for reflexive trigger");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TargetSelection { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(fx.nighthawk)),
                    })
                    .expect("target Vampire Nighthawk with Murder");
                record_events(&mut out, &res.events);
            }
            WaitingFor::Priority { player }
                if player == P0 && out.reflexive_on_stack == 1 && !murder_cast =>
            {
                murder_cast = true;
                let murder_card_id = fx.runner.state().objects[&murder].card_id;
                let res = fx
                    .runner
                    .act(GameAction::CastSpell {
                        object_id: murder,
                        card_id: murder_card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("cast Murder in response to reflexive trigger");
                record_events(&mut out, &res.events);
            }
            WaitingFor::Priority { .. } if fx.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                if murder_cast
                    && fx.runner.state().objects[&fx.nighthawk].zone == Zone::Graveyard
                    && !fx.runner.state().stack.is_empty()
                {
                    verified_departed_before_reflexive = true;
                }
                let res = fx
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }

    assert!(fx.runner.state().stack.is_empty());
    assert!(murder_cast, "reach guard: Murder was cast in response");
    assert!(
        verified_departed_before_reflexive,
        "reach guard: Vampire Nighthawk reached graveyard while reflexive was still on stack"
    );
    assert_eq!(
        fx.runner.state().objects[&fx.nighthawk].zone,
        Zone::Graveyard
    );
    assert!(
        out.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx.nighthawk && *tgt == TargetRef::Object(fx.hill_giant) && *amt == 2
        }),
        "LKI Vampire Nighthawk must still deal 2 damage to Hill Giant; got {:?}",
        out.damage_events
    );
    assert_eq!(
        fx.runner.state().objects[&fx.hill_giant].zone,
        Zone::Graveyard,
        "CR 608.2h + CR 702.2b: LKI deathtouch still destroys 3/3 Hill Giant"
    );
    assert_eq!(
        fx.runner.life(P0),
        life_before + 2,
        "CR 608.2h + CR 120.3f: LKI lifelink still gains P0 2 life"
    );
}
