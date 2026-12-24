//! A card returned to the battlefield "attached to" a host that the
//! instruction's own words name, while the instruction's targets are the
//! returned cards themselves.
//!
//! Unfinished Business: "Return target creature card from your graveyard to the
//! battlefield, then return up to two target Aura and/or Equipment cards from
//! your graveyard to the battlefield attached to that creature. (If the Auras
//! can't enchant that creature, they remain in your graveyard.)" The host is
//! the object the first instruction put onto the battlefield (CR 608.2c).
//!
//! Mantle of the Ancients: "Enchant creature you control / When this Aura
//! enters, return any number of target Aura and/or Equipment cards from your
//! graveyard to the battlefield attached to enchanted creature. / Enchanted
//! creature gets +1/+1 for each Aura and Equipment attached to it." The host is
//! the creature Mantle is attached to as the ability resolves, or the last
//! permanent it was attached to (rulings 2008-08-01); it is not a target
//! (CR 115.10a).
//!
//! CR 303.4i: an Aura put onto the battlefield attached to an object it can't
//! legally enchant, or to an undefined object, remains in its zone. CR 301.5e:
//! an Equipment in that case enters the battlefield unattached.
//!
//! Every card is a real printed card loaded from the integration fixture; the
//! Oracle text of each is quoted beside the row that uses it. Grizzly Bears and
//! Hill Giant are rules-text-free bodies; Bonesplitter is "Equipped creature
//! gets +2/+0. / Equip {1}"; Holy Strength is "Enchant creature / Enchanted
//! creature gets +1/+2."; Plains are library filler for the draws.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

/// A main-phase board with plenty of white, black and blue mana and two
/// Plains in the library for the draws of Cremate and Aura Finesse.
fn scenario() -> GameScenario {
    let db = shared_card_db().expect("these rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana(ManaType::White, 8);
    pool.extend(mana(ManaType::Black, 4));
    pool.extend(mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P0, pool);
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario
}

fn card(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("these rows need the integration card fixture");
    scenario.add_real_card(P0, name, zone, db)
}

/// Pass priority until the stack is empty or a prompt other than priority
/// opens, keeping every event.
fn settle(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is legal");
                events.extend(result.events);
            }
            _ => return,
        }
    }
    panic!(
        "priority never settled; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// Answer an open target prompt slot by slot: each slot takes the first of
/// `picks` it offers that is not chosen yet, else declines. Every pick must be
/// offered and chosen. Returns the legal set of every slot that was offered, in
/// order. Stops when the prompt closes and does not pass priority.
fn answer_targets(runner: &mut GameRunner, picks: &[ObjectId]) -> Vec<Vec<TargetRef>> {
    let mut offered = Vec::new();
    let mut chosen: Vec<ObjectId> = Vec::new();
    for _ in 0..16 {
        let (slots, current) = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => (target_slots.clone(), selection.current_slot),
            _ => {
                assert_eq!(
                    chosen.len(),
                    picks.len(),
                    "every pick must be offered and chosen; picks = {picks:?}, slots = {offered:?}"
                );
                return offered;
            }
        };
        let legal = slots[current].legal_targets.clone();
        let pick = picks
            .iter()
            .copied()
            .find(|id| !chosen.contains(id) && legal.contains(&TargetRef::Object(*id)));
        offered.push(legal);
        if let Some(id) = pick {
            chosen.push(id);
        }
        runner
            .act(GameAction::ChooseTarget {
                target: pick.map(TargetRef::Object),
            })
            .expect("the target prompt accepts the answer");
    }
    panic!(
        "the target prompt never closed; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish without another prompt; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// CR 303.4i: the card remained in its zone. A final-zone check alone would also
/// pass for an Aura that entered and was put into the graveyard by CR 704.5m.
fn assert_never_entered(events: &[GameEvent], id: ObjectId, label: &str) {
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if *object_id == id
        )),
        "{label} must never enter the battlefield"
    );
}

fn attached_to(runner: &GameRunner, id: ObjectId) -> Option<AttachTarget> {
    runner.state().objects[&id].attached_to
}

fn assert_on(runner: &GameRunner, attachment: ObjectId, host: ObjectId, label: &str) {
    assert_eq!(
        zone(runner, attachment),
        Zone::Battlefield,
        "{label} is on the battlefield"
    );
    assert_eq!(
        attached_to(runner, attachment),
        Some(AttachTarget::Object(host)),
        "{label} is attached to the named host"
    );
}

fn assert_unattached_on_battlefield(runner: &GameRunner, id: ObjectId, label: &str) {
    assert_eq!(
        zone(runner, id),
        Zone::Battlefield,
        "{label} is on the battlefield"
    );
    assert_eq!(attached_to(runner, id), None, "{label} entered unattached");
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

/// Cast Unfinished Business with `targets` (the creature card first, then the
/// Aura and/or Equipment cards in order) and leave it on the stack.
fn commit_unfinished_business(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    runner.cast(spell).target_objects(targets).commit();
}

// ---------------------------------------------------------------------------
// Unfinished Business
// ---------------------------------------------------------------------------

/// CR 608.2c: "that creature" is the creature the first instruction returned.
/// Holy Strength and Bonesplitter both enter attached to it; a creature already
/// on the battlefield gets nothing.
#[test]
fn unfinished_business_attaches_aura_and_equipment_to_the_returned_creature() {
    let mut scenario = scenario();
    let bystander = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, holy, splitter]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(
        zone(&runner, bears),
        Zone::Battlefield,
        "the creature returns"
    );
    assert_on(&runner, holy, bears, "Holy Strength");
    assert_on(&runner, splitter, bears, "Bonesplitter");
    // Grizzly Bears 2/2, +1/+2 from Holy Strength, +2/+0 from Bonesplitter.
    assert_eq!(pt(&runner, bears), (Some(5), Some(4)));
    assert!(
        runner.state().objects[&bystander].attachments.is_empty(),
        "the creature already on the battlefield gets nothing"
    );
}

/// CR 303.4i + CR 702.16c: Black Knight ("First strike / Protection from
/// white") can't be enchanted by white Holy Strength, so it stays in the
/// graveyard; colorless Bonesplitter still equips the returned Knight.
#[test]
fn unfinished_business_illegal_aura_stays_and_equipment_still_attaches() {
    let mut scenario = scenario();
    let knight = card(&mut scenario, "Black Knight", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[knight, holy, splitter]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, knight), Zone::Battlefield);
    assert_eq!(
        zone(&runner, holy),
        Zone::Graveyard,
        "an Aura that can't enchant that creature remains in the graveyard"
    );
    assert_never_entered(&events, holy, "Holy Strength");
    assert_on(&runner, splitter, knight, "Bonesplitter");
}

/// CR 115.6: with no Aura or Equipment chosen, the creature returns and nothing
/// else moves: another Aura card and another creature card stay put.
#[test]
fn unfinished_business_with_only_the_creature_target_returns_only_it() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let giant = card(&mut scenario, "Hill Giant", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield, "reach: it returns");
    assert_eq!(zone(&runner, giant), Zone::Graveyard);
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
}

/// CR 301.5e + CR 702.16d: Tel-Jilad Chosen ("Protection from artifacts") can't
/// be equipped by Lizard Blades ("Double strike / Equipped creature has double
/// strike. / Reconfigure {2}"), so the Blades enter unattached and stay a
/// creature (CR 702.151b). Holy Strength enchants the Chosen. The Blades are
/// the FIRST Aura/Equipment target: the instruction's own targets are the
/// cards being returned, never the host.
#[test]
fn unfinished_business_equipment_that_cannot_equip_enters_unattached() {
    let mut scenario = scenario();
    let chosen = card(&mut scenario, "Tel-Jilad Chosen", Zone::Graveyard);
    let blades = card(&mut scenario, "Lizard Blades", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[chosen, blades, holy]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, chosen), Zone::Battlefield);
    assert_unattached_on_battlefield(&runner, blades, "Lizard Blades");
    assert!(
        runner.state().objects[&blades]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "unattached Lizard Blades is still a creature"
    );
    assert_on(&runner, holy, chosen, "Holy Strength");
    assert_ne!(
        attached_to(&runner, holy),
        Some(AttachTarget::Object(blades)),
        "Holy Strength is not re-homed onto the first returned card"
    );
}

/// CR 303.4i + CR 301.5e: Grafdigger's Cage ("Creature cards in graveyards and
/// libraries can't enter the battlefield. / Players can't cast spells from
/// graveyards or libraries.") keeps the creature card in the graveyard, so
/// "that creature" is undefined: Holy Strength remains in the graveyard with
/// no host prompt (the creature on the battlefield is not offered), and
/// Bonesplitter enters unattached.
#[test]
fn unfinished_business_undefined_host_keeps_aura_and_unattaches_equipment() {
    let mut scenario = scenario();
    card(&mut scenario, "Grafdigger's Cage", Zone::Battlefield);
    let bystander = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, holy, splitter]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard, "the Cage stops it");
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_never_entered(&events, holy, "Holy Strength");
    assert_unattached_on_battlefield(&runner, splitter, "Bonesplitter");
    assert!(runner.state().objects[&bystander].attachments.is_empty());
}

/// CR 303.4i + CR 301.5e: Containment Priest ("Flash / If a nontoken creature
/// would enter and it wasn't cast, exile it instead.") exiles the creature card
/// the first instruction moved, so it never arrives and "that creature" is
/// undefined: Holy Strength remains in the graveyard with no host prompt, and
/// Bonesplitter enters unattached.
#[test]
fn unfinished_business_replaced_creature_entry_keeps_aura_and_unattaches_equipment() {
    let mut scenario = scenario();
    let priest = card(&mut scenario, "Containment Priest", Zone::Battlefield);
    let bystander = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, holy, splitter]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Exile, "the Priest exiles it");
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_unattached_on_battlefield(&runner, splitter, "Bonesplitter");
    assert!(runner.state().objects[&bystander].attachments.is_empty());
    assert!(runner.state().objects[&priest].attachments.is_empty());
}

/// CR 608.2b: Cremate ("Exile target card from a graveyard. / Draw a card.")
/// exiles the creature card in response. That instruction's only target is
/// illegal, so it returns nothing: in particular not the other creature card in
/// the graveyard. "That creature" is then undefined (CR 303.4i, CR 301.5e).
#[test]
fn unfinished_business_illegal_creature_target_returns_nothing_in_its_place() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let giant = card(&mut scenario, "Hill Giant", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let cremate = card(&mut scenario, "Cremate", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, holy, splitter]);
    runner.cast(cremate).target_object(bears).commit();
    settle(&mut runner, &mut events);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "no untargeted pick replaces the illegal target"
    );
    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Exile);
    assert_eq!(
        zone(&runner, giant),
        Zone::Graveyard,
        "the other creature card does not move"
    );
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_unattached_on_battlefield(&runner, splitter, "reach: Bonesplitter");
}

/// CR 303.4i: with only an Aura chosen and the host undefined (Grafdigger's
/// Cage), the Aura instruction moves nothing and the spell still completes.
#[test]
fn unfinished_business_only_aura_with_undefined_host_completes() {
    let mut scenario = scenario();
    card(&mut scenario, "Grafdigger's Cage", Zone::Battlefield);
    card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, holy]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    let resolved = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::ChangeZone,
                    source_id,
                    ..
                } if *source_id == spell
            )
        })
        .count();
    assert_eq!(
        resolved, 2,
        "reach: both return instructions resolved, the Aura one included"
    );
}

/// Voice of All: "Flying / As this creature enters, choose a color. / This
/// creature has protection from the chosen color." The first instruction
/// pauses on the color choice; the host survives the pause. Choosing white
/// keeps white Holy Strength out (CR 303.4i); choosing black lets it in.
#[test]
fn unfinished_business_host_survives_the_returned_creatures_entry_choice() {
    for (color, holy_attaches) in [("White", false), ("Black", true)] {
        let mut scenario = scenario();
        let voice = card(&mut scenario, "Voice of All", Zone::Graveyard);
        let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
        let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
        let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
        let mut runner = scenario.build();
        let mut events = Vec::new();

        commit_unfinished_business(&mut runner, spell, &[voice, holy, splitter]);
        settle(&mut runner, &mut events);
        answer_color(&mut runner, color);
        settle(&mut runner, &mut events);

        assert_settled(&runner);
        assert_eq!(zone(&runner, voice), Zone::Battlefield);
        assert_on(&runner, splitter, voice, "Bonesplitter");
        if holy_attaches {
            assert_on(&runner, holy, voice, "Holy Strength");
        } else {
            assert_eq!(zone(&runner, holy), Zone::Graveyard, "chose {color}");
        }
    }
}

/// Cho-Manno's Blessing: "Flash / Enchant creature / As this Aura enters,
/// choose a color. / Enchanted creature has protection from the chosen color.
/// This effect doesn't remove this Aura." The Aura instruction pauses on the
/// color choice; both returned cards still enter attached to the creature.
#[test]
fn unfinished_business_host_survives_the_returned_auras_entry_choice() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let blessing = card(&mut scenario, "Cho-Manno's Blessing", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let spell = card(&mut scenario, "Unfinished Business", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    commit_unfinished_business(&mut runner, spell, &[bears, blessing, splitter]);
    settle(&mut runner, &mut events);
    answer_color(&mut runner, "Red");
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_on(&runner, blessing, bears, "Cho-Manno's Blessing");
    assert_on(&runner, splitter, bears, "Bonesplitter");
}

fn answer_color(runner: &mut GameRunner, color: &str) {
    let WaitingFor::NamedChoice { options, .. } = &runner.state().waiting_for else {
        panic!(
            "the entry asks for a color; waiting_for = {:?}",
            runner.state().waiting_for
        );
    };
    let choice = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case(color))
        .unwrap_or_else(|| panic!("{color} must be offered; options = {options:?}"))
        .clone();
    runner
        .act(GameAction::ChooseOption { choice })
        .expect("the color choice accepts the answer");
}

// ---------------------------------------------------------------------------
// One Last Job: the CR 608.2b guard on a second printed card
// ---------------------------------------------------------------------------

/// One Last Job: "Spree / + {2} — Return target creature card from your
/// graveyard to the battlefield. / + {1} — Return target Mount or Vehicle card
/// from your graveyard to the battlefield. / + {1} — Return target Aura or
/// Equipment card from your graveyard to the battlefield attached to a creature
/// you control." Modes one and two; Cremate exiles the mode-one creature card
/// in response. CR 608.2b: mode one does nothing, so the other creature card in
/// the graveyard stays there, while mode two still returns Smuggler's Copter.
#[test]
fn one_last_job_illegal_creature_target_returns_no_other_creature_card() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Graveyard);
    let giant = card(&mut scenario, "Hill Giant", Zone::Graveyard);
    let copter = card(&mut scenario, "Smuggler's Copter", Zone::Graveyard);
    let spell = card(&mut scenario, "One Last Job", Zone::Hand);
    let cremate = card(&mut scenario, "Cremate", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    runner
        .cast(spell)
        .modes(&[0, 1])
        .target_objects(&[bears, copter])
        .commit();
    runner.cast(cremate).target_object(bears).commit();
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Exile);
    assert_eq!(
        zone(&runner, copter),
        Zone::Battlefield,
        "reach: mode two still returns its Vehicle"
    );
    assert_eq!(
        zone(&runner, giant),
        Zone::Graveyard,
        "the other creature card does not move"
    );
}

// ---------------------------------------------------------------------------
// Mantle of the Ancients
// ---------------------------------------------------------------------------

/// Cast Mantle of the Ancients on `host` and resolve it, stopping at its
/// enters trigger's target prompt.
fn cast_mantle(runner: &mut GameRunner, mantle: ObjectId, host: ObjectId) {
    let mut events = Vec::new();
    runner.cast(mantle).target_object(host).commit();
    settle(runner, &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "Mantle's enters trigger asks for its targets; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert_on(runner, mantle, host, "Mantle of the Ancients");
}

/// CR 115.10a: "enchanted creature" is not a target. The trigger offers only
/// Aura and Equipment cards; the chosen ones enter attached to the enchanted
/// creature, which gets +1/+1 for each Aura and Equipment attached to it.
#[test]
fn mantle_returns_targets_attached_to_enchanted_creature_without_targeting_it() {
    let mut scenario = scenario();
    let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, giant);
    let offered = answer_targets(&mut runner, &[holy, splitter]);
    for legal in &offered {
        for target in legal {
            assert!(
                [TargetRef::Object(holy), TargetRef::Object(splitter)].contains(target),
                "every slot offers only Aura/Equipment cards; slots = {offered:?}"
            );
        }
    }
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_on(&runner, holy, giant, "Holy Strength");
    assert_on(&runner, splitter, giant, "Bonesplitter");
    // Hill Giant 3/3, +1/+2 Holy Strength, +2/+0 Bonesplitter, +3/+3 from
    // Mantle (Mantle, Holy Strength and Bonesplitter are attached).
    assert_eq!(pt(&runner, giant), (Some(9), Some(8)));
    assert!(runner.state().objects[&bears].attachments.is_empty());
}

/// CR 115.6: Mantle's trigger with zero targets chosen resolves and moves
/// nothing.
#[test]
fn mantle_with_no_targets_chosen_moves_nothing() {
    let mut scenario = scenario();
    let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, giant);
    answer_targets(&mut runner, &[]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_eq!(zone(&runner, splitter), Zone::Graveyard);
    assert_on(&runner, mantle, giant, "reach: Mantle");
}

/// CR 303.4i + CR 702.16c: White Knight ("First strike / Protection from
/// black") can't be enchanted by black Unholy Strength ("Enchant creature /
/// Enchanted creature gets +2/+1."), which stays in the graveyard; Bonesplitter
/// still equips the Knight.
#[test]
fn mantle_illegal_aura_stays_in_graveyard() {
    let mut scenario = scenario();
    let knight = card(&mut scenario, "White Knight", Zone::Battlefield);
    let unholy = card(&mut scenario, "Unholy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, knight);
    answer_targets(&mut runner, &[unholy, splitter]);
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(zone(&runner, unholy), Zone::Graveyard);
    assert_never_entered(&events, unholy, "Unholy Strength");
    assert_on(&runner, splitter, knight, "reach: Bonesplitter");
}

/// Ruling: "If Mantle of the Ancients becomes attached to a different creature
/// in response to its enters-the-battlefield ability, the creature it's
/// attached to as that ability is resolving is the 'enchanted creature'."
/// Aura Finesse ("Attach target Aura you control to target creature. / Draw a
/// card.") moves Mantle to Grizzly Bears in response.
#[test]
fn mantle_moved_in_response_uses_its_current_host() {
    let mut scenario = scenario();
    let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let finesse = card(&mut scenario, "Aura Finesse", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, giant);
    answer_targets(&mut runner, &[holy, splitter]);
    runner
        .cast(finesse)
        .target_objects(&[mantle, bears])
        .commit();
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_on(&runner, mantle, bears, "reach: Mantle moved");
    assert_on(&runner, holy, bears, "Holy Strength");
    assert_on(&runner, splitter, bears, "Bonesplitter");
    assert!(
        runner.state().objects[&giant].attachments.is_empty(),
        "the original host gets nothing"
    );
}

/// Ruling: "If Mantle of the Ancients leaves the battlefield before its
/// enters-the-battlefield ability resolves, the last permanent it was attached
/// to before leaving the battlefield is the 'enchanted creature'." Disenchant
/// ("Destroy target artifact or enchantment.") destroys Mantle in response.
#[test]
fn mantle_destroyed_in_response_uses_its_last_host() {
    let mut scenario = scenario();
    let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let disenchant = card(&mut scenario, "Disenchant", Zone::Hand);
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, giant);
    answer_targets(&mut runner, &[holy, splitter]);
    runner.cast(disenchant).target_object(mantle).commit();
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(
        zone(&runner, mantle),
        Zone::Graveyard,
        "Mantle is not returned"
    );
    assert_on(&runner, holy, giant, "Holy Strength");
    assert_on(&runner, splitter, giant, "Bonesplitter");
    assert!(runner.state().objects[&bears].attachments.is_empty());
}

/// Murder ("Destroy target creature.") destroys the enchanted creature in
/// response, and Mantle goes with it (CR 704.5m). No permanent is left to be
/// "enchanted creature", so Holy Strength remains in the graveyard
/// (CR 303.4i) and Bonesplitter enters unattached (CR 301.5e). With
/// `bystander_aura`, another creature already carries an Aura: the returned
/// Equipment is still not attached to it.
fn mantle_and_host_gone(bystander_aura: bool) {
    let mut scenario = scenario();
    // The bystander's Aura is placed while Grizzly Bears is the only creature,
    // so the setup entry has a single legal host and opens no host choice.
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let worn = bystander_aura.then(|| card(&mut scenario, "Holy Strength", Zone::Battlefield));
    let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
    let holy = card(&mut scenario, "Holy Strength", Zone::Graveyard);
    let splitter = card(&mut scenario, "Bonesplitter", Zone::Graveyard);
    let mantle = card(&mut scenario, "Mantle of the Ancients", Zone::Hand);
    let murder = card(&mut scenario, "Murder", Zone::Hand);
    let mut runner = scenario.build();
    if let Some(worn) = worn {
        attach_to(runner.state_mut(), worn, bears);
        assert_on(&runner, worn, bears, "setup: the bystander's Aura");
    }
    let mut events = Vec::new();

    cast_mantle(&mut runner, mantle, giant);
    let picks: &[ObjectId] = if bystander_aura {
        &[splitter]
    } else {
        &[holy, splitter]
    };
    answer_targets(&mut runner, picks);
    runner.cast(murder).target_object(giant).commit();
    settle(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(
        zone(&runner, giant),
        Zone::Graveyard,
        "reach: Murder resolved"
    );
    assert_eq!(zone(&runner, mantle), Zone::Graveyard);
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_never_entered(&events, holy, "Holy Strength");
    assert_unattached_on_battlefield(&runner, splitter, "Bonesplitter");
    if let Some(worn) = worn {
        assert_on(&runner, worn, bears, "the bystander keeps its Aura");
    }
}

#[test]
fn mantle_and_its_host_gone_keep_aura_and_unattach_equipment() {
    mantle_and_host_gone(false);
}

/// Once Bonesplitter entered unattached (CR 301.5e), nothing attaches it to another creature that happens to carry an Aura.
#[test]
fn mantle_and_its_host_gone_do_not_attach_equipment_to_an_enchanted_bystander() {
    mantle_and_host_gone(true);
}
