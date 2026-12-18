//! CR 106.6 spell-property spend restrictions — production-path witnesses.
//!
//! Six printed cards whose restricted mana is gated on a static property of the
//! spell being cast, each driven through the real pipeline: the source's printed
//! mana ability is activated, the produced unit is observed in the pool carrying
//! its parsed restriction, and the printed spell is then cast through
//! `GameAction::CastSpell` / the fluent cast driver with the restriction live.
//!
//! - Jeweled Lotus / Queen's Diamond — "your commander" (CR 903.3d + CR 108.3)
//! - Thieving Varmint — "spells you don't own" (CR 108.3), reached through
//!   Nita, Forum Conciliator's exile-and-cast grant
//! - Jasmine Boreal of the Seven — "creature spells with no abilities"
//!   (CR 113.1 + CR 113.3)
//! - Titans' Nest — "one or more colors without {X} in its mana cost"
//!   (CR 105.2 + CR 202.1 + CR 107.3)
//! - Corrupted Crossroads — "a spell with devoid", the existing keyword leaf,
//!   exercised here because this change extends its parser `alt`
//!
//! Every negative row pairs `can_cast_object_now` (the engine's own offer
//! predicate) against the same spell with plain mana as the reach guard, and
//! then casts the control so the pool proves the restricted units were withheld
//! in a real payment, not merely that an action was refused. The `{X}` row
//! cannot use the offer predicate — at X=0 Fireball costs {R} and a Mountain
//! pays it — so it announces X=1 and asserts the real payment is refused.
//!
//! These tests read the committed fixture through `add_real_card`, so the card
//! data must be regenerated (`./scripts/gen-card-data.sh` +
//! `python3 scripts/gen-test-fixture.py`) for the parsed restrictions to exist;
//! the per-source reach guards below fail loudly if they do not.
//!
//! Revert-proof: `SpellProperty::matches` returning `true`, or `build_spell_meta`
//! dropping the commander conjunct / the no-abilities census, turns the hostile
//! pool assertions red because the restricted units are then consumed by the
//! ineligible spell.

use engine::database::card_db::CardDatabase;
use engine::game::casting::can_cast_object_now;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AdditionalCost, CardPlayMode, CastingPermission, Duration, Effect, KickerVariant,
    ManaSpendRestriction, PlayFromExileProvenance, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, ManaChoice, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaRestriction, ManaType, ManaUnit, SpellProperty,
};
use engine::types::phase::Phase;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Activate a mana ability that asks for a color and answer the prompt.
fn activate_and_choose(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    color: ManaType,
) {
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the mana ability must be activatable");
    assert!(
        matches!(result.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "{source:?} must ask for a color, got {:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("the color choice must resolve");
}

/// Activate a fixed-output mana ability and return to priority.
fn activate_fixed(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the mana ability must be activatable");
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "{source:?} must resolve without a prompt, got {:?}",
        result.waiting_for
    );
}

fn floating_units(runner: &GameRunner) -> Vec<ManaUnit> {
    runner.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .collect()
}

/// Reach guard: every floating unit carries each expected parsed restriction.
fn assert_units_restricted(runner: &GameRunner, expected: &[ManaRestriction], count: usize) {
    let units = floating_units(runner);
    assert_eq!(units.len(), count, "floating unit count: {units:?}");
    for unit in &units {
        for restriction in expected {
            assert!(
                unit.restrictions.contains(restriction),
                "floating {:?} unit is missing {restriction:?}; restrictions={:?}",
                unit.color,
                unit.restrictions
            );
        }
    }
}

/// The sources named by the spell's payment record.
fn spent_sources(runner: &GameRunner, spell: ObjectId) -> Vec<ObjectId> {
    runner.state().objects[&spell]
        .mana_spent_source_snapshots
        .iter()
        .map(|snapshot| snapshot.source_id)
        .collect()
}

fn commander_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::Commander)
}

fn not_owned_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::NotOwnedByCaster)
}

fn no_abilities_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::NoAbilities)
}

fn no_x_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::WithoutXInManaCost)
}

// ---------------------------------------------------------------------------
// Row 7: Jeweled Lotus — "your commander".
// ---------------------------------------------------------------------------

#[test]
fn jeweled_lotus_commander_gate_pays_the_commanders_cost() {
    let mut scenario = main_phase();
    let lotus = scenario.add_real_card(P0, "Jeweled Lotus", Zone::Battlefield, db());
    let commander = scenario.add_real_card(P0, "Azusa, Lost but Seeking", Zone::Hand, db());
    scenario.with_commander(commander);
    let mut runner = scenario.build();
    runner.state_mut().format_config.command_zone = true;

    activate_and_choose(&mut runner, lotus, 0, ManaType::Green);
    assert_units_restricted(&runner, &[commander_property()], 3);
    assert!(
        can_cast_object_now(runner.state(), P0, commander),
        "the owned commander must be offered while the Lotus mana floats"
    );

    runner.cast(commander).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "all three commander-restricted units paid for Azusa"
    );
    assert!(
        spent_sources(&runner, commander).contains(&lotus),
        "the commander's payment must name Jeweled Lotus: {:?}",
        spent_sources(&runner, commander)
    );
}

#[test]
fn jeweled_lotus_commander_gate_rejects_non_commander_and_foreign_commander() {
    // Hostile 1: a plain creature is not a commander.
    let mut scenario = main_phase();
    let lotus = scenario.add_real_card(P0, "Jeweled Lotus", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, lotus, 0, ManaType::Green);
    assert_units_restricted(&runner, &[commander_property()], 3);
    assert!(
        !can_cast_object_now(runner.state(), P0, bears),
        "Grizzly Bears must not consume commander-restricted mana"
    );

    // Control: the same spell is castable with plain mana, and the restricted
    // units stay in the pool through a real payment.
    let mut scenario = main_phase();
    let lotus = scenario.add_real_card(P0, "Jeweled Lotus", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, lotus, 0, ManaType::Green);
    assert!(can_cast_object_now(runner.state(), P0, bears));
    runner.cast(bears).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        3,
        "the control cast must leave every restricted unit unspent"
    );
    assert!(
        !spent_sources(&runner, bears).contains(&lotus),
        "the control cast must not name Jeweled Lotus"
    );

    // Hostile 2: an opponent-owned commander. CR 903.3d + CR 108.3: "your
    // commander" requires the caster to own it. The PlayFromExile grant is the
    // scenario staging that makes an opponent-owned commander castable at all;
    // the spend restriction is what this row measures.
    let foreign_commander_board = |with_control_mana: bool| {
        let mut scenario = main_phase();
        let lotus = scenario.add_real_card(P0, "Jeweled Lotus", Zone::Battlefield, db());
        let foreign = scenario.add_real_card(P1, "Azusa, Lost but Seeking", Zone::Exile, db());
        if with_control_mana {
            // Azusa costs {2}{G}: two Forests pay only two green, so the reach
            // guard needs a third basic or it fails on mana, not on the Lotus
            // restriction this row measures.
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        }
        let mut runner = scenario.build();
        let object = runner
            .state_mut()
            .objects
            .get_mut(&foreign)
            .expect("the exiled foreign commander exists");
        object.is_commander = true;
        object
            .casting_permissions
            .push(CastingPermission::PlayFromExile {
                graveyard_replacement: None,
                provenance: PlayFromExileProvenance::Impulse,
                duration: Duration::Permanent,
                granted_to: P0,
                mode: CardPlayMode::Cast,
                frequency: CastFrequency::Unlimited,
                source_id: None,
                invalidation: None,
                source_name: None,
                exiled_by_ability_controller: Some(P0),
                mana_spend_permission: None,
                card_filter: None,
                single_use_group: None,
                single_use: false,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: EtbTapState::Unspecified,
                play_window: None,
            });
        activate_and_choose(&mut runner, lotus, 0, ManaType::Green);
        (runner, lotus, foreign)
    };

    let (runner, _lotus, foreign) = foreign_commander_board(false);
    assert_units_restricted(&runner, &[commander_property()], 3);
    assert!(
        !can_cast_object_now(runner.state(), P0, foreign),
        "an opponent-owned commander is not \"your commander\""
    );

    let (mut runner, lotus, foreign) = foreign_commander_board(true);
    assert!(
        can_cast_object_now(runner.state(), P0, foreign),
        "reach guard: the foreign commander is castable with the control Forests"
    );
    runner.cast(foreign).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        3,
        "the foreign commander's control cast must leave the Lotus mana unspent"
    );
    assert!(
        !spent_sources(&runner, foreign).contains(&lotus),
        "the foreign commander must not consume commander-restricted mana"
    );
}

// ---------------------------------------------------------------------------
// Row 8: Queen's Diamond — "your commander".
// ---------------------------------------------------------------------------

#[test]
fn queens_diamond_commander_gate_pays_the_commanders_cost() {
    let mut scenario = main_phase();
    let diamond = scenario.add_real_card(P0, "Queen's Diamond", Zone::Battlefield, db());
    scenario.with_counter(diamond, CounterType::Generic("charge".to_string()), 3);
    let commander = scenario.add_real_card(P0, "Azusa, Lost but Seeking", Zone::Hand, db());
    scenario.with_commander(commander);
    let mut runner = scenario.build();
    runner.state_mut().format_config.command_zone = true;

    activate_and_choose(&mut runner, diamond, 0, ManaType::Green);
    assert_units_restricted(&runner, &[commander_property()], 3);
    assert!(can_cast_object_now(runner.state(), P0, commander));

    runner.cast(commander).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "all three commander-restricted units paid for Azusa"
    );
    assert!(
        spent_sources(&runner, commander).contains(&diamond),
        "the commander's payment must name Queen's Diamond"
    );
}

#[test]
fn queens_diamond_commander_gate_rejects_non_commander() {
    let mut scenario = main_phase();
    let diamond = scenario.add_real_card(P0, "Queen's Diamond", Zone::Battlefield, db());
    scenario.with_counter(diamond, CounterType::Generic("charge".to_string()), 3);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, diamond, 0, ManaType::Green);
    assert_units_restricted(&runner, &[commander_property()], 3);
    assert!(
        !can_cast_object_now(runner.state(), P0, bears),
        "Grizzly Bears must not consume commander-restricted mana"
    );

    let mut scenario = main_phase();
    let diamond = scenario.add_real_card(P0, "Queen's Diamond", Zone::Battlefield, db());
    scenario.with_counter(diamond, CounterType::Generic("charge".to_string()), 3);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, diamond, 0, ManaType::Green);
    assert!(can_cast_object_now(runner.state(), P0, bears));
    runner.cast(bears).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        3,
        "the control cast must leave every restricted unit unspent"
    );
    assert!(!spent_sources(&runner, bears).contains(&diamond));
}

// ---------------------------------------------------------------------------
// Row 9: Corrupted Crossroads — "a spell with devoid".
// ---------------------------------------------------------------------------

fn devoid_restriction() -> ManaRestriction {
    ManaRestriction::OnlyForSpellWithKeywordKind(KeywordKind::Devoid)
}

#[test]
fn corrupted_crossroads_devoid_gate_pays_touch_of_the_void() {
    let mut scenario = main_phase();
    let crossroads = scenario.add_real_card(P0, "Corrupted Crossroads", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Wastes", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Wastes", Zone::Battlefield, db());
    let touch = scenario.add_real_card(P0, "Touch of the Void", Zone::Hand, db());
    let mut runner = scenario.build();
    let life_before = runner.state().players[0].life;

    activate_and_choose(&mut runner, crossroads, 1, ManaType::Red);
    assert_eq!(
        runner.state().players[0].life,
        life_before - 1,
        "the {{T}}, Pay 1 life ability must charge its life cost"
    );
    assert_units_restricted(&runner, &[devoid_restriction()], 1);
    assert!(
        can_cast_object_now(runner.state(), P0, touch),
        "Touch of the Void is a devoid spell"
    );

    runner.cast(touch).target_player(P1).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the Wastes paid the generic and the Crossroads unit paid {{R}}"
    );
    assert!(
        spent_sources(&runner, touch).contains(&crossroads),
        "Touch of the Void's payment must name Corrupted Crossroads"
    );
}

#[test]
fn corrupted_crossroads_devoid_gate_rejects_non_devoid_spells() {
    let mut scenario = main_phase();
    let crossroads = scenario.add_real_card(P0, "Corrupted Crossroads", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, crossroads, 1, ManaType::Red);
    assert_units_restricted(&runner, &[devoid_restriction()], 1);
    assert!(
        !can_cast_object_now(runner.state(), P0, bolt),
        "a red spell without devoid must not consume Crossroads mana"
    );
    assert!(
        !can_cast_object_now(runner.state(), P0, sol_ring),
        "a colorless spell without devoid must not consume Crossroads mana"
    );

    // Control 1: Bolt with a Mountain; the Crossroads unit stays.
    let mut scenario = main_phase();
    let crossroads = scenario.add_real_card(P0, "Corrupted Crossroads", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, crossroads, 1, ManaType::Red);
    assert!(can_cast_object_now(runner.state(), P0, bolt));
    runner.cast(bolt).target_player(P1).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the Crossroads unit must remain unspent"
    );
    assert!(
        !spent_sources(&runner, bolt).contains(&crossroads),
        "Bolt's payment must name the Mountain, not the Crossroads"
    );

    // Control 2: Sol Ring with a Wastes; the Crossroads unit stays.
    let mut scenario = main_phase();
    let crossroads = scenario.add_real_card(P0, "Corrupted Crossroads", Zone::Battlefield, db());
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db());
    scenario.add_real_card(P0, "Wastes", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, crossroads, 1, ManaType::Red);
    assert!(can_cast_object_now(runner.state(), P0, sol_ring));
    runner.cast(sol_ring).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the Crossroads unit must remain unspent"
    );
    assert!(!spent_sources(&runner, sol_ring).contains(&crossroads));
}

// ---------------------------------------------------------------------------
// Row 10: Thieving Varmint — "spells you don't own", through Nita.
// ---------------------------------------------------------------------------

/// Nita, Forum Conciliator: `{2}, Sacrifice another creature: Exile target
/// instant or sorcery card from an opponent's graveyard. You may cast it this
/// turn, and mana of any type can be spent to cast that spell.` Seed `{2}` and
/// a fodder creature, exile the opponent's Bolt, and return the exiled id.
fn stage_nita_grant(runner: &mut GameRunner) -> ObjectId {
    let nita = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Nita, Forum Conciliator")
        .map(|object| object.id)
        .expect("Nita is on the battlefield");
    let fodder = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Grizzly Bears" && object.zone == Zone::Battlefield)
        .map(|object| object.id)
        .expect("the sacrifice fodder is on the battlefield");
    let bolt = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Lightning Bolt" && object.owner == P1)
        .map(|object| object.id)
        .expect("the opponent's Bolt is in their graveyard");

    runner
        .activate(nita, 0)
        .target_object(bolt)
        .pay_with(&[fodder])
        .resolve();

    let exiled = &runner.state().objects[&bolt];
    assert_eq!(
        exiled.zone,
        Zone::Exile,
        "Nita must exile the opponent's Bolt"
    );
    assert!(
        exiled.casting_permissions.iter().any(|permission| matches!(
            permission,
            CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P0
        )),
        "Nita must grant P0 the right to cast the exiled Bolt"
    );
    bolt
}

#[test]
fn thieving_varmint_not_owned_spell_consumes_its_mana() {
    let mut scenario = main_phase();
    scenario.add_real_card(P0, "Nita, Forum Conciliator", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let varmint = scenario.add_real_card(P0, "Thieving Varmint", Zone::Battlefield, db());
    let mut runner = scenario.build();

    let foreign_bolt = stage_nita_grant(&mut runner);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Nita's {{2}} must be paid before the Varmint mana floats"
    );

    activate_and_choose(&mut runner, varmint, 0, ManaType::Red);
    assert_units_restricted(&runner, &[not_owned_property()], 2);
    assert!(
        can_cast_object_now(runner.state(), P0, foreign_bolt),
        "the opponent-owned Bolt is a spell P0 does not own"
    );

    runner.cast(foreign_bolt).target_player(P1).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "one Varmint unit paid {{R}}; the second unit must remain"
    );
    assert!(
        spent_sources(&runner, foreign_bolt).contains(&varmint),
        "the opponent-owned Bolt's payment must name Thieving Varmint"
    );
    assert_units_restricted(&runner, &[not_owned_property()], 1);
}

#[test]
fn thieving_varmint_rejects_owned_spells() {
    // Hostile: an own Bolt is not a spell P0 doesn't own.
    let mut scenario = main_phase();
    let varmint = scenario.add_real_card(P0, "Thieving Varmint", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, varmint, 0, ManaType::Red);
    assert_units_restricted(&runner, &[not_owned_property()], 2);
    assert!(
        !can_cast_object_now(runner.state(), P0, bolt),
        "an owned spell must not consume \"spells you don't own\" mana"
    );

    // Control: a Mountain casts the owned Bolt and both Varmint units stay.
    let mut scenario = main_phase();
    let varmint = scenario.add_real_card(P0, "Thieving Varmint", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, varmint, 0, ManaType::Red);
    assert!(can_cast_object_now(runner.state(), P0, bolt));
    runner.cast(bolt).target_player(P1).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "both Varmint units must remain unspent"
    );
    assert!(
        !spent_sources(&runner, bolt).contains(&varmint),
        "the control Bolt must be paid by the Mountain"
    );
    assert_units_restricted(&runner, &[not_owned_property()], 2);
}

// ---------------------------------------------------------------------------
// Row 11: Jasmine Boreal of the Seven — "creature spells with no abilities".
// ---------------------------------------------------------------------------

fn jasmine_restrictions() -> Vec<ManaRestriction> {
    vec![
        ManaRestriction::OnlyForSpellType("Creature".to_string()),
        no_abilities_property(),
    ]
}

#[test]
fn jasmine_boreal_no_abilities_gate_pays_a_vanilla_creature() {
    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, jasmine, 0);
    assert_units_restricted(&runner, &jasmine_restrictions(), 2);
    assert!(
        can_cast_object_now(runner.state(), P0, bears),
        "Grizzly Bears is a creature spell with no abilities"
    );

    runner.cast(bears).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "{{G}} and {{W}} both paid for Grizzly Bears"
    );
    assert!(
        spent_sources(&runner, bears).contains(&jasmine),
        "Grizzly Bears' payment must name Jasmine Boreal"
    );
}

#[test]
fn jasmine_boreal_no_abilities_gate_rejects_a_creature_with_an_ability() {
    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_fixed(&mut runner, jasmine, 0);
    assert_units_restricted(&runner, &jasmine_restrictions(), 2);
    assert!(
        !can_cast_object_now(runner.state(), P0, elves),
        "Llanowar Elves has an activated ability"
    );

    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_fixed(&mut runner, jasmine, 0);
    assert!(can_cast_object_now(runner.state(), P0, elves));
    runner.cast(elves).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "both Jasmine units must remain unspent"
    );
    assert!(!spent_sources(&runner, elves).contains(&jasmine));
}

/// CR 113.1a: The First Sliver's "Sliver spells you cast have cascade." is an
/// ability granted to the spell, so Metallic Sliver (printed with no abilities)
/// is NOT a "creature spell with no abilities" while it is being cast. This is
/// the row that fails if the `&& keyword_kinds.is_empty()` conjunct in
/// `casting.rs::build_spell_meta`'s `has_no_abilities` census is removed.
#[test]
fn jasmine_boreal_no_abilities_gate_sees_granted_cascade() {
    // Hostile: only Jasmine's two units float, and Metallic Sliver has been
    // granted cascade, so it cannot consume them.
    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    scenario.add_real_card(P0, "The First Sliver", Zone::Battlefield, db());
    let sliver = scenario.add_real_card(P0, "Metallic Sliver", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, jasmine, 0);
    assert_units_restricted(&runner, &jasmine_restrictions(), 2);
    assert!(
        !can_cast_object_now(runner.state(), P0, sliver),
        "The First Sliver grants Metallic Sliver cascade, so it has an ability"
    );

    // Control: a Forest pays the {1}, and both Jasmine units stay unspent.
    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    scenario.add_real_card(P0, "The First Sliver", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let sliver = scenario.add_real_card(P0, "Metallic Sliver", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, jasmine, 0);
    assert_units_restricted(&runner, &jasmine_restrictions(), 2);
    assert!(
        can_cast_object_now(runner.state(), P0, sliver),
        "the Forest pays the {{1}}"
    );
    runner.cast(sliver).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "both Jasmine units must remain unspent"
    );
    assert!(
        !spent_sources(&runner, sliver).contains(&jasmine),
        "the granted-cascade spell must not be paid by Jasmine Boreal: {:?}",
        spent_sources(&runner, sliver)
    );

    // Control without The First Sliver: no cascade is granted, so Jasmine's
    // restricted units pay for the same printed no-abilities creature spell.
    let mut scenario = main_phase();
    let jasmine =
        scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db());
    let sliver = scenario.add_real_card(P0, "Metallic Sliver", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, jasmine, 0);
    assert_units_restricted(&runner, &jasmine_restrictions(), 2);
    assert!(
        can_cast_object_now(runner.state(), P0, sliver),
        "without the grant, Metallic Sliver has no abilities"
    );
    runner.cast(sliver).commit();
    assert!(
        spent_sources(&runner, sliver).contains(&jasmine),
        "Metallic Sliver's payment must name Jasmine Boreal: {:?}",
        spent_sources(&runner, sliver)
    );
}

// ---------------------------------------------------------------------------
// Row 12: Titans' Nest — "one or more colors without {X} in its mana cost".
// ---------------------------------------------------------------------------

fn titans_nest_restrictions() -> Vec<ManaRestriction> {
    vec![
        ManaRestriction::OnlyForSpellWithColorCount {
            comparator: engine::types::ability::Comparator::GE,
            count: 1,
        },
        no_x_property(),
    ]
}

/// Activate Titans' Nest by exiling a graveyard card.
fn activate_titans_nest(runner: &mut GameRunner, nest: ObjectId, graveyard_card: ObjectId) {
    runner
        .activate(nest, 0)
        .pay_with(&[graveyard_card])
        .resolve();
    assert_eq!(
        runner.state().objects[&graveyard_card].zone,
        Zone::Exile,
        "Titans' Nest's cost must exile the chosen graveyard card"
    );
}

#[test]
fn titans_nest_colors_without_x_gate_pays_a_colored_spell() {
    let mut scenario = main_phase();
    let nest = scenario.add_real_card(P0, "Titans' Nest", Zone::Battlefield, db());
    let food = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_titans_nest(&mut runner, nest, food);
    assert_units_restricted(&runner, &titans_nest_restrictions(), 1);
    assert!(
        can_cast_object_now(runner.state(), P0, bears),
        "Grizzly Bears is green and has no {{X}}"
    );

    runner.cast(bears).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the Nest {{C}} paid the generic and the Forest paid {{G}}"
    );
    assert!(
        spent_sources(&runner, bears).contains(&nest),
        "Grizzly Bears' payment must name Titans' Nest"
    );
}

#[test]
fn titans_nest_colors_without_x_gate_rejects_colorless_and_x_spells() {
    // Colorless: Sol Ring has zero colors.
    let mut scenario = main_phase();
    let nest = scenario.add_real_card(P0, "Titans' Nest", Zone::Battlefield, db());
    let food = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_titans_nest(&mut runner, nest, food);
    assert_units_restricted(&runner, &titans_nest_restrictions(), 1);
    assert!(
        !can_cast_object_now(runner.state(), P0, sol_ring),
        "a colorless spell has no colors"
    );

    // Control: a Forest pays Sol Ring's {1}; the Nest unit stays.
    let mut scenario = main_phase();
    let nest = scenario.add_real_card(P0, "Titans' Nest", Zone::Battlefield, db());
    let food = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_titans_nest(&mut runner, nest, food);
    assert!(can_cast_object_now(runner.state(), P0, sol_ring));
    runner.cast(sol_ring).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the Nest unit must remain unspent"
    );
    assert!(!spent_sources(&runner, sol_ring).contains(&nest));

    // {X}: Fireball's printed cost contains {X}, so it is ineligible even
    // though it is red. The engine reads the printed cost, per the card's
    // ruling that an {X} in an additional or alternative cost does not matter.
    let mut scenario = main_phase();
    let nest = scenario.add_real_card(P0, "Titans' Nest", Zone::Battlefield, db());
    let food = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let fireball = scenario.add_real_card(P0, "Fireball", Zone::Hand, db());
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_titans_nest(&mut runner, nest, food);
    assert_units_restricted(&runner, &titans_nest_restrictions(), 1);

    // At X=0 Fireball costs just {R} and the Mountain pays it, so the offer
    // predicate cannot discriminate. X=1 is the honest probe: {1}{R} needs two
    // mana, the Mountain supplies {R}, and the Nest {C} must be withheld
    // because the printed cost contains {X}. The refusal therefore has to come
    // through the real cast pipeline at payment (CR 601.2f/h).
    let card_id = runner.state().objects[&fireball].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: fireball,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announcing Fireball does not pay its cost");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "Fireball must announce X before any payment, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X=1 is within the payable range at announcement");

    // CR 601.2c: choose the one target, then close the optional "any number"
    // slots exactly as the production client does.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target for Fireball");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("the optional target slots must close");
    }
    // CR 601.2h: a Mountain (one {R}) plus the Nest's {C} cannot make {1}{R},
    // because that {C} is restricted to spells without {X}. Whether the single
    // target's division is a prompt or auto-split, the payment is attempted at
    // this boundary and must be refused.
    let refused = match runner.state().waiting_for.clone() {
        WaitingFor::DistributeAmong { targets, .. } => {
            assert_eq!(targets.len(), 1, "X=1 over one target");
            runner.act(GameAction::DistributeAmong {
                distribution: vec![(targets[0].clone(), 1)],
            })
        }
        WaitingFor::ManaPayment { .. } => runner.act(GameAction::PassPriority),
        other => panic!("Fireball must reach its payment boundary, got {other:?}"),
    };
    assert!(
        refused.is_err(),
        "with only a Mountain, the {{1}}{{R}} Fireball at X=1 is unpayable: \
         the Nest {{C}} may not pay for a spell with {{X}} in its printed cost"
    );
    assert_units_restricted(&runner, &titans_nest_restrictions(), 1);

    // Control: Forest + Mountain cast Fireball (X=1) with the Nest unit left.
    let mut scenario = main_phase();
    let nest = scenario.add_real_card(P0, "Titans' Nest", Zone::Battlefield, db());
    let food = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let fireball = scenario.add_real_card(P0, "Fireball", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let mut runner = scenario.build();
    activate_titans_nest(&mut runner, nest, food);
    assert!(can_cast_object_now(runner.state(), P0, fireball));
    runner.cast(fireball).x(1).target_player(P1).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the Nest unit must remain unspent when the printed cost has {{X}}"
    );
    assert!(!spent_sources(&runner, fireball).contains(&nest));
}

// ---------------------------------------------------------------------------
// Reality Fracture / spell-property vocabulary rows:
// - Chandra, Chill of Compliance (FRA) — "noncreature spell"
// - Obsidian Obelisk — "multicolored spell"
// - Elfhame Druid — "kicked spells"
//
// These used to lower to `SpellType("Noncreature" | "Multicolored" | "Kicked")`,
// strings no spell ever carries as a card type, so the produced mana was dead
// in play. They now lower to the typed property/color-count leaves and are
// proven through the real mana ability, offer predicate and payment.
// ---------------------------------------------------------------------------

fn noncreature_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::Noncreature)
}

fn kicked_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellProperty(SpellProperty::Kicked)
}

fn multicolored_property() -> ManaRestriction {
    ManaRestriction::OnlyForSpellWithColorCount {
        comparator: engine::types::ability::Comparator::GE,
        count: 2,
    }
}

const OBSIDIAN_OBELISK_ORACLE: &str = "This artifact enters tapped.\n\
{T}: Add {C}.\n\
{T}: Add one mana of any color. Spend this mana only to cast a multicolored spell.";

/// FRA Chandra, Chill of Compliance: the `[+1]` mana ability's "noncreature
/// spell" restriction pays for a noncreature spell and withholds from a
/// creature spell, even one payable with the same blue mana.
#[test]
fn chandra_chill_of_compliance_noncreature_gate_pays_noncreature_only() {
    let mut scenario = main_phase();
    let chandra =
        scenario.add_real_card(P0, "Chandra, Chill of Compliance", Zone::Battlefield, db());
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db());
    let bogle = scenario.add_real_card(P0, "Slippery Bogle", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.activate(chandra, 1).resolve();
    assert_units_restricted(&runner, &[noncreature_property()], 1);
    assert!(
        can_cast_object_now(runner.state(), P0, opt),
        "Opt is a noncreature spell and may consume Chandra's restricted mana"
    );
    assert!(
        !can_cast_object_now(runner.state(), P0, bogle),
        "a creature spell must not consume Chandra's noncreature-restricted mana"
    );

    runner.cast(opt).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Opt paid its {{U}} with Chandra's restricted mana"
    );
    assert!(
        spent_sources(&runner, opt).contains(&chandra),
        "Opt's payment must name Chandra"
    );

    // Control: with an unrestricted Island unit also floating, the creature
    // spell casts from the Island and leaves Chandra's restricted unit alone.
    let mut scenario = main_phase();
    let chandra =
        scenario.add_real_card(P0, "Chandra, Chill of Compliance", Zone::Battlefield, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let bogle = scenario.add_real_card(P0, "Slippery Bogle", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.activate(chandra, 1).resolve();
    assert_units_restricted(&runner, &[noncreature_property()], 1);
    activate_fixed(&mut runner, island, 0);
    assert!(
        can_cast_object_now(runner.state(), P0, bogle),
        "the unrestricted Island unit makes the creature spell castable"
    );
    runner.cast(bogle).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the noncreature-restricted Chandra unit must remain unspent"
    );
    assert!(
        !spent_sources(&runner, bogle).contains(&chandra),
        "a creature spell must not spend Chandra's restricted mana"
    );
}

/// Obsidian Obelisk's "multicolored spell" restriction is the CR 105.2b
/// two-or-more-colors check, NOT a `SpellType("Multicolored")` no spell carries.
#[test]
fn obsidian_obelisk_multicolored_gate_pays_multicolored_only() {
    let mut scenario = main_phase();
    let obelisk = scenario
        .add_artifact_from_oracle(P0, "Obsidian Obelisk", OBSIDIAN_OBELISK_ORACLE)
        .id();
    let bogle = scenario.add_real_card(P0, "Slippery Bogle", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_and_choose(&mut runner, obelisk, 1, ManaType::Green);
    assert_units_restricted(&runner, &[multicolored_property()], 1);
    assert!(
        can_cast_object_now(runner.state(), P0, bogle),
        "Slippery Bogle is a hybrid {{G/U}} multicolored spell"
    );
    runner.cast(bogle).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Slippery Bogle paid with the Obelisk's multicolored-restricted mana"
    );
    assert!(
        spent_sources(&runner, bogle).contains(&obelisk),
        "Slippery Bogle's payment must name Obsidian Obelisk"
    );

    // Hostile: a monocolored spell cannot spend the restricted unit.
    let mut scenario = main_phase();
    let obelisk = scenario
        .add_artifact_from_oracle(P0, "Obsidian Obelisk", OBSIDIAN_OBELISK_ORACLE)
        .id();
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, obelisk, 1, ManaType::Green);
    assert_units_restricted(&runner, &[multicolored_property()], 1);
    assert!(
        !can_cast_object_now(runner.state(), P0, elves),
        "a monocolored creature spell must not consume multicolored-only mana"
    );

    // Control: a Forest pays for the monocolored spell; the Obelisk unit stays.
    let mut scenario = main_phase();
    let obelisk = scenario
        .add_artifact_from_oracle(P0, "Obsidian Obelisk", OBSIDIAN_OBELISK_ORACLE)
        .id();
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_and_choose(&mut runner, obelisk, 1, ManaType::Green);
    activate_fixed(&mut runner, forest, 0);
    assert!(can_cast_object_now(runner.state(), P0, elves));
    runner.cast(elves).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the multicolored-restricted Obelisk unit must remain unspent"
    );
    assert!(!spent_sources(&runner, elves).contains(&obelisk));
}

/// Elfhame Druid's "kicked spells" restriction reads CR 702.33a/d kicker
/// declarations: a kicked Vines of Vastwood is payable with its {G}{G}, an
/// unkicked cast is not.
#[test]
fn elfhame_druid_kicked_gate_pays_kicked_spell_only() {
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let vines = scenario.add_real_card(P0, "Vines of Vastwood", Zone::Hand, db());
    let mut runner = scenario.build();

    // Reach guard: the Druid's second {T} ability is the restricted one.
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    assert!(
        can_cast_object_now(runner.state(), P0, vines),
        "Vines of Vastwood is castable because accepting its {{G}} kicker makes the cost payable"
    );

    runner
        .cast(vines)
        .accept_optional()
        .target_object(bears)
        .commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "kicked Vines of Vastwood paid {{G}}{{G}} with the Druid's restricted mana"
    );
    assert!(
        spent_sources(&runner, vines).contains(&druid),
        "the kicked cast's payment must name Elfhame Druid"
    );
    assert!(
        !runner.state().objects[&vines].kickers_paid.is_empty(),
        "reach guard: the cast actually declared its kicker"
    );

    // Negative: declining the kicker leaves only the {G} base cost, which the
    // kicked-only Druid mana may not pay.
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let vines = scenario.add_real_card(P0, "Vines of Vastwood", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    let rejected = runner
        .cast(vines)
        .decline_optional()
        .target_object(bears)
        .try_resolve();
    assert!(
        rejected.is_err(),
        "an unkicked spell cannot be paid with kicked-spell-only mana"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "the declined kicker must leave both restricted units unspent"
    );
}

/// CR 400.7 + CR 702.33d: a kicked spell that leaves the stack must not leak
/// its declaration stamp into a later unkicked recast of the same card.
#[test]
fn elfhame_druid_kicked_stamp_does_not_leak_to_unkicked_recast() {
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let vines = scenario.add_real_card(P0, "Vines of Vastwood", Zone::Hand, db());
    let regrowth = scenario.add_real_card(P0, "Regrowth", Zone::Hand, db());
    let forest_a = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let forest_b = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    runner
        .cast(vines)
        .accept_optional()
        .target_object(bears)
        .commit();
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vines].zone, Zone::Graveyard);
    assert!(
        runner.state().objects[&vines].kickers_paid.is_empty(),
        "CR 400.7: leaving the stack must clear the kicked declaration stamp"
    );

    activate_fixed(&mut runner, forest_a, 0);
    activate_fixed(&mut runner, forest_b, 0);
    runner.cast(regrowth).target_object(vines).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vines].zone, Zone::Hand);

    // Setup for the recast: untap the Druid so its kicked-only mana can be
    // produced again.
    runner.state_mut().objects.get_mut(&druid).unwrap().tapped = false;
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);

    let rejected = runner
        .cast(vines)
        .decline_optional()
        .target_object(bears)
        .try_resolve();
    assert!(
        rejected.is_err(),
        "an unkicked recast must not pay with kicked-only mana from the stale stamp"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "the rejected unkicked recast must leave both kicked-only units unspent"
    );
    assert!(
        runner.state().objects[&vines].kickers_paid.is_empty(),
        "the later unkicked cast carries no kicked stamp"
    );
}

/// CR 733.1 + CR 702.33d: cancelling after declaring a kicker reverses the
/// declaration stamp as well as the incomplete cast.
#[test]
fn canceled_kicked_cast_clears_declaration_stamp() {
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let vines = scenario.add_real_card(P0, "Vines of Vastwood", Zone::Hand, db());
    let mut runner = scenario.build();
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);

    let card_id = runner.state().objects[&vines].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: vines,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("start the manual cast");
    let mut saw_kicker = false;
    let mut cancelled = false;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bears)),
                    })
                    .expect("target Grizzly Bears");
            }
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                ..
            } => {
                assert!(
                    runner.state().objects[&vines].kickers_paid.is_empty(),
                    "no kicker stamp exists before the declaration"
                );
                runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("accept the kicker");
                saw_kicker = true;
                assert!(
                    !runner.state().objects[&vines].kickers_paid.is_empty(),
                    "CR 702.33d: declaring a kicker stamps the spell kicked"
                );
            }
            WaitingFor::ManaPayment { .. } => {
                assert!(saw_kicker, "reach guard: the kicker prompt was answered");
                assert!(
                    !runner.state().objects[&vines].kickers_paid.is_empty(),
                    "reach guard: the declaration is still stamped before cancel"
                );
                runner
                    .act(GameAction::CancelCast)
                    .expect("cancel the kicked cast");
                cancelled = true;
                break;
            }
            other => panic!("unexpected waiting state during cancelled cast: {other:?}"),
        }
    }
    assert!(saw_kicker, "the kicker prompt must have been exercised");
    assert!(cancelled, "the cast must have been cancelled at payment");
    assert_eq!(runner.state().objects[&vines].zone, Zone::Hand);
    assert!(
        runner.state().objects[&vines].kickers_paid.is_empty(),
        "CR 733.1: cancel must reverse the kicker declaration stamp"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "cancel before payment leaves both kicked-only units floating"
    );
}

/// CR 400.7 + CR 702.33d: a permanent spell cast with kicker carries its kicker
/// stamp through entry, but the stamp must clear when the permanent leaves the
/// battlefield so a bounced card cannot be recast unkicked with kicked-only mana.
#[test]
fn elfhame_druid_kicked_stamp_does_not_leak_after_battlefield_bounce() {
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let kavu = scenario.add_real_card(P0, "Kavu Titan", Zone::Hand, db());
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let forests: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Battlefield, db()))
        .collect();
    let mut runner = scenario.build();

    activate_fixed(&mut runner, druid, 1);
    for forest in &forests {
        activate_fixed(&mut runner, *forest, 0);
    }
    runner.cast(kavu).accept_optional().commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "kicked Kavu Titan's {{3}}{{G}}{{G}} cost consumed the whole pool"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kavu].zone, Zone::Battlefield);
    assert!(
        !runner.state().objects[&kavu].kickers_paid.is_empty(),
        "reach guard: the kicked permanent keeps the cast-link stamp while on the battlefield"
    );

    activate_fixed(&mut runner, island, 0);
    runner.cast(unsummon).target_object(kavu).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kavu].zone, Zone::Hand);
    assert!(
        runner.state().objects[&kavu].kickers_paid.is_empty(),
        "CR 400.7: leaving the battlefield must clear the kicked declaration stamp"
    );

    // Setup for the recast: untap the Druid and float its kicked-only mana.
    runner.state_mut().objects.get_mut(&druid).unwrap().tapped = false;
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    assert!(
        !can_cast_object_now(runner.state(), P0, kavu),
        "an unkicked recast must not be offered on kicked-only mana from a stale stamp"
    );
    let rejected = runner.cast(kavu).decline_optional().try_resolve();
    assert!(
        rejected.is_err(),
        "an unkicked recast must not pay with kicked-only mana after a battlefield bounce"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "the rejected unkicked recast must leave both kicked-only units unspent"
    );
    assert!(
        runner.state().objects[&kavu].kickers_paid.is_empty(),
        "the later unkicked cast carries no kicked stamp"
    );
}

const VOLSHE_TIDETURNER_ORACLE: &str =
    "{T}: Add {U}. Spend this mana only to cast an instant or sorcery spell or a kicked spell.";

fn volshe_disjunction_restriction() -> ManaRestriction {
    ManaRestriction::OnlyForAny(vec![
        ManaRestriction::OnlyForSpellType("Instant or Sorcery".to_string()),
        kicked_property(),
    ])
}

/// Volshe Tideturner's printed disjunction ("instant or sorcery spell or a
/// kicked spell") reaches both production branches and refuses the unkicked
/// creature control: its {U} pays for Opt, pays for a kicked Kavu Titan, and
/// stays unspent when Kavu Titan is declined as unkicked.
#[test]
fn volshe_tideturner_disjunction_pays_both_branches_and_rejects_unkicked_titan() {
    // Instant-or-sorcery branch: Opt.
    let mut scenario = main_phase();
    let volshe = scenario
        .add_creature_from_oracle(P0, "Volshe Tideturner", 1, 3, VOLSHE_TIDETURNER_ORACLE)
        .id();
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, volshe, 0);
    assert_units_restricted(&runner, &[volshe_disjunction_restriction()], 1);
    assert!(
        can_cast_object_now(runner.state(), P0, opt),
        "Opt is an instant and may consume Volshe's disjunction-restricted mana"
    );
    runner.cast(opt).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Opt paid its {{U}} with Volshe Tideturner's restricted mana"
    );
    assert!(
        spent_sources(&runner, opt).contains(&volshe),
        "Opt's payment must name Volshe Tideturner"
    );

    // Kicked branch: Kavu Titan. Two Forests and two Islands plus Volshe's
    // {U} pay the kicked {3}{G}{G} total exactly, so Volshe's unit is consumed.
    let mut scenario = main_phase();
    let volshe = scenario
        .add_creature_from_oracle(P0, "Volshe Tideturner", 1, 3, VOLSHE_TIDETURNER_ORACLE)
        .id();
    let kavu = scenario.add_real_card(P0, "Kavu Titan", Zone::Hand, db());
    let forests: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Battlefield, db()))
        .collect();
    let islands: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db()))
        .collect();
    let mut runner = scenario.build();

    activate_fixed(&mut runner, volshe, 0);
    assert_units_restricted(&runner, &[volshe_disjunction_restriction()], 1);
    for forest in &forests {
        activate_fixed(&mut runner, *forest, 0);
    }
    for island in &islands {
        activate_fixed(&mut runner, *island, 0);
    }
    assert!(
        can_cast_object_now(runner.state(), P0, kavu),
        "accepting Kavu Titan's kicker makes its {{3}}{{G}}{{G}} cost payable"
    );
    runner.cast(kavu).accept_optional().commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "kicked Kavu Titan's {{3}}{{G}}{{G}} cost consumed the whole pool, including Volshe's unit"
    );
    assert!(
        spent_sources(&runner, kavu).contains(&volshe),
        "kicked Kavu Titan's payment must name Volshe Tideturner"
    );
    assert!(
        !runner.state().objects[&kavu].kickers_paid.is_empty(),
        "reach guard: the cast actually declared its kicker"
    );

    // Control: declining Kavu Titan's kicker leaves only its {1}{G} base cost,
    // which Volshe's {U} plus one Forest cannot pay because the creature spell
    // is not an instant/sorcery and was not kicked.
    let mut scenario = main_phase();
    let volshe = scenario
        .add_creature_from_oracle(P0, "Volshe Tideturner", 1, 3, VOLSHE_TIDETURNER_ORACLE)
        .id();
    let kavu = scenario.add_real_card(P0, "Kavu Titan", Zone::Hand, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();

    activate_fixed(&mut runner, volshe, 0);
    assert_units_restricted(&runner, &[volshe_disjunction_restriction()], 1);
    activate_fixed(&mut runner, forest, 0);
    assert!(
        !can_cast_object_now(runner.state(), P0, kavu),
        "an unkicked creature spell must not consume Volshe's disjunction-restricted mana"
    );
    let rejected = runner.cast(kavu).decline_optional().try_resolve();
    assert!(
        rejected.is_err(),
        "an unkicked Kavu Titan must not pay with Volshe Tideturner's restricted mana"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "the rejected unkicked cast leaves both the Volshe and Forest units unspent"
    );
}

/// Rewrite the two restriction wire shapes a current capture carries into the
/// exact shape the released v0.145.0 writer emitted for Chandra's dead
/// `Noncreature` restriction:
/// - `{"OnlyForSpellProperty":"Noncreature"}` -> `{"OnlyForSpellType":"Noncreature"}`
///   on the produced mana unit;
/// - `{"SpellProperty":"Noncreature"}` -> `{"SpellType":"Noncreature"}`
///   on the card's parse-time `Effect::Mana` template.
///
/// Returns `(unit_restrictions, templates)` rewritten so the test can assert
/// both carriers were reached.
fn downgrade_noncreature_restrictions_to_v0_145_wire(
    value: &mut serde_json::Value,
) -> (usize, usize) {
    fn visit(value: &mut serde_json::Value, unit_restrictions: &mut usize, templates: &mut usize) {
        match value {
            serde_json::Value::Array(items) => {
                for item in items {
                    visit(item, unit_restrictions, templates);
                }
            }
            serde_json::Value::Object(object) => {
                if object.len() == 1 {
                    if object
                        .get("OnlyForSpellProperty")
                        .and_then(serde_json::Value::as_str)
                        == Some("Noncreature")
                    {
                        object.clear();
                        object.insert(
                            "OnlyForSpellType".to_string(),
                            serde_json::Value::String("Noncreature".to_string()),
                        );
                        *unit_restrictions += 1;
                        return;
                    }
                    if object
                        .get("SpellProperty")
                        .and_then(serde_json::Value::as_str)
                        == Some("Noncreature")
                    {
                        object.clear();
                        object.insert(
                            "SpellType".to_string(),
                            serde_json::Value::String("Noncreature".to_string()),
                        );
                        *templates += 1;
                        return;
                    }
                }
                for child in object.values_mut() {
                    visit(child, unit_restrictions, templates);
                }
            }
            _ => {}
        }
    }
    let (mut unit_restrictions, mut templates) = (0, 0);
    visit(value, &mut unit_restrictions, &mut templates);
    (unit_restrictions, templates)
}

/// CR 106.6: a released v0.145.0 save captured after Chandra,
/// Chill of Compliance's "Add {U}. Spend this mana only to cast a noncreature
/// spell" must restore with the floating blue mana still payable on Opt. The
/// legacy `SpellType("Noncreature")` strings on both the unit and the card's
/// mana-ability template normalize to the typed property on restore.
#[test]
fn restored_v0_145_save_keeps_chandra_mana_payable_on_opt() {
    let mut scenario = main_phase();
    let chandra =
        scenario.add_real_card(P0, "Chandra, Chill of Compliance", Zone::Battlefield, db());
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.activate(chandra, 1).resolve();
    assert_units_restricted(&runner, &[noncreature_property()], 1);

    let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("capture the paused Chandra game");
    let (unit_restrictions, templates) =
        downgrade_noncreature_restrictions_to_v0_145_wire(&mut save);
    assert!(
        unit_restrictions >= 1,
        "reach: the captured pool carries Chandra's typed runtime restriction"
    );
    assert!(
        templates >= 1,
        "reach: the captured Chandra card carries its typed mana-ability template"
    );

    let saved: PersistedGameState =
        serde_json::from_value(save).expect("the released v0.145.0-shaped save decodes");
    let restored = saved
        .into_game_state()
        .expect("the released v0.145.0-shaped save restores");
    let mut runner = GameRunner::from_state(restored);

    assert_eq!(runner.state().objects[&chandra].zone, Zone::Battlefield);
    assert_units_restricted(&runner, &[noncreature_property()], 1);
    let template_is_typed = runner.state().objects[&chandra]
        .abilities
        .iter()
        .any(|ability| {
            matches!(
                ability.effect.as_ref(),
                Effect::Mana { restrictions, .. }
                    if restrictions.iter().any(|restriction| matches!(
                        restriction,
                        ManaSpendRestriction::SpellProperty(SpellProperty::Noncreature)
                    ))
            )
        });
    assert!(
        template_is_typed,
        "restore must normalize the card's mana-ability template to SpellProperty::Noncreature"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, opt),
        "the restored Chandra unit must be payable on Opt"
    );
    runner.cast(opt).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Opt paid its {{U}} with the restored Chandra mana"
    );
    assert!(
        spent_sources(&runner, opt).contains(&chandra),
        "Opt's payment must name the restored Chandra"
    );
}

const THRONE_OF_MAKINDI_ORACLE: &str = "{T}: Add {C}.\n\
{1}, {T}: Put a charge counter on this land.\n\
{T}, Remove a charge counter from this land: Add two mana of any one color. Spend this mana only to cast kicked spells.";

const BLOOD_BECKONING_ORACLE: &str = "Kicker {3} (You may pay an additional {3} as you cast this spell.)\n\
Return target creature card from your graveyard to your hand. If this spell was kicked, instead return two target creature cards from your graveyard to your hand.";

/// Throne of Makindi with one charge counter, Blood Beckoning in hand, the
/// requested number of creature cards in the graveyard, two Forests, and two
/// black mana from Throne floating on a priority window.
fn blood_beckoning_throne_board(
    graveyard_creatures: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let throne = scenario
        .add_land_from_oracle(P0, "Throne of Makindi", THRONE_OF_MAKINDI_ORACLE)
        .id();
    scenario.with_counter(throne, CounterType::Generic("charge".to_string()), 1);
    let blood = scenario
        .add_spell_to_hand_from_oracle(P0, "Blood Beckoning", false, BLOOD_BECKONING_ORACLE)
        .from_oracle_text_with_keywords(&["Kicker"], BLOOD_BECKONING_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let graveyard: Vec<ObjectId> = (0..graveyard_creatures)
        .map(|index| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Graveyard Creature {index}"), 2, 2)
                .id()
        })
        .collect();
    let forests: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let mut runner = scenario.build();

    activate_and_choose(&mut runner, throne, 2, ManaType::Black);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    for forest in forests {
        activate_fixed(&mut runner, forest, 0);
    }
    (runner, throne, blood, graveyard)
}

/// CR 702.33g + CR 601.2b: a Kicker spell's target legality and payment must
/// be judged under the same declaration. With one eligible graveyard creature
/// the unkicked cast has no unrestricted black mana and the kicked cast lacks
/// its second target, so Blood Beckoning must not be offered even though
/// Throne's kicked-only mana can pay the kicker.
#[test]
fn kicked_only_mana_does_not_offer_blood_beckoning_with_one_graveyard_target() {
    let (runner, _throne, blood, graveyard) = blood_beckoning_throne_board(1);
    assert_eq!(graveyard.len(), 1);
    assert!(matches!(
        runner.state().objects[&blood].additional_cost,
        Some(AdditionalCost::Kicker { .. })
    ));
    assert!(
        !can_cast_object_now(runner.state(), P0, blood),
        "with one graveyard creature the unkicked cast cannot pay and the kicked cast lacks a second target"
    );
}

/// CR 702.33g + CR 702.33d: adding the second eligible graveyard creature
/// makes the kicked cast legal, and its {3}{B} cost completes using Throne of
/// Makindi's kicked-only mana.
#[test]
fn kicked_only_mana_casts_blood_beckoning_with_two_graveyard_targets() {
    let (mut runner, throne, blood, graveyard) = blood_beckoning_throne_board(2);
    assert_eq!(graveyard.len(), 2);
    assert!(
        can_cast_object_now(runner.state(), P0, blood),
        "two graveyard creatures satisfy the kicked cast's two-target requirement and Throne's mana pays the kicker"
    );

    runner
        .cast(blood)
        .accept_optional()
        .target_objects(&graveyard)
        .commit();
    assert_eq!(
        runner.state().objects[&blood].zone,
        Zone::Stack,
        "the kicked Blood Beckoning completes its cast and reaches the stack"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the kicked {{3}}{{B}} cost consumed the whole four-mana pool"
    );
    assert!(
        spent_sources(&runner, blood).contains(&throne),
        "the kicked cast's payment must name Throne of Makindi"
    );
    assert!(
        !runner.state().objects[&blood].kickers_paid.is_empty(),
        "reach guard: the cast actually declared its kicker"
    );

    runner.resolve_top();
    assert_eq!(runner.state().objects[&blood].zone, Zone::Graveyard);
    for card in graveyard {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "the kicked spell returned both chosen creature cards to hand"
        );
    }
}

const SHIVAN_FIRE_ORACLE: &str = "Kicker {4} (You may pay an additional {4} as you cast this spell.)\n\
Shivan Fire deals 2 damage to target creature. If this spell was kicked, it deals 4 damage instead.";

/// Throne of Makindi with one charge counter, Shivan Fire in hand, three
/// Forests, and two kicked-only red mana floating. `with_creature` controls
/// whether the battlefield has a legal creature target.
fn shivan_fire_throne_board(
    with_creature: bool,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = main_phase();
    let throne = scenario
        .add_land_from_oracle(P0, "Throne of Makindi", THRONE_OF_MAKINDI_ORACLE)
        .id();
    scenario.with_counter(throne, CounterType::Generic("charge".to_string()), 1);
    let shivan = scenario
        .add_spell_to_hand_from_oracle(P0, "Shivan Fire", true, SHIVAN_FIRE_ORACLE)
        .from_oracle_text_with_keywords(&["Kicker"], SHIVAN_FIRE_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let creature =
        with_creature.then(|| scenario.add_creature(P0, "Shivan Fire Target", 0, 5).id());
    let forests: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let mut runner = scenario.build();

    activate_and_choose(&mut runner, throne, 2, ManaType::Red);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    for forest in forests {
        activate_fixed(&mut runner, forest, 0);
    }
    (runner, throne, shivan, creature)
}

/// CR 601.2c + CR 702.33g: Shivan Fire's kicked override changes only the
/// damage amount and inherits the base "target creature" through ParentTarget.
/// The paid preview must preserve that target requirement, so the kicked-only
/// pool does not offer Shivan Fire on an empty board, offers it once a legal
/// creature exists, and the kicked cast deals 4 damage using Throne's mana.
#[test]
fn kicked_only_mana_preserves_shivan_fire_inherited_target_requirement() {
    let (empty_runner, _throne, shivan, creature) = shivan_fire_throne_board(false);
    assert!(creature.is_none());
    assert!(
        !can_cast_object_now(empty_runner.state(), P0, shivan),
        "without a legal creature neither the unkicked nor kicked Shivan Fire declaration can be completed"
    );

    let (mut runner, throne, shivan, creature) = shivan_fire_throne_board(true);
    let creature = creature.expect("the control board has a legal creature");
    assert!(
        can_cast_object_now(runner.state(), P0, shivan),
        "a legal creature satisfies the inherited target requirement, and Throne pays the kicked cost"
    );
    runner
        .cast(shivan)
        .accept_optional()
        .target_object(creature)
        .commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the kicked {{4}}{{R}} cost consumed the whole five-mana pool"
    );
    assert!(
        spent_sources(&runner, shivan).contains(&throne),
        "the kicked cast's payment must name Throne of Makindi"
    );
    assert!(
        !runner.state().objects[&shivan].kickers_paid.is_empty(),
        "reach guard: the cast actually declared its kicker"
    );

    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&creature].damage_marked(Reader::Outside),
        4,
        "the kicked Shivan Fire must deal 4 damage to the creature"
    );
}

/// Throne of Makindi with one charge counter, Blood Beckoning in hand, the
/// requested number of creature cards in the graveyard, one Swamp, one Forest,
/// and two kicked-only black mana floating. Swamp pays the unkicked {B}, while
/// the kicked {3}{B} requires Throne's kicked-only units.
fn blood_beckoning_live_prompt_board(
    graveyard_creatures: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let throne = scenario
        .add_land_from_oracle(P0, "Throne of Makindi", THRONE_OF_MAKINDI_ORACLE)
        .id();
    scenario.with_counter(throne, CounterType::Generic("charge".to_string()), 1);
    let blood = scenario
        .add_spell_to_hand_from_oracle(P0, "Blood Beckoning", false, BLOOD_BECKONING_ORACLE)
        .from_oracle_text_with_keywords(&["Kicker"], BLOOD_BECKONING_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let graveyard: Vec<ObjectId> = (0..graveyard_creatures)
        .map(|index| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Graveyard Creature {index}"), 2, 2)
                .id()
        })
        .collect();
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();

    activate_and_choose(&mut runner, throne, 2, ManaType::Black);
    assert_units_restricted(&runner, &[kicked_property()], 2);
    activate_fixed(&mut runner, swamp, 0);
    activate_fixed(&mut runner, forest, 0);
    (runner, throne, blood, graveyard)
}

/// CR 702.33g + CR 601.2c: with one graveyard creature and the Swamp/Forest +
/// Throne pool, the priority offer admits the unkicked cast, but the live
/// kicker prompt must not offer a two-target kicked declaration. The unkicked
/// cast proceeds straight to its single target and completes with Swamp mana.
#[test]
fn live_kicker_prompt_skips_blood_beckoning_with_one_graveyard_target() {
    let (mut runner, _throne, blood, graveyard) = blood_beckoning_live_prompt_board(1);
    assert!(
        can_cast_object_now(runner.state(), P0, blood),
        "Swamp black pays for the unkicked cast"
    );
    let card_id = runner.state().objects[&blood].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: blood,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("start the unkicked Blood Beckoning cast");
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "without the impossible kicker the unkicked cast auto-selects its sole target and completes, got {:?}",
        result.waiting_for
    );
    assert_eq!(runner.state().objects[&blood].zone, Zone::Stack);
    assert!(
        runner.state().objects[&blood].kickers_paid.is_empty(),
        "the unkicked cast must not carry a kicker declaration"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        3,
        "only the Swamp's {{B}} was spent; Forest and Throne's two units remain"
    );

    runner.resolve_top();
    assert_eq!(runner.state().objects[&blood].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&graveyard[0]].zone,
        Zone::Hand,
        "the unkicked spell returned the one graveyard creature to hand"
    );
}

/// CR 702.33g + CR 601.2c: with two eligible graveyard creatures the same pool
/// offers the kicker in the live prompt, and accepting it pays the kicked
/// {3}{B} with Throne of Makindi's kicked-only units plus the Swamp and Forest.
#[test]
fn live_kicker_prompt_offers_blood_beckoning_with_two_graveyard_targets() {
    let (mut runner, throne, blood, graveyard) = blood_beckoning_live_prompt_board(2);
    let card_id = runner.state().objects[&blood].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: blood,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("start the Blood Beckoning cast");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                ..
            }
        ),
        "two graveyard creatures make the kicked declaration's targets feasible, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("accept the kicker");
    runner
        .act(GameAction::SelectTargets {
            targets: graveyard.iter().copied().map(TargetRef::Object).collect(),
        })
        .expect("select both graveyard creatures");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay for the kicked cast");
            }
            other => panic!("unexpected prompt while completing the kicked cast: {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the kicked cast completes and returns priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&blood].zone,
        Zone::Stack,
        "the kicked Blood Beckoning completes its cast and reaches the stack"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the kicked {{3}}{{B}} cost consumed the whole four-mana pool"
    );
    assert!(
        spent_sources(&runner, blood).contains(&throne),
        "the kicked cast's payment must name Throne of Makindi"
    );
    assert!(
        !runner.state().objects[&blood].kickers_paid.is_empty(),
        "reach guard: the cast actually declared its kicker"
    );

    runner.resolve_top();
    assert_eq!(runner.state().objects[&blood].zone, Zone::Graveyard);
    for card in graveyard {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "the kicked spell returned both chosen creature cards to hand"
        );
    }
}

/// CR 601.2b + CR 700.2a: Inscription of Abundance's modal placeholder carries
/// only its first mode ("Put two +1/+1 counters on target creature"), which has
/// no legal target on an empty battlefield. The live kicker prompt must still
/// be offered before mode selection; accepting it and choosing the target-player
/// mode then completes the kicked cast.
#[test]
fn live_kicker_prompt_offers_modal_inscription_on_empty_board() {
    let mut scenario = main_phase();
    let inscription = scenario.add_real_card(P0, "Inscription of Abundance", Zone::Hand, db());
    let forests: Vec<ObjectId> = (0..5)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let mut runner = scenario.build();
    for forest in forests {
        activate_fixed(&mut runner, forest, 0);
    }
    let card_id = runner.state().objects[&inscription].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: inscription,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("start the modal kicker cast");
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                ..
            }
        ),
        "the kicker prompt must precede mode selection even when the first mode has no target, got {:?}",
        result.waiting_for
    );
    let result = runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("accept the kicker");
    assert!(
        matches!(result.waiting_for, WaitingFor::ModeChoice { .. }),
        "the kicked modal spell proceeds to mode selection, got {:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the target-player life mode");
    let mut selected_target = false;
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("target P1 with the life-gain mode");
                selected_target = true;
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay for the kicked modal cast");
            }
            other => panic!("unexpected prompt while completing the kicked modal cast: {other:?}"),
        }
    }
    assert!(
        selected_target,
        "the target-player mode must present its player target"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the kicked modal cast completes, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&inscription].zone, Zone::Stack);
    assert!(
        !runner.state().objects[&inscription].kickers_paid.is_empty(),
        "reach guard: the kicked declaration was paid"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the kicked {{3}}{{G}}{{G}} cost consumed the five green mana"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&inscription].zone, Zone::Graveyard);
}

const ILLUMINATE_ORACLE: &str = "Kicker {2}{R} and/or {3}{U} (You may pay an additional {2}{R} and/or {3}{U} as you cast this spell.)\n\
Illuminate deals X damage to target creature. If this spell was kicked with its {2}{R} kicker, it deals X damage to that creature's controller. If this spell was kicked with its {3}{U} kicker, you draw X cards.";

/// CR 104.3a + CR 601.2b + CR 601.2c + CR 608.2b: this engine declares
/// Illuminate's base creature target before its later kicker re-prompt. When
/// P1 concedes at the first kicker prompt, their Grizzly Bears leave the
/// battlefield, but the already-declared-target cast must still be offered the
/// remaining blue kicker (CR 608.2b checks target legality at resolution).
#[test]
fn concede_between_kicker_prompts_keeps_remaining_kicker_offered() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let illuminate = scenario
        .add_spell_to_hand_from_oracle(P0, "Illuminate", false, ILLUMINATE_ORACLE)
        .from_oracle_text_with_keywords(&["Kicker"], ILLUMINATE_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let lands: Vec<ObjectId> = [
        ManaColor::Red,
        ManaColor::Red,
        ManaColor::Blue,
        ManaColor::Green,
        ManaColor::Green,
        ManaColor::Green,
    ]
    .into_iter()
    .map(|color| scenario.add_basic_land(P0, color))
    .collect();
    let mut runner = scenario.build();
    for land in lands {
        activate_fixed(&mut runner, land, 0);
    }
    let card_id = runner.state().objects[&illuminate].card_id;

    runner
        .act(GameAction::CastSpell {
            object_id: illuminate,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("start the Illuminate cast");
    let mut selected_target = false;
    loop {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 1 })
                    .expect("announce X=1");
            }
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(bears)],
                    })
                    .expect("target P1's Grizzly Bears");
                selected_target = true;
            }
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                pending_cast,
                ..
            } => {
                assert!(
                    selected_target || !pending_cast.ability.targets.is_empty(),
                    "the target must already be declared before the kicker prompt"
                );
                break;
            }
            other => panic!("unexpected prompt before the first kicker choice: {other:?}"),
        }
    }

    let result = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the first kicker prompt");
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                ..
            }
        ),
        "the first kicker prompt remains open after P1 concedes, got {:?}",
        result.waiting_for
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "concession removes P1's Grizzly Bears from the battlefield"
    );

    let result = runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("decline the first kicker");
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Kicker { .. },
                ..
            }
        ),
        "the remaining blue kicker must still be offered after the target leaves, got {:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("accept the blue kicker");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::ChooseXValue { max, .. } => {
                runner
                    .act(GameAction::ChooseX { value: max })
                    .expect("announce X for the kicked cast");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay for the kicked cast");
            }
            other => panic!("unexpected prompt while completing the kicked cast: {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the kicked cast completes, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&illuminate].zone, Zone::Stack);
    assert!(
        runner.state().objects[&illuminate]
            .kickers_paid
            .contains(&KickerVariant::Second),
        "the blue kicker was actually paid: {:?}",
        runner.state().objects[&illuminate].kickers_paid
    );
}

/// CR 400.7 + CR 702.33d: a released v0.145.0 save taken after a kicked Kavu
/// Titan was bounced to hand kept its stale `kickers_paid` stamp. Restore must
/// clear that stamp because the bounced card is a new object, so Elfhame
/// Druid's kicked-only green mana cannot offer or pay for an unkicked recast.
#[test]
fn restored_v0_145_save_clears_bounced_kickers_paid_stamp() {
    let mut scenario = main_phase();
    let druid = scenario.add_real_card(P0, "Elfhame Druid", Zone::Battlefield, db());
    let kavu = scenario.add_real_card(P0, "Kavu Titan", Zone::Hand, db());
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let forests: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Battlefield, db()))
        .collect();
    let mut runner = scenario.build();

    activate_fixed(&mut runner, druid, 1);
    for forest in &forests {
        activate_fixed(&mut runner, *forest, 0);
    }
    runner.cast(kavu).accept_optional().commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kavu].zone, Zone::Battlefield);

    activate_fixed(&mut runner, island, 0);
    runner.cast(unsummon).target_object(kavu).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kavu].zone, Zone::Hand);
    assert!(
        runner.state().objects[&kavu].kickers_paid.is_empty(),
        "reach guard: the current writer clears the bounced card's kicker stamp on battlefield exit"
    );

    runner.state_mut().objects.get_mut(&druid).unwrap().tapped = false;
    activate_fixed(&mut runner, druid, 1);
    assert_units_restricted(&runner, &[kicked_property()], 2);

    let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("capture the paused game");
    let kavu_json = save["state"]["objects"][kavu.0.to_string()]
        .as_object_mut()
        .expect("captured Kavu Titan object");
    kavu_json.insert(
        "kickers_paid".to_string(),
        serde_json::to_value(vec![KickerVariant::First]).expect("kicker stamp serializes"),
    );

    let saved: PersistedGameState =
        serde_json::from_value(save).expect("the released v0.145.0-shaped save decodes");
    let restored = saved
        .into_game_state()
        .expect("the released v0.145.0-shaped save restores");
    let mut runner = GameRunner::from_state(restored);

    assert_eq!(runner.state().objects[&kavu].zone, Zone::Hand);
    assert!(
        runner.state().objects[&kavu].kickers_paid.is_empty(),
        "CR 400.7: restore must clear a stale kicker stamp from a card outside Stack and Battlefield"
    );
    assert_units_restricted(&runner, &[kicked_property()], 2);
    assert!(
        !can_cast_object_now(runner.state(), P0, kavu),
        "the restored bounced card must not be offered an unkicked recast on kicked-only mana"
    );
    let rejected = runner.cast(kavu).decline_optional().try_resolve();
    assert!(
        rejected.is_err(),
        "the restored game must not let the bounced Kavu Titan spend kicked-only mana"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        2,
        "the rejected unkicked recast leaves both kicked-only green units unspent"
    );
}
