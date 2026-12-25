//! Compound perpetual grants on a chosen hand card: "It perpetually gains
//! [keywords] and gets +X/+X, where X is ~'s power" (Dina, Flesh Sower) and "It
//! perpetually gets +1/+1 and gains [keywords]" (By Elspeth's Command).
//!
//! "Perpetually" is digital-only Alchemy with no Comprehensive Rules entry. The
//! rules around it are ordinary: "it" is the card chosen on resolution (CR 608.2c
//! + CR 608.2d), and the dead source's power is last known information (CR 113.7a
//! + CR 608.2h).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{PerpetualModification, QuantityExpr, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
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

/// CR 718.3b + CR 613.4c: a prototyped spell and its permanent are 3/2, and the
/// bonus applies to both.
#[test]
fn dina_bonus_stays_on_a_prototyped_creature() {
    let (mut runner, automaton) = murder_dina_holding(|scenario| {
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
            other => panic!("unexpected prompt before {player:?} {phase:?}: {other:?}"),
        }
    }
    panic!("never reached {player:?} {phase:?}");
}

fn soldier_tokens(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Soldier")
        .count()
}

/// Three Tree Battalion conjures a 1/1 duplicate of Dina, whose lifelink attack
/// gives it a perpetual +1/+1. Illithid Harvester then turns it face down in the
/// opponent's main phase. Returns the runner, the duplicate and a Break Open in
/// the opponent's hand, with one Soldier already made by Baird.
fn duplicate_turned_face_down() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Baird, Argivian Recruiter", 2, 2, BAIRD)
        .as_legendary()
        .with_subtypes(vec!["Human", "Soldier"]);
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
    let break_open = scenario
        .add_spell_to_hand_from_oracle(P1, "Break Open", true, BREAK_OPEN)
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
    (runner, duplicate, break_open)
}

/// CR 708.2 + CR 208.4b: the face-down body is a 2/2 with base power 2, whatever a
/// perpetual effect set on the face under it, so Baird makes no second Soldier.
#[test]
fn a_face_down_duplicate_has_the_base_of_its_face_down_body() {
    let (mut runner, duplicate, _) = duplicate_turned_face_down();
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
    let (mut runner, duplicate, break_open) = duplicate_turned_face_down();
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
