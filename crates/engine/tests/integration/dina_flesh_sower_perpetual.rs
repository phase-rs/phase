//! Compound perpetual grants on a chosen hand card: "It perpetually gains
//! [keywords] and gets +X/+X, where X is ~'s power" (Dina, Flesh Sower) and "It
//! perpetually gets +1/+1 and gains [keywords]" (By Elspeth's Command).
//!
//! "Perpetually" is digital-only Alchemy with no Comprehensive Rules entry. The
//! rules around it are ordinary: "it" is the card chosen on resolution (CR 608.2c
//! + CR 608.2d), and the dead source's power is last known information (CR 113.7a
//! + CR 608.2h).

use engine::game::combat::AttackTarget;
use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{PerpetualModification, QuantityExpr, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const DINA: &str = "Lifelink\nWhenever you gain life, Dina perpetually gets +1/+1.\nWhen Dina dies, choose a creature card in your hand. It perpetually gains trample and gets +X/+X, where X is Dina's power.";
const BY_ELSPETHS_COMMAND: &str = "At the beginning of combat on your turn, choose one that wasn't chosen during your last combat —\n• Up to one target Soldier perpetually gets +1/+1 and gains flying.\n• Choose a Soldier card in your hand. It perpetually gets +1/+1 and gains vigilance.\n• Create a 1/1 colorless Soldier artifact creature token.";
const CHAPLAINS_BLESSING: &str = "You gain 5 life.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const MURDER: &str = "Destroy target creature.";
const LAST_GASP: &str = "Target creature gets -3/-3 until end of turn.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const GRIM_HARVEST: &str = "Return target creature card from your graveyard to your hand.\nRecover {2}{B} (When a creature is put into your graveyard from the battlefield, you may pay {2}{B}. If you do, return this card from your graveyard to your hand. Otherwise, exile this card.)";
const DIMINISH: &str = "Target creature has base power and toughness 1/1 until end of turn.";
const URBORG_LHURGOYF: &str = "Kicker {U} and/or {B} (You may pay an additional {U} and/or {B} as you cast this spell.)\nAs this creature enters, mill three cards for each time it was kicked.\nUrborg Lhurgoyf's power is equal to the number of creature cards in your graveyard and its toughness is equal to that number plus 1.";
const ANGRY_MOB: &str = "Trample\nDuring your turn, Angry Mob's power and toughness are each equal to 2 plus the number of Swamps your opponents control. During turns other than yours, Angry Mob's power and toughness are each 2.";
const BLITZ_AUTOMATON: &str = "Prototype {2}{R} — 3/2 (You may cast this spell with different mana cost, color, and size. It keeps its abilities and types.)\nHaste";
const SECOND_LITTLE_PIG: &str = "{2}{W/B}{W/B}: This creature perpetually becomes a Boar Spirit with base power and toughness 4/4 and gains flying. Activate only if this creature isn't a Spirit.";
const HIGH_FAE_PRANKSTER: &str = "Flying, Deathtouch\nWhen this creature enters, choose up to one —\n• Perpetually exchange target creature's base power with another target creature's base power.\n• This creature perpetually has base power and toughness 4/1.";
const THREE_TREE_BATTALION: &str = "Look at the top six cards of your library. You may put a creature card with mana value 3 or less from among them onto the battlefield, then conjure a duplicate of that card onto the battlefield. The duplicate perpetually has base power and toughness 1/1. Put the rest on the bottom of your library in a random order.";
const ILLITHID_HARVESTER: &str = "Ceremorphosis — When this creature enters, turn any number of target tapped nontoken creatures face down. They're 2/2 Horror creatures.";
const BAIRD: &str = "At the beginning of your end step, if you control a creature with power greater than its base power, create a 1/1 white Soldier creature token.";
const BATTERING_CRAGHORN: &str = "First strike\nMorph {1}{R}{R} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const BREAK_OPEN: &str = "Turn target face-down creature an opponent controls face up.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const CYBER_CONVERSION: &str =
    "Turn target creature face down. It's a 2/2 Cyberman artifact creature.";
const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const QUICKSILVER_GARGANTUAN: &str =
    "You may have this creature enter as a copy of any creature on the battlefield, except it's 7/7.";
const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn add_dina(scenario: &mut GameScenario, plus_counters: u32) -> ObjectId {
    let mut dina = scenario.add_creature(P0, "Dina, Flesh Sower", 1, 1);
    dina.as_legendary()
        .with_subtypes(vec!["Dryad", "Cleric"])
        .from_oracle_text_with_keywords(&["Lifelink"], DINA);
    if plus_counters > 0 {
        dina.with_plus_counters(plus_counters);
    }
    dina.id()
}

fn add_spell(scenario: &mut GameScenario, name: &str, is_instant: bool, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .id()
}

fn add_bears(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

fn add_baird(scenario: &mut GameScenario) {
    scenario
        .add_creature_from_oracle(P0, "Baird, Argivian Recruiter", 2, 2, BAIRD)
        .as_legendary()
        .with_subtypes(vec!["Human", "Soldier"]);
}

/// A card as the card database parses it.
fn add_db_card(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    let db = crate::support::shared_card_db().expect("integration card database");
    scenario.add_real_card(P0, name, zone, db)
}

fn add_mana(scenario: &mut GameScenario, color: ManaType, count: usize) {
    let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![unit; count]);
}

/// [`add_mana`] once the game runs: the pool empties between steps.
fn fill_pool(runner: &mut GameRunner, color: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(P0, unit);
    }
}

/// One frozen compound record: ±P/±T and the keywords in a single modification.
fn frozen(power: i32, toughness: i32, keywords: Vec<Keyword>) -> PerpetualModification {
    PerpetualModification::ModifyPowerToughness {
        power: QuantityExpr::Fixed { value: power },
        toughness: QuantityExpr::Fixed { value: toughness },
        keywords,
    }
}

fn records(runner: &GameRunner, id: ObjectId) -> &[PerpetualModification] {
    &runner.state().objects[&id].perpetual_mods
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    use engine::game::object_reads::Reader;
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn has_trample(runner: &GameRunner, id: ObjectId) -> bool {
    use engine::game::keywords::object_has_effective_keyword_kind;
    use engine::types::keywords::KeywordKind;
    object_has_effective_keyword_kind(runner.state(), id, KeywordKind::Trample)
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 608.2d: the controller picks the card while the ability resolves. Asserts
/// the prompt's actor and exact candidates, answers it, and requires completion.
fn choose_from_hand(runner: &mut GameRunner, eligible: &[ObjectId], chosen: ObjectId) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0);
            let mut offered = cards.clone();
            offered.sort();
            let mut expected = eligible.to_vec();
            expected.sort();
            assert_eq!(offered, expected, "eligible cards");
        }
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("choose the card");
    assert_settled(runner);
}

/// Resolves Murder on Dina and stops with her dies trigger alone on the stack.
fn murder_dina_leaving_trigger(runner: &mut GameRunner, murder: ObjectId, dina: ObjectId) {
    drop(runner.cast(murder).target_object(dina).commit());
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&dina].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Dina's dies trigger is on the stack"
    );
}

struct BoostedDeath {
    runner: GameRunner,
    dina: ObjectId,
    bears: ObjectId,
    elemental: ObjectId,
}

/// Dina (1/1) with two +1/+1 counters, a perpetual +1/+1 and Giant Growth dies at
/// 7/7 to Murder, leaving her choice prompt open.
fn boosted_dina_dies() -> BoostedDeath {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dina = add_dina(&mut scenario, 2);
    let blessing = add_spell(
        &mut scenario,
        "Chaplain's Blessing",
        false,
        CHAPLAINS_BLESSING,
    );
    let growth = add_spell(&mut scenario, "Giant Growth", true, GIANT_GROWTH);
    let murder = add_spell(&mut scenario, "Murder", true, MURDER);
    let bears = add_bears(&mut scenario);
    let elemental = scenario
        .add_creature_to_hand_from_oracle(P0, "Air Elemental", 4, 4, "Flying")
        .with_subtypes(vec!["Elemental"])
        .id();
    let mut runner = scenario.build();

    runner.cast(blessing).resolve();
    assert_settled(&runner);
    runner.cast(growth).target_object(dina).resolve();
    assert_settled(&runner);
    // Reach-guard: 1 printed + 2 counters + 1 perpetual + 3 Giant Growth.
    assert_eq!(power_toughness(&runner, dina), (Some(7), Some(7)));

    runner.cast(murder).target_object(dina).resolve();
    assert_eq!(runner.state().objects[&dina].zone, Zone::Graveyard);
    BoostedDeath {
        runner,
        dina,
        bears,
        elemental,
    }
}

/// CR 113.7a + CR 608.2h + CR 603.10a: X is Dina's power as she last existed on
/// the battlefield, with every boost, not her graveyard or printed power.
#[test]
fn dina_grants_last_known_power_and_trample_to_the_chosen_card() {
    let BoostedDeath {
        mut runner,
        dina,
        bears,
        elemental,
    } = boosted_dina_dies();
    choose_from_hand(&mut runner, &[bears, elemental], bears);

    assert_eq!(
        records(&runner, bears),
        [frozen(7, 7, vec![Keyword::Trample])]
    );
    assert!(records(&runner, elemental).is_empty());
    assert_eq!(
        records(&runner, dina),
        [frozen(1, 1, vec![])],
        "Dina keeps only her own life-gain edit"
    );

    runner.cast(bears).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(power_toughness(&runner, bears), (Some(9), Some(9)));
    assert!(has_trample(&runner, bears));
}

/// CR 608.2c: "it" is the chosen card, not the first candidate or the source.
#[test]
fn dina_edits_the_second_candidate_when_it_is_chosen() {
    let BoostedDeath {
        mut runner,
        dina,
        bears,
        elemental,
    } = boosted_dina_dies();
    choose_from_hand(&mut runner, &[bears, elemental], elemental);

    assert_eq!(
        records(&runner, elemental),
        [frozen(7, 7, vec![Keyword::Trample])]
    );
    assert!(records(&runner, bears).is_empty());
    assert_eq!(records(&runner, dina), [frozen(1, 1, vec![])]);
}

/// CR 107.1b: Dina dies at -2/-2, so "gets +X/+X" uses zero. Trample still lands.
#[test]
fn dina_dying_with_negative_power_grants_zero_and_trample() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dina = add_dina(&mut scenario, 0);
    let last_gasp = add_spell(&mut scenario, "Last Gasp", true, LAST_GASP);
    let bears = add_bears(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(last_gasp).target_object(dina).resolve();
    assert_eq!(runner.state().objects[&dina].zone, Zone::Graveyard);
    choose_from_hand(&mut runner, &[bears], bears);
    assert_eq!(
        records(&runner, bears),
        [frozen(0, 0, vec![Keyword::Trample])]
    );

    runner.cast(bears).resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, bears), (Some(2), Some(2)));
    assert!(has_trample(&runner, bears));
}

/// Murders a 1/1 Dina with one other card in hand and resolves her dies trigger.
/// Returns that card's id.
fn murder_dina_holding(
    add_card: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dina = add_dina(&mut scenario, 0);
    let murder = add_spell(&mut scenario, "Murder", true, MURDER);
    let card = add_card(&mut scenario);
    let mut runner = scenario.build();

    murder_dina_leaving_trigger(&mut runner, murder, dina);
    runner.pass_both_players();
    (runner, card)
}

/// CR 609.3: with no creature card in hand nothing is chosen, so nothing is
/// edited. In particular the grant must not fall back to the dead source.
#[test]
fn dina_without_a_creature_card_in_hand_edits_nothing() {
    // Reach-guard: the same death with a creature card in hand does edit it.
    let (mut runner, bears) = murder_dina_holding(add_bears);
    choose_from_hand(&mut runner, &[bears], bears);
    assert_eq!(
        records(&runner, bears),
        [frozen(1, 1, vec![Keyword::Trample])]
    );

    let (runner, bolt) =
        murder_dina_holding(|scenario| add_spell(scenario, "Lightning Bolt", true, LIGHTNING_BOLT));
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    for (id, object) in runner.state().objects.iter() {
        assert!(
            object.perpetual_mods.is_empty(),
            "{id:?} must not be edited: {:?}",
            object.perpetual_mods
        );
    }
}

/// CR 400.7 + CR 608.2h: Dina back in hand is a new object. She can be the chosen
/// card, but X is still the 3 power she had on the battlefield, not her current 1.
#[test]
fn dina_returned_to_hand_can_be_chosen_and_uses_last_known_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dina = add_dina(&mut scenario, 2);
    let murder = add_spell(&mut scenario, "Murder", true, MURDER);
    let harvest = add_spell(&mut scenario, "Grim Harvest", true, GRIM_HARVEST);
    let bears = add_bears(&mut scenario);
    let mut runner = scenario.build();

    murder_dina_leaving_trigger(&mut runner, murder, dina);
    runner.cast(harvest).target_object(dina).resolve();
    assert_eq!(runner.state().objects[&dina].zone, Zone::Hand);
    assert_eq!(power_toughness(&runner, dina).0, Some(1));

    choose_from_hand(&mut runner, &[dina, bears], dina);
    assert_eq!(
        records(&runner, dina),
        [frozen(3, 3, vec![Keyword::Trample])]
    );
    assert!(records(&runner, bears).is_empty());
}

/// The gets-first order after a card choice: "it" is bound by the choice, so the
/// keyword rider joins the +1/+1 in one record.
#[test]
fn by_elspeths_command_mode_two_edits_the_chosen_soldier_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "By Elspeth's Command", BY_ELSPETHS_COMMAND);
    let vanguard = scenario
        .add_creature_to_hand(P0, "Elite Vanguard", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .id();
    let bears = add_bears(&mut scenario);
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::BeginCombat);
    match &runner.state().waiting_for {
        WaitingFor::AbilityModeChoice { player, modal, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(modal.mode_count, 3);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the second mode");
    runner.pass_both_players();
    choose_from_hand(&mut runner, &[vanguard], vanguard);

    assert_eq!(
        records(&runner, vanguard),
        [frozen(1, 1, vec![Keyword::Vigilance])]
    );
    assert!(records(&runner, bears).is_empty());
}

/// CR 208.4b: base power and toughness ignore an effect that modifies without
/// setting.
fn base_power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    use engine::game::object_reads::Reader;
    let object = &runner.state().objects[&id];
    (
        object.effective_base_power(Reader::Outside),
        object.effective_base_toughness(Reader::Outside),
    )
}

/// Murders a 1/1 Dina and gives the +1/+1 and trample to `add_card`'s creature.
/// Also returns the id of the spell held beside it.
fn boost_holding(
    add_card: impl FnOnce(&mut GameScenario) -> ObjectId,
    (name, text): (&str, &str),
) -> (GameRunner, ObjectId, ObjectId) {
    let mut spell = None;
    let (mut runner, card) = murder_dina_holding(|scenario| {
        spell = Some(add_spell(scenario, name, true, text));
        add_card(scenario)
    });
    choose_from_hand(&mut runner, &[card], card);
    assert_eq!(
        records(&runner, card),
        [frozen(1, 1, vec![Keyword::Trample])]
    );
    (runner, card, spell.expect("the spell was added"))
}

/// CR 613.4a + CR 613.4c: the bonus applies on top of the power and toughness the
/// creature's own ability defines, and it follows that ability as the count changes.
#[test]
fn dina_bonus_stays_on_urborg_lhurgoyf() {
    let (mut runner, lhurgoyf, harvest) = boost_holding(
        |scenario| {
            scenario
                .add_creature_to_hand(P0, "Urborg Lhurgoyf", 0, 0)
                .with_subtypes(vec!["Lhurgoyf"])
                .from_oracle_text_with_keywords(&["Kicker"], URBORG_LHURGOYF)
                .id()
        },
        ("Grim Harvest", GRIM_HARVEST),
    );
    let dina = *runner
        .state()
        .objects
        .iter()
        .find(|(_, object)| object.name == "Dina, Flesh Sower")
        .expect("Dina exists")
        .0;

    runner.cast(lhurgoyf).decline_optional().resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&lhurgoyf].zone, Zone::Battlefield);
    // Dina is the only creature card in the graveyard: 1/2, plus 1/1.
    assert_eq!(power_toughness(&runner, lhurgoyf), (Some(2), Some(3)));
    assert!(has_trample(&runner, lhurgoyf));
    assert_eq!(base_power_toughness(&runner, lhurgoyf), (Some(1), Some(2)));

    runner.cast(harvest).target_object(dina).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&dina].zone, Zone::Hand);
    // No creature card is left in the graveyard: 0/1, plus 1/1.
    assert_eq!(power_toughness(&runner, lhurgoyf), (Some(1), Some(2)));
    assert!(has_trample(&runner, lhurgoyf));
    assert_eq!(
        records(&runner, lhurgoyf),
        [frozen(1, 1, vec![Keyword::Trample])]
    );
}

/// CR 613.4b + CR 613.4c: Diminish sets the base, then the bonus applies.
#[test]
fn dina_bonus_stays_on_top_of_a_base_power_setter() {
    let (mut runner, bears, diminish) = boost_holding(add_bears, ("Diminish", DIMINISH));
    runner.cast(bears).resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, bears), (Some(3), Some(3)));

    runner.cast(diminish).target_object(bears).resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, bears), (Some(2), Some(2)));
    assert!(has_trample(&runner, bears));
}

/// CR 613.4b + CR 613.4c: Angry Mob's conditional ability sets 2/2 on your turn
/// with no opposing Swamp, then the bonus applies.
#[test]
fn dina_bonus_stays_on_a_dynamic_base_power_setter() {
    let (mut runner, mob) = murder_dina_holding(|scenario| {
        scenario
            .add_creature_to_hand(P0, "Angry Mob", 2, 2)
            .with_subtypes(vec!["Human"])
            .from_oracle_text_with_keywords(&["Trample"], ANGRY_MOB)
            .id()
    });
    choose_from_hand(&mut runner, &[mob], mob);
    // Trample is printed, so the record is what proves the grant landed.
    assert_eq!(
        records(&runner, mob),
        [frozen(1, 1, vec![Keyword::Trample])]
    );

    runner.cast(mob).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&mob].zone, Zone::Battlefield);
    assert_eq!(power_toughness(&runner, mob), (Some(3), Some(3)));
}

/// CR 719.3b + CR 613.4c: a prototyped spell and its permanent are 3/2, and the
/// bonus applies to both.
#[test]
fn dina_bonus_stays_on_a_prototyped_creature() {
    let (mut runner, automaton) = murder_dina_holding(|scenario| {
        add_baird(scenario);
        scenario.with_mana_pool(
            P0,
            (0..3)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        scenario
            .add_creature_to_hand(P0, "Blitz Automaton", 6, 4)
            .as_artifact_creature()
            .with_subtypes(vec!["Construct"])
            .from_oracle_text_with_keywords(&["Prototype", "Haste"], BLITZ_AUTOMATON)
            .with_mana_cost(ManaCost::generic(7))
            .id()
    });
    choose_from_hand(&mut runner, &[automaton], automaton);
    assert_eq!(
        records(&runner, automaton),
        [frozen(1, 1, vec![Keyword::Trample])]
    );

    drop(
        runner
            .cast(automaton)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .commit(),
    );
    let on_stack = &runner.state().objects[&automaton];
    assert_eq!(on_stack.zone, Zone::Stack);
    assert!(on_stack.prototype_form.is_some(), "cast prototyped");
    assert_eq!(
        power_toughness(&runner, automaton),
        (Some(4), Some(3)),
        "on the stack"
    );
    assert_eq!(
        base_power_toughness(&runner, automaton),
        (Some(3), Some(2)),
        "base on the stack"
    );

    runner.pass_both_players();
    assert_settled(&runner);
    let permanent = &runner.state().objects[&automaton];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert!(permanent.prototype_form.is_some(), "still prototyped");
    assert_eq!(
        power_toughness(&runner, automaton),
        (Some(4), Some(3)),
        "on the battlefield"
    );
    assert!(has_trample(&runner, automaton));
    assert_eq!(
        base_power_toughness(&runner, automaton),
        (Some(3), Some(2)),
        "base on the battlefield"
    );
    advance_to(&mut runner, P0, Phase::End);
    assert_eq!(soldier_tokens(&runner), 1);
}

/// CR 708.2 + CR 708.4 + CR 708.8: the bonus belongs to the card under the face-down
/// spell. A setter on the face-down creature leaves it out, and the creature has it
/// once it is turned face up.
#[test]
fn dina_bonus_survives_a_face_down_cast() {
    let mut diminish = None;
    let (mut runner, craghorn) = murder_dina_holding(|scenario| {
        diminish = Some(add_spell(scenario, "Diminish", true, DIMINISH));
        scenario.with_mana_pool(
            P0,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        scenario
            .add_creature_to_hand(P0, "Battering Craghorn", 3, 1)
            .with_subtypes(vec!["Goat", "Beast"])
            .from_oracle_text_with_keywords(&["First strike", "Morph"], BATTERING_CRAGHORN)
            .with_mana_cost(ManaCost::generic(4))
            .id()
    });
    choose_from_hand(&mut runner, &[craghorn], craghorn);
    assert_eq!(
        records(&runner, craghorn),
        [frozen(1, 1, vec![Keyword::Trample])]
    );

    runner
        .cast(craghorn)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&craghorn];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(object.face_down);
    assert_eq!(power_toughness(&runner, craghorn), (Some(2), Some(2)));

    runner
        .cast(diminish.expect("Diminish is in hand"))
        .target_object(craghorn)
        .resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, craghorn), (Some(1), Some(1)));

    runner
        .act(GameAction::TurnFaceUp {
            object_id: craghorn,
            x: Some(0),
        })
        .expect("pay the morph cost");
    assert!(!runner.state().objects[&craghorn].face_down);
    assert_eq!(power_toughness(&runner, craghorn), (Some(2), Some(2)));

    advance_to(&mut runner, P1, Phase::Upkeep);
    assert_eq!(power_toughness(&runner, craghorn), (Some(4), Some(2)));
    assert!(has_trample(&runner, craghorn));
}

/// CR 613.4b + CR 613.4c: a perpetual base power and toughness is still a base, so
/// the earlier bonus applies on top of it, and on top of a later setter.
#[test]
fn dina_bonus_stays_on_a_perpetual_base_power_setter() {
    let (mut runner, prankster, diminish) = boost_holding(
        |scenario| {
            scenario
                .add_creature_to_hand(P0, "High Fae Prankster", 1, 4)
                .with_subtypes(vec!["Faerie", "Rogue"])
                .from_oracle_text_with_keywords(&["Flying", "Deathtouch"], HIGH_FAE_PRANKSTER)
                .id()
        },
        ("Diminish", DIMINISH),
    );

    runner.cast(prankster).resolve();
    assert_eq!(power_toughness(&runner, prankster), (Some(2), Some(5)));
    match &runner.state().waiting_for {
        WaitingFor::AbilityModeChoice { player, modal, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(modal.mode_count, 2);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the second mode");
    runner.pass_both_players();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, prankster), (Some(5), Some(2)));
    assert_eq!(base_power_toughness(&runner, prankster), (Some(4), Some(1)));

    runner.cast(diminish).target_object(prankster).resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, prankster), (Some(2), Some(2)));
}

/// CR 613.4b + CR 613.4c: the bonus also applies on top of the base power and
/// toughness of a perpetual "becomes".
#[test]
fn dina_bonus_stays_on_a_perpetual_become() {
    let (mut runner, pig) = murder_dina_holding(|scenario| {
        scenario.with_mana_pool(
            P0,
            (0..4)
                .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
                .collect(),
        );
        scenario
            .add_creature_to_hand(P0, "Second Little Pig", 2, 3)
            .with_subtypes(vec!["Boar"])
            .from_oracle_text(SECOND_LITTLE_PIG)
            .id()
    });
    choose_from_hand(&mut runner, &[pig], pig);
    runner.cast(pig).resolve();
    assert_settled(&runner);
    assert_eq!(power_toughness(&runner, pig), (Some(3), Some(4)));

    runner.activate(pig, 0).resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&pig];
    assert!(object.has_keyword(&Keyword::Flying), "the ability resolved");
    assert_eq!(power_toughness(&runner, pig), (Some(5), Some(5)));
    assert_eq!(base_power_toughness(&runner, pig), (Some(4), Some(4)));
    assert!(has_trample(&runner, pig));
}

/// Passes priority, attacking and blocking with nothing, until `player` has the
/// given step with an empty stack.
fn advance_to(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..200 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::Priority { .. }
                if state.active_player == player
                    && state.phase == phase
                    && state.stack.is_empty() =>
            {
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no block");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order the triggers as listed");
            }
            other => panic!("unexpected prompt before {player:?} {phase:?}: {other:?}"),
        }
    }
    panic!("never reached {player:?} {phase:?}");
}

fn tokens_named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    let objects = runner.state().objects.values();
    objects
        .filter(|object| object.is_token && object.name == name)
        .map(|object| object.id)
        .collect()
}

fn soldier_tokens(runner: &GameRunner) -> usize {
    tokens_named(runner, "Soldier Token").len()
}

/// Three Tree Battalion conjures a 1/1 duplicate of Dina, whose lifelink attack
/// gives it a perpetual +1/+1. Illithid Harvester then turns it face down in the
/// opponent's main phase. Returns the runner, the duplicate and `spell` in the
/// opponent's hand, with one Soldier already made by Baird.
fn duplicate_turned_face_down((name, text): (&str, &str)) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_baird(&mut scenario);
    let filler = ["Island"; 12];
    scenario.with_library_top(P0, &filler);
    scenario.with_library_top(P1, &filler);
    let dina = {
        let mut dina = scenario.add_creature_to_library_top(P0, "Dina, Flesh Sower", 1, 1);
        dina.as_legendary()
            .with_subtypes(vec!["Dryad", "Cleric"])
            .from_oracle_text_with_keywords(&["Lifelink"], DINA);
        dina.id()
    };
    let battalion = add_spell(
        &mut scenario,
        "Three Tree Battalion",
        true,
        THREE_TREE_BATTALION,
    );
    let harvester = scenario
        .add_creature_to_hand_from_oracle(P1, "Illithid Harvester", 4, 4, ILLITHID_HARVESTER)
        .with_subtypes(vec!["Horror"])
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, name, true, text)
        .id();
    let mut runner = scenario.build();

    runner.cast(battalion).resolve();
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            player,
            selectable_cards,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*selectable_cards, [dina]);
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![dina] })
        .expect("put Dina onto the battlefield");
    // Battalion's last sentence is a known misparse: it asks for one card to put on
    // the bottom instead of moving the rest there. Any answer will do.
    if let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for {
        let cards = vec![cards[0]];
        runner
            .act(GameAction::SelectCards { cards })
            .expect("put a card on the bottom");
    }
    let candidates = match &runner.state().waiting_for {
        WaitingFor::ChooseLegend { candidates, .. } => candidates.clone(),
        other => panic!("expected ChooseLegend, got {other:?}"),
    };
    assert_eq!(candidates.len(), 2, "Dina and her duplicate");
    let set_to_one = PerpetualModification::SetBasePowerToughness {
        power: 1,
        toughness: 1,
    };
    let duplicate = *candidates
        .iter()
        .find(|id| records(&runner, **id) == [set_to_one.clone()])
        .expect("the duplicate has the perpetual 1/1");
    assert_ne!(duplicate, dina);
    runner
        .act(GameAction::ChooseLegend { keep: duplicate })
        .expect("keep the duplicate");

    advance_to(&mut runner, P1, Phase::PreCombatMain);
    assert_eq!(soldier_tokens(&runner), 0, "no boosted creature yet");
    advance_to(&mut runner, P0, Phase::PreCombatMain);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(duplicate, AttackTarget::Player(P1))])
        .expect("the duplicate attacks");
    advance_to(&mut runner, P0, Phase::PostCombatMain);
    let object = &runner.state().objects[&duplicate];
    assert!(object.tapped);
    assert_eq!(
        records(&runner, duplicate),
        [set_to_one, frozen(1, 1, vec![])]
    );
    assert_eq!(base_power_toughness(&runner, duplicate), (Some(1), Some(1)));
    assert_eq!(power_toughness(&runner, duplicate), (Some(2), Some(2)));

    advance_to(&mut runner, P0, Phase::End);
    assert_eq!(soldier_tokens(&runner), 1, "Baird sees power 2 over base 1");

    advance_to(&mut runner, P1, Phase::PreCombatMain);
    drop(runner.cast(harvester).commit());
    runner.pass_both_players();
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P1);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(duplicate)));
        }
        other => panic!("expected TriggerTargetSelection, got {other:?}"),
    }
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(duplicate)],
        })
        .expect("target the duplicate");
    runner.pass_both_players();
    assert_settled(&runner);
    assert!(runner.state().objects[&duplicate].face_down);
    assert_eq!(power_toughness(&runner, duplicate), (Some(2), Some(2)));
    (runner, duplicate, spell)
}

/// CR 708.2 + CR 208.4b: the face-down body is a 2/2 with base power 2, whatever a
/// perpetual effect set on the face under it, so Baird makes no second Soldier.
#[test]
fn a_face_down_duplicate_has_the_base_of_its_face_down_body() {
    let (mut runner, duplicate, _) = duplicate_turned_face_down(("Break Open", BREAK_OPEN));
    let base = base_power_toughness(&runner, duplicate);
    advance_to(&mut runner, P0, Phase::End);
    assert_eq!(
        (base, soldier_tokens(&runner)),
        ((Some(2), Some(2)), 1),
        "base power and toughness, Soldiers"
    );
}

/// CR 708.8: turned face up, the duplicate has its perpetual 1/1 base again.
#[test]
fn turning_the_duplicate_face_up_restores_its_perpetual_base() {
    let (mut runner, duplicate, break_open) =
        duplicate_turned_face_down(("Break Open", BREAK_OPEN));
    runner.cast(break_open).target_object(duplicate).resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&duplicate];
    assert!(!object.face_down);
    assert_eq!(object.name, "Dina, Flesh Sower");
    assert_eq!(base_power_toughness(&runner, duplicate), (Some(1), Some(1)));
    assert_eq!(power_toughness(&runner, duplicate), (Some(2), Some(2)));

    advance_to(&mut runner, P0, Phase::End);
    assert_eq!(soldier_tokens(&runner), 2);
}

/// CR 708.9: a face-down duplicate returned to hand has its perpetual 1/1 base again.
#[test]
fn a_face_down_duplicate_returned_to_hand_has_its_perpetual_base() {
    let (mut runner, duplicate, unsummon) = duplicate_turned_face_down(("Unsummon", UNSUMMON));
    runner.cast(unsummon).target_object(duplicate).resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&duplicate];
    assert_eq!(object.zone, Zone::Hand);
    assert_eq!(object.name, "Dina, Flesh Sower");
    assert_eq!(base_and_live(&runner, duplicate), [1, 1, 2, 2]);
}

/// Base and live power and toughness: `[base power, base toughness, power, toughness]`.
fn base_and_live(runner: &GameRunner, id: ObjectId) -> [i32; 4] {
    let (base, live) = (
        base_power_toughness(runner, id),
        power_toughness(runner, id),
    );
    [base.0, base.1, live.0, live.1].map(|value| value.expect("a creature has it"))
}

/// Advances to P0's end step and returns `id`'s base and live power and toughness from
/// before that, with the number of Soldiers Baird has made.
fn values_and_soldiers(runner: &mut GameRunner, id: ObjectId) -> ([i32; 4], usize) {
    let values = base_and_live(runner, id);
    advance_to(runner, P0, Phase::End);
    (values, soldier_tokens(runner))
}

/// CR 208.4b: the bonus modifies without setting, so an ordinary creature keeps its
/// printed base, and Baird sees power 3 over base 2.
#[test]
fn baird_counts_the_bonus_on_an_ordinary_creature() {
    let (mut runner, bears) = murder_dina_holding(|scenario| {
        add_baird(scenario);
        add_bears(scenario)
    });
    choose_from_hand(&mut runner, &[bears], bears);
    runner.cast(bears).resolve();
    assert_settled(&runner);
    assert!(has_trample(&runner, bears));
    assert_eq!(values_and_soldiers(&mut runner, bears), ([2, 2, 3, 3], 1));

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_baird(&mut scenario);
    add_dina(&mut scenario, 0);
    let bears = add_bears(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(bears).resolve();
    assert_settled(&runner);
    assert_eq!(
        values_and_soldiers(&mut runner, bears),
        ([2, 2, 2, 2], 0),
        "without the bonus"
    );
}

/// CR 716.3b + CR 716.4 + CR 208.4b: the Adventure half does not take the bonus out of
/// the Giant, and does not turn it into base power.
#[test]
fn dina_bonus_stays_out_of_the_base_after_an_adventure() {
    let (mut runner, giant) = murder_dina_holding(|scenario| {
        add_baird(scenario);
        add_mana(scenario, ManaType::Red, 5);
        add_db_card(scenario, "Bonecrusher Giant", Zone::Hand)
    });
    choose_from_hand(&mut runner, &[giant], giant);
    runner
        .cast(giant)
        .adventure_face(false)
        .target_player(P1)
        .resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
    assert_eq!(runner.life(P1), 18, "Stomp resolved");

    runner.cast(giant).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Battlefield);
    assert_eq!(values_and_soldiers(&mut runner, giant), ([4, 3, 5, 4], 1));
}

/// CR 710.2 + CR 710.4 + CR 208.4b: a flip card that flipped and went back to hand has
/// its normal half again, with the bonus and without counting it as base power.
#[test]
fn dina_bonus_stays_out_of_the_base_after_a_flip() {
    let (mut runner, akki, unsummon) = boost_holding(
        |scenario| {
            for _ in 0..8 {
                scenario.add_basic_land(P0, ManaColor::Red);
            }
            add_db_card(scenario, "Akki Lavarunner", Zone::Hand)
        },
        ("Unsummon", UNSUMMON),
    );
    runner.cast(akki).resolve();
    assert_settled(&runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(akki, AttackTarget::Player(P1))])
        .expect("Akki Lavarunner has haste");
    advance_to(&mut runner, P0, Phase::PostCombatMain);
    let object = &runner.state().objects[&akki];
    assert!(object.flipped, "it dealt damage to an opponent");
    assert_eq!(object.name, "Tok-Tok, Volcano Born");
    assert_eq!(
        base_power_toughness(&runner, akki),
        (Some(2), Some(2)),
        "Tok-Tok's own base"
    );

    runner.cast(unsummon).target_object(akki).resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&akki];
    assert_eq!(object.zone, Zone::Hand);
    assert!(!object.flipped);
    runner.cast(akki).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&akki].name, "Akki Lavarunner");
    assert_eq!(base_and_live(&runner, akki), [1, 1, 2, 2]);
}

/// Mutates `spell` onto `host` and puts it on the given side.
fn mutate(runner: &mut GameRunner, spell: ObjectId, host: ObjectId, side: MergeSide) {
    drop(
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(host)
            .commit(),
    );
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::MutateMergeChoice {
            player: P0, merging_id, target_id
        } if merging_id == spell && target_id == host)
    );
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .expect("choose the side");
    runner.pass_both_players();
    assert_settled(runner);
}

/// CR 731.2a + CR 208.4b: the merged permanent has the power and toughness of its
/// topmost card, whose bonus is not base power.
#[test]
fn dina_bonus_stays_out_of_the_base_of_a_mutated_permanent() {
    let mut host = None;
    let (mut runner, gemrazer, diminish) = boost_holding(
        |scenario| {
            add_baird(scenario);
            add_mana(scenario, ManaType::Green, 3);
            host = Some(add_db_card(scenario, "Grizzly Bears", Zone::Battlefield));
            add_db_card(scenario, "Gemrazer", Zone::Hand)
        },
        ("Diminish", DIMINISH),
    );
    let host = host.expect("the host was added");
    mutate(&mut runner, gemrazer, host, MergeSide::Top);
    assert_eq!(runner.state().objects[&host].name, "Gemrazer");
    assert_eq!(
        values_and_soldiers(&mut runner, host),
        ([4, 4, 5, 5], 1),
        "boosted card on top"
    );
    // CR 613.4b + CR 613.4c: the bonus applies on top of a later setter.
    runner.cast(diminish).target_object(host).resolve();
    assert_settled(&runner);
    assert_eq!(base_and_live(&runner, host), [1, 1, 2, 2], "Diminish");

    let mut under = None;
    let (mut runner, bears) = murder_dina_holding(|scenario| {
        add_baird(scenario);
        add_mana(scenario, ManaType::Green, 3);
        under = Some(add_db_card(scenario, "Gemrazer", Zone::Hand));
        add_bears(scenario)
    });
    let under = under.expect("Gemrazer was added");
    choose_from_hand(&mut runner, &[under, bears], bears);
    runner.cast(bears).resolve();
    assert_settled(&runner);
    mutate(&mut runner, under, bears, MergeSide::Bottom);
    assert_eq!(runner.state().objects[&bears].name, "Grizzly Bears");
    assert_eq!(
        values_and_soldiers(&mut runner, bears),
        ([2, 2, 3, 3], 1),
        "a card under the boosted one"
    );
}

/// CR 731.2a + CR 708.2 + CR 708.9: a boosted card buried face down in a pile adds
/// nothing to it when Diminish makes the pile 1/1. The card has its bonus again once
/// the pile dies.
#[test]
fn a_buried_face_down_card_keeps_its_bonus_out_of_the_pile() {
    let (mut gemrazer, mut diminish, mut murder) = (None, None, None);
    let (mut runner, craghorn) = murder_dina_holding(|scenario| {
        add_mana(scenario, ManaType::Green, 6);
        gemrazer = Some(add_db_card(scenario, "Gemrazer", Zone::Hand));
        diminish = Some(add_spell(scenario, "Diminish", true, DIMINISH));
        murder = Some(add_spell(scenario, "Murder", true, MURDER));
        add_db_card(scenario, "Battering Craghorn", Zone::Hand)
    });
    let gemrazer = gemrazer.expect("Gemrazer was added");
    choose_from_hand(&mut runner, &[gemrazer, craghorn], craghorn);
    runner
        .cast(craghorn)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    assert_settled(&runner);
    assert!(runner.state().objects[&craghorn].face_down);
    mutate(&mut runner, gemrazer, craghorn, MergeSide::Top);
    assert_eq!(runner.state().objects[&craghorn].name, "Gemrazer");
    assert_eq!(base_and_live(&runner, craghorn), [4, 4, 4, 4]);

    let diminish = diminish.expect("Diminish was added");
    runner.cast(diminish).target_object(craghorn).resolve();
    assert_settled(&runner);
    assert_eq!(base_and_live(&runner, craghorn), [1, 1, 1, 1], "Diminish");

    let murder = murder.expect("Murder was added");
    runner.cast(murder).target_object(craghorn).resolve();
    let object = &runner.state().objects[&craghorn];
    assert_eq!(object.zone, Zone::Graveyard);
    assert_eq!(object.name, "Battering Craghorn");
    assert_eq!(base_and_live(&runner, craghorn), [3, 1, 4, 2]);
}

/// CR 613.4a + CR 613.4c + CR 707.2: the ability a copy of a boosted Urborg Lhurgoyf
/// has defines its base, and the copied bonus applies on top.
#[test]
fn a_copy_of_a_boosted_lhurgoyf_has_the_bonus() {
    let mut copies = None;
    let (mut runner, lhurgoyf) = murder_dina_holding(|scenario| {
        let clone = scenario
            .add_creature_to_hand_from_oracle(P0, "Clone", 0, 0, CLONE)
            .id();
        let counterpart = add_spell(scenario, "Cackling Counterpart", true, CACKLING_COUNTERPART);
        copies = Some((clone, counterpart));
        scenario
            .add_creature_to_hand(P0, "Urborg Lhurgoyf", 0, 0)
            .with_subtypes(vec!["Lhurgoyf"])
            .from_oracle_text_with_keywords(&["Kicker"], URBORG_LHURGOYF)
            .id()
    });
    let (clone, counterpart) = copies.expect("the copy cards were added");
    choose_from_hand(&mut runner, &[clone, lhurgoyf], lhurgoyf);
    runner.cast(lhurgoyf).decline_optional().resolve();
    runner
        .cast(clone)
        .replacement_choice(0)
        .copy_target(lhurgoyf)
        .resolve();
    runner.cast(counterpart).target_object(lhurgoyf).resolve();
    assert_settled(&runner);
    let token = tokens_named(&runner, "Urborg Lhurgoyf")[0];
    // Dina is the only creature card in the graveyard: 1/2, plus 1/1.
    assert_eq!(
        [lhurgoyf, clone, token].map(|id| base_and_live(&runner, id)),
        [[1, 2, 2, 3]; 3],
        "original, Clone, token"
    );
}

/// CR 707.2 + CR 208.4b: a copy of a boosted creature has the bonus too, still not as
/// base power. A copy exception that sets power and toughness leaves no bonus.
#[test]
fn dina_bonus_stays_out_of_the_base_of_a_copy() {
    for (name, power, toughness, text, expected) in [
        ("Clone", 0, 0, CLONE, [2, 2, 3, 3]),
        (
            "Quicksilver Gargantuan",
            7,
            7,
            QUICKSILVER_GARGANTUAN,
            [7, 7, 7, 7],
        ),
    ] {
        let mut copy = None;
        let (mut runner, bears) = murder_dina_holding(|scenario| {
            copy = Some(
                scenario
                    .add_creature_to_hand_from_oracle(P0, name, power, toughness, text)
                    .id(),
            );
            add_bears(scenario)
        });
        let copy = copy.expect("the copy was added");
        choose_from_hand(&mut runner, &[copy, bears], bears);
        runner.cast(bears).resolve();
        runner
            .cast(copy)
            .replacement_choice(0)
            .copy_target(bears)
            .resolve();
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&copy].name, "Grizzly Bears");
        assert_eq!(base_and_live(&runner, copy), expected, "{name}");
    }

    let (mut runner, bears, counterpart) =
        boost_holding(add_bears, ("Cackling Counterpart", CACKLING_COUNTERPART));
    runner.cast(bears).resolve();
    runner.cast(counterpart).target_object(bears).resolve();
    assert_settled(&runner);
    let token = tokens_named(&runner, "Grizzly Bears")[0];
    assert_eq!(base_and_live(&runner, token), [2, 2, 3, 3], "token copy");
}

/// CR 734.1 + CR 708.4 + CR 208.4b: Three Tree Battalion's 1/1 duplicate of Willbender
/// goes back to hand and gets the bonus there. A cancelled face-down cast gives the card
/// back with its 1/1 base and the bonus.
#[test]
fn a_cancelled_face_down_cast_keeps_the_duplicates_base_and_bonus() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dina = add_dina(&mut scenario, 0);
    let willbender = add_db_card(&mut scenario, "Willbender", Zone::Library);
    add_mana(&mut scenario, ManaType::Blue, 5);
    let battalion = add_spell(
        &mut scenario,
        "Three Tree Battalion",
        true,
        THREE_TREE_BATTALION,
    );
    let unsummon = add_spell(&mut scenario, "Unsummon", true, UNSUMMON);
    let murder = add_spell(&mut scenario, "Murder", true, MURDER);
    let mut runner = scenario.build();

    runner.cast(battalion).resolve();
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            player,
            selectable_cards,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*selectable_cards, [willbender]);
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![willbender],
        })
        .expect("put Willbender onto the battlefield");
    assert_settled(&runner);
    let set_to_one = PerpetualModification::SetBasePowerToughness {
        power: 1,
        toughness: 1,
    };
    let duplicate = *runner
        .state()
        .objects
        .iter()
        .find(|(_, object)| object.perpetual_mods == [set_to_one.clone()])
        .expect("the duplicate has the perpetual 1/1")
        .0;
    assert_ne!(duplicate, willbender);
    assert_eq!(runner.state().objects[&duplicate].name, "Willbender");

    runner.cast(unsummon).target_object(duplicate).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&duplicate].zone, Zone::Hand);
    murder_dina_leaving_trigger(&mut runner, murder, dina);
    runner.pass_both_players();
    choose_from_hand(&mut runner, &[duplicate], duplicate);
    assert_eq!(
        records(&runner, duplicate),
        [set_to_one, frozen(1, 1, vec![Keyword::Trample])]
    );

    let card_id = runner.state().objects[&duplicate].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: duplicate,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Willbender");
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("cast it face down");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "expected ManaPayment, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().objects[&duplicate].face_down);
    runner
        .act(GameAction::CancelCast)
        .expect("cancel during payment");
    assert_settled(&runner);
    let object = &runner.state().objects[&duplicate];
    assert_eq!(object.zone, Zone::Hand);
    assert!(!object.face_down);
    assert_eq!(object.name, "Willbender");
    assert_eq!(base_and_live(&runner, duplicate), [1, 1, 2, 2], "cancelled");

    runner
        .cast(duplicate)
        .alternative_cast(AlternativeCastDecision::Normal)
        .resolve();
    assert_settled(&runner);
    let object = &runner.state().objects[&duplicate];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(!object.face_down);
    assert_eq!(base_and_live(&runner, duplicate), [1, 1, 2, 2], "cast");
    assert!(has_trample(&runner, duplicate));
}

/// CR 613.4b + CR 708.2: High Fae Prankster is turned face down in response to its
/// second mode. The mode sets the base of the face-down body, and the bonus of the card
/// under it stays out.
#[test]
fn a_perpetual_setter_reaches_a_prankster_turned_face_down_in_response() {
    let (mut runner, prankster, conversion) = boost_holding(
        |scenario| {
            scenario
                .add_creature_to_hand(P0, "High Fae Prankster", 1, 4)
                .with_subtypes(vec!["Faerie", "Rogue"])
                .from_oracle_text_with_keywords(&["Flying", "Deathtouch"], HIGH_FAE_PRANKSTER)
                .id()
        },
        ("Cyber Conversion", CYBER_CONVERSION),
    );
    runner.cast(prankster).resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AbilityModeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the second mode");
    assert_eq!(runner.state().stack.len(), 1, "the trigger is on the stack");

    drop(runner.cast(conversion).target_object(prankster).commit());
    assert_eq!(runner.state().stack.len(), 2);
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "only the trigger is left");
    assert!(runner.state().objects[&prankster].face_down);
    assert_eq!(base_and_live(&runner, prankster), [2, 2, 2, 2]);

    runner.pass_both_players();
    assert_settled(&runner);
    assert!(runner.state().objects[&prankster].face_down);
    assert_eq!(base_and_live(&runner, prankster), [4, 1, 4, 1]);
}

/// Rothga's boon gives Village Messenger +1/+1 as it is cast, and nobody casts a spell
/// in the opponent's turn, so at P0's next upkeep it is Moonrise Intruder. Stops in P0's
/// main phase. Returns the runner, the creature and the instant held beside it.
fn boosted_intruder((name, text): (&str, &str)) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let filler = ["Forest"; 6];
    scenario.with_library_top(P0, &filler);
    scenario.with_library_top(P1, &filler);
    add_mana(&mut scenario, ManaType::Green, 4);
    add_mana(&mut scenario, ManaType::Red, 1);
    let rothga = add_db_card(&mut scenario, "Rothga, Bonded Engulfer", Zone::Hand);
    let messenger = add_db_card(&mut scenario, "Village Messenger", Zone::Hand);
    let spell = add_spell(&mut scenario, name, true, text);
    let mut runner = scenario.build();

    for card in [rothga, messenger] {
        runner.cast(card).resolve();
        runner.advance_until_stack_empty();
        assert_settled(&runner);
    }
    assert_eq!(runner.state().objects[&messenger].name, "Village Messenger");
    assert_eq!(base_and_live(&runner, messenger), [1, 1, 2, 2]);

    advance_to(&mut runner, P1, Phase::End);
    advance_to(&mut runner, P0, Phase::PreCombatMain);
    assert_eq!(runner.state().objects[&messenger].name, "Moonrise Intruder");
    assert_eq!(base_and_live(&runner, messenger), [2, 2, 2, 2]);
    (runner, messenger, spell)
}

/// Casts Cackling Counterpart on `target` twice, from hand and from the graveyard.
fn cast_and_flash_back(runner: &mut GameRunner, counterpart: ObjectId, target: ObjectId) {
    runner.cast(counterpart).target_object(target).resolve();
    assert_settled(runner);
    fill_pool(runner, ManaType::Blue, 7);
    runner
        .cast(counterpart)
        .casting_variant(CastingVariant::Flashback)
        .target_object(target)
        .resolve();
    assert_settled(runner);
}

/// CR 707.8a + CR 208.4b: each face of a token copy has the copiable values of the same
/// face of the original, so the bonus is not base power on the face that was down.
#[test]
fn a_token_copy_of_a_boosted_werewolf_keeps_both_bases() {
    let (mut runner, messenger, counterpart) =
        boosted_intruder(("Cackling Counterpart", CACKLING_COUNTERPART));
    cast_and_flash_back(&mut runner, counterpart, messenger);
    let tokens = tokens_named(&runner, "Moonrise Intruder");
    assert_eq!(tokens.len(), 2);
    let all = [messenger, tokens[0], tokens[1]];
    let values = |runner: &GameRunner| all.map(|id| base_and_live(runner, id));
    assert_eq!(values(&runner), [[2, 2, 2, 2]; 3]);

    advance_to(&mut runner, P1, Phase::Upkeep);
    for id in all {
        assert_eq!(runner.state().objects[&id].name, "Village Messenger");
    }
    assert_eq!(values(&runner), [[1, 1, 2, 2]; 3], "original, tokens");
}

/// CR 712.6d + CR 613.4b: Village Messenger's bonus is not in Moonrise Intruder's power
/// and toughness, so a setter does not bring it back there.
#[test]
fn a_setter_on_the_other_face_does_not_bring_the_bonus_back() {
    let (mut runner, messenger, diminish) = boosted_intruder(("Diminish", DIMINISH));
    runner.cast(diminish).target_object(messenger).resolve();
    assert_settled(&runner);
    assert_eq!(base_and_live(&runner, messenger), [1, 1, 1, 1]);
}

/// The save a host writes for `state`.
fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the save encodes")
}

/// `save` without the recorded bases. For a bonus given to a face-up spell or permanent,
/// both faces and the list of edits are then as v0.150.0 wrote them; other parts, such as
/// Rothga's parsed boon, are this version's. Older versions lost a bonus given in hand
/// when the card was cast face down.
fn old_save(state: &GameState) -> serde_json::Value {
    fn forget(value: &mut serde_json::Value, forgotten: &mut usize) {
        match value {
            serde_json::Value::Object(fields) => {
                *forgotten += usize::from(fields.remove("perpetual_pt_bases").is_some());
                fields
                    .values_mut()
                    .for_each(|field| forget(field, forgotten));
            }
            serde_json::Value::Array(items) => {
                items.iter_mut().for_each(|item| forget(item, forgotten));
            }
            _ => {}
        }
    }
    let (mut json, mut forgotten) = (save(state), 0);
    forget(&mut json, &mut forgotten);
    assert!(forgotten > 0, "the save has a recorded base to remove");
    json
}

/// The restore a host with a card database runs.
fn restore(save: serde_json::Value) -> GameRunner {
    use engine::game::printed_cards::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };
    let db = crate::support::shared_card_db().expect("integration card database");
    let state = serde_json::from_value::<PersistedGameState>(save)
        .expect("decode the save")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .expect("the save restores");
    GameRunner::from_state(state)
}

/// CR 208.4b: a save written by v0.150.0 (`fixtures/legacy_saves/v0_150_0.provenance`)
/// has the bonus of Rothga's boon in the base of Grizzly Bears. Restored, the Bears have
/// their printed base, and Baird sees power 4 over base 2.
#[test]
fn a_v0_150_0_save_restores_the_base_of_boosted_bears() {
    const BEARS: ObjectId = ObjectId(24);
    let json: serde_json::Value = serde_json::from_reader(flate2::read::GzDecoder::new(
        &include_bytes!("../fixtures/legacy_saves/v0_150_0/boosted_bears.json.gz")[..],
    ))
    .expect("decode the released save");
    assert_eq!(
        json["state"]["objects"]["24"]["base_power"], 4,
        "reach-guard: v0.150.0 saved the bonus as base"
    );

    let restored = restore(json);
    let again = restore(save(restored.state()));
    for (mut runner, label) in [(restored, "once"), (again, "twice")] {
        assert_eq!(runner.state().objects[&BEARS].name, "Grizzly Bears");
        assert_eq!(
            values_and_soldiers(&mut runner, BEARS),
            ([2, 2, 4, 4], 1),
            "restored {label}"
        );
    }
}

/// CR 712.6c + CR 208.4b: saved as Moonrise Intruder, the boosted creature is Village
/// Messenger with its printed base again once it turns back, from an old and a new save.
#[test]
fn a_saved_boosted_werewolf_keeps_the_base_of_its_other_face() {
    for write in [save, old_save] {
        let (runner, messenger, counterpart) =
            boosted_intruder(("Cackling Counterpart", CACKLING_COUNTERPART));
        let mut runner = restore(write(runner.state()));
        assert_eq!(base_and_live(&runner, messenger), [2, 2, 2, 2]);
        cast_and_flash_back(&mut runner, counterpart, messenger);
        advance_to(&mut runner, P1, Phase::Upkeep);
        assert_eq!(runner.state().objects[&messenger].name, "Village Messenger");
        assert_eq!(base_and_live(&runner, messenger), [1, 1, 2, 2]);
    }
}

/// CR 708.8 + CR 208.4b: a boosted creature turned face down by Cyber Conversion and
/// saved by an older version has its printed base once it is turned face up.
#[test]
fn an_old_save_keeps_the_base_of_a_boosted_face_down_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_mana(&mut scenario, ManaType::Green, 4);
    add_mana(&mut scenario, ManaType::Red, 7);
    let rothga = add_db_card(&mut scenario, "Rothga, Bonded Engulfer", Zone::Hand);
    let craghorn = add_db_card(&mut scenario, "Battering Craghorn", Zone::Hand);
    let conversion = add_spell(&mut scenario, "Cyber Conversion", true, CYBER_CONVERSION);
    let mut runner = scenario.build();
    runner.cast(rothga).resolve();
    runner.advance_until_stack_empty();
    runner
        .cast(craghorn)
        .alternative_cast(AlternativeCastDecision::Normal)
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(base_and_live(&runner, craghorn), [3, 1, 6, 4]);
    runner.cast(conversion).target_object(craghorn).resolve();
    assert_settled(&runner);

    let mut runner = restore(old_save(runner.state()));
    assert!(runner.state().objects[&craghorn].face_down);
    assert_eq!(base_and_live(&runner, craghorn), [2, 2, 2, 2]);
    fill_pool(&mut runner, ManaType::Red, 3);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: craghorn,
            x: Some(0),
        })
        .expect("pay the morph cost");
    assert!(!runner.state().objects[&craghorn].face_down);
    assert_eq!(base_and_live(&runner, craghorn), [3, 1, 6, 4]);
}

/// The parser drops the "wasn't chosen during your last combat" limit, so the
/// card must stay listed as a known misparse.
#[test]
fn by_elspeths_command_is_listed_for_its_last_combat_limit() {
    let row = ConfirmedMisparses::committed()
        .get("by elspeth's command")
        .expect("By Elspeth's Command is listed");
    assert_eq!(row.class, MisparseClass::DroppedQualifier);
    assert_eq!(
        row.clauses,
        ["At the beginning of combat on your turn, choose one that wasn't chosen during your last combat —"]
    );
}
