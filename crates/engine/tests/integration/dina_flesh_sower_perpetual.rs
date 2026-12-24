//! Compound perpetual grants on a chosen hand card: "It perpetually gains
//! [keywords] and gets +X/+X, where X is ~'s power" (Dina, Flesh Sower) and "It
//! perpetually gets +1/+1 and gains [keywords]" (By Elspeth's Command).
//!
//! "Perpetually" is digital-only Alchemy with no Comprehensive Rules entry. The
//! rules around it are ordinary: "it" is the card chosen on resolution (CR 608.2c
//! + CR 608.2d), and the dead source's power is last known information (CR 113.7a
//! + CR 608.2h).

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{PerpetualModification, QuantityExpr};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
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
