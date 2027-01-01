//! Negated color predicates on mass effects and on a single target.

use crate::support::shared_card_db;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

fn assert_complete(outcome: &Outcome) {
    // CR 117.3b: resolution returned to priority with no pending instructions.
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "unexpected prompt: {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
}

fn maelstrom(scenario: &mut GameScenario) -> ObjectId {
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        ManaColor::ALL.into_iter().map(|c| mana(c.into())).collect(),
    );
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Iridian Maelstrom",
            false,
            "Destroy each creature that isn't all colors.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}{U}{B}{R}{G}"))
        .id()
}

#[test]
fn destroys_creatures_of_zero_through_four_colors_on_both_sides() {
    let mut scenario = GameScenario::new();
    let spell = maelstrom(&mut scenario);
    let victims = [0, 1, 2, 3, 4].map(|count| {
        scenario
            .add_creature(
                [P0, P1][count % 2],
                &format!("Body with {count} colors"),
                2,
                2,
            )
            .with_color(ManaColor::ALL[..count].to_vec())
            .id()
    });
    let survivors = [P0, P1].map(|seat| {
        scenario
            .add_creature(seat, "Five-color body", 2, 2)
            .with_color(ManaColor::ALL.to_vec())
            .id()
    });
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Colorless relic", "")
        .id();

    // CR 115.1a + CR 115.10a: "each" needs no targets.
    let outcome = scenario.build().cast(spell).resolve();
    assert_complete(&outcome);
    // CR 608.2f + CR 701.8a: destroy the matching creatures together.
    outcome.assert_zone(&victims, Zone::Graveyard);
    // CR 109.2 + CR 105.1: spare all five-color creatures and every noncreature.
    outcome.assert_zone(&survivors, Zone::Battlefield);
    outcome.assert_zone(&[artifact], Zone::Battlefield);
    // CR 608.2n: the sorcery finishes in its owner's graveyard.
    outcome.assert_zone(&[spell], Zone::Graveyard);
}

#[test]
fn leyline_supplies_all_five_colors_only_to_its_controllers_creature() {
    let mut scenario = GameScenario::new();
    let spell = maelstrom(&mut scenario);
    let ours = scenario.add_creature(P0, "Colorless body", 2, 2).id();
    let theirs = scenario.add_creature(P1, "Colorless body", 2, 2).id();
    let leyline = scenario.add_real_card(
        P0,
        "Leyline of the Guildpact",
        Zone::Battlefield,
        shared_card_db().expect("fixture database"),
    );
    let mut runner = scenario.build();
    let committed = runner.cast(spell).commit();
    // CR 105.3 + CR 611.3a + CR 613.1e: the Leyline changes colors in layer five.
    let protected = &committed.state().objects[&ours];
    assert!(protected.base_color.is_empty());
    assert_eq!(protected.effective_colors().len(), 5);
    assert!(committed.state().objects[&theirs]
        .effective_colors()
        .is_empty());

    let outcome = committed.resolve();
    assert_complete(&outcome);
    // CR 608.2h + CR 701.8a: use current colors when applying the destruction.
    outcome.assert_zone(&[theirs], Zone::Graveyard);
    outcome.assert_zone(&[ours, leyline], Zone::Battlefield);
    // CR 608.2n: the sorcery has resolved.
    outcome.assert_zone(&[spell], Zone::Graveyard);
}

#[test]
fn maelstrom_resolves_with_no_matching_creatures() {
    let mut scenario = GameScenario::new();
    let spell = maelstrom(&mut scenario);
    let survivor = scenario
        .add_creature(P1, "Five-color body", 2, 2)
        .with_color(ManaColor::ALL.to_vec())
        .id();
    let mut runner = scenario.build();
    // SHAPE — reach the mass effect even on an empty matching population.
    assert!(matches!(
        runner.state().objects[&spell].abilities[0].effect.as_ref(),
        Effect::DestroyAll { .. }
    ));

    let outcome = runner.cast(spell).resolve();
    assert_complete(&outcome);
    // CR 115.10a + CR 608.2n: no target is required for the sorcery to resolve.
    outcome.assert_zone(&[spell], Zone::Graveyard);
    // CR 105.1 + CR 608.2c: the only creature is all colors.
    outcome.assert_zone(&[survivor], Zone::Battlefield);
}

#[test]
fn puresteel_angel_exiles_only_colored_artifacts_on_entry() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::Colorless); 8]);
    let angel = scenario.add_creature_to_hand(P0, "Puresteel Angel", 4, 4)
        .as_artifact_creature().with_subtypes(vec!["Angel"]).with_mana_cost(ManaCost::generic(8))
        .from_oracle_text_with_keywords(
            &["Flying", "Indestructible"],
            "Flying, indestructible\n\
             When Puresteel Angel enters, exile all artifacts that aren't colorless.\n\
             Whenever Puresteel Angel deals combat damage to a player, you get an emblem with \"If you would lose the game, instead your life total becomes 20, shuffle your graveyard into your library, you lose all poison counters, and you lose this emblem.\"",
        ).id();
    let ours = scenario
        .add_artifact_from_oracle(P0, "Red relic", "")
        .with_color(vec![ManaColor::Red])
        .id();
    let theirs = scenario
        .add_artifact_from_oracle(P1, "Five-color relic", "")
        .with_color(ManaColor::ALL.to_vec())
        .id();
    let colorless = scenario
        .add_artifact_from_oracle(P1, "Colorless relic", "")
        .id();
    let creature = scenario
        .add_creature(P1, "Blue body", 2, 2)
        .with_color(vec![ManaColor::Blue])
        .id();

    let outcome = scenario.build().cast(angel).resolve();
    assert_complete(&outcome);
    // CR 603.6a + CR 115.1d + CR 701.13a: the untargeted entry trigger exiles both.
    outcome.assert_zone(&[ours, theirs], Zone::Exile);
    // CR 109.2 + CR 105.2c: spare nonartifacts and both colorless artifacts.
    outcome.assert_zone(&[angel, colorless, creature], Zone::Battlefield);
}

fn cast_invasion(runner: &mut GameRunner, invasion: ObjectId) -> CastCommit<'_> {
    // CR 310.4a: the Oracle-text builder lacks the printed defense. Entry
    // itself must still supply the counters and the protector choice.
    let card = runner.state_mut().objects.get_mut(&invasion).unwrap();
    card.set_defense(Some(4));
    card.base_defense = Some(4);
    let mut committed = runner.cast(invasion).commit();
    // CR 117.4: pass around the table to resolve the Siege.
    for _ in 0..3 {
        committed
            .act(GameAction::PassPriority)
            .expect("pass priority");
    }
    // CR 310.12a: the controller chooses either opponent as protector.
    let WaitingFor::NamedChoice {
        player: P0,
        options,
        source: Some(source),
        ..
    } = &committed.state().waiting_for
    else {
        panic!(
            "expected protector choice, got {:?}",
            committed.state().waiting_for
        );
    };
    assert_eq!(source.prompt.identity.reference.object_id, invasion);
    assert_eq!(options.len(), 2);
    assert!(options.iter().any(|o| o == "1") && options.iter().any(|o| o == "2"));
    committed
        .act(GameAction::ChooseOption { choice: "2".into() })
        .expect("choose P2");
    committed
}

fn invasion_board() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::Colorless); 5]);
    let invasion = scenario.add_siege_to_hand_from_oracle(
        P0, "Invasion of Ravnica",
        "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\n\
         When this Siege enters, exile target nonland permanent an opponent controls that isn't exactly two colors.",
    ).with_mana_cost(ManaCost::generic(5)).id();
    let two = scenario
        .add_creature(P1, "Two-color body", 2, 2)
        .with_color(vec![ManaColor::White, ManaColor::Blue])
        .id();
    (scenario, invasion, two)
}

fn assert_siege_entered(outcome: &Outcome, invasion: ObjectId) {
    assert_complete(outcome);
    // CR 310.2 + CR 310.4b + CR 310.12a: the Siege enters under P0's control
    // with printed defense counters and the chosen opponent as protector.
    outcome.assert_zone(&[invasion], Zone::Battlefield);
    assert_eq!(outcome.controller(invasion), P0);
    outcome.assert_counters(invasion, CounterType::Defense, 4);
    assert_eq!(outcome.state().objects[&invasion].protector(), Some(P2));
}

#[test]
fn invasion_of_ravnica_targets_opposing_nonlands_except_two_colors() {
    let (mut scenario, invasion, two) = invasion_board();
    let zero = scenario.add_creature(P1, "Colorless body", 2, 2).id();
    let one = scenario
        .add_creature(P1, "Red body", 2, 2)
        .with_color(vec![ManaColor::Red])
        .id();
    let three = scenario
        .add_creature(P1, "Three-color body", 2, 2)
        .with_color(ManaColor::ALL[..3].to_vec())
        .id();
    let other = scenario
        .add_artifact_from_oracle(P2, "Colorless relic", "")
        .id();
    let ours = scenario.add_creature(P0, "Our body", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    let mut committed = cast_invasion(&mut runner, invasion);

    // CR 603.6a + CR 603.3d + CR 601.2c: P0 must choose one target for this entry trigger.
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        trigger_controller: Some(P0),
        source_id: Some(source),
        target_slots,
        selection,
        ..
    } = &committed.state().waiting_for
    else {
        panic!(
            "expected an entry target, got {:?}",
            committed.state().waiting_for
        );
    };
    assert_eq!(*source, invasion);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    // CR 105.2 + CR 115.1d: both opponents' nonlands qualify at zero, one or three colors.
    let legal = &selection.current_legal_targets;
    assert_eq!(legal.len(), 4, "{legal:?}");
    for id in [zero, one, three, other] {
        assert!(legal.contains(&TargetRef::Object(id)), "{legal:?}");
    }
    committed
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(three)),
        })
        .expect("choose the three-color creature");
    let outcome = committed.resolve();
    assert_siege_entered(&outcome, invasion);
    // CR 608.2b + CR 701.13a: exile only the selected, still legal object.
    outcome.assert_zone(&[three], Zone::Exile);
    outcome.assert_zone(&[zero, one, two, other, ours, land], Zone::Battlefield);
}

#[test]
fn invasion_of_ravnica_has_no_target_against_only_a_two_color_nonland() {
    let (scenario, invasion, two) = invasion_board();
    let mut runner = scenario.build();
    let committed = cast_invasion(&mut runner, invasion);
    // CR 603.3d: the mandatory trigger has no legal choice and leaves the stack.
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(committed.state().stack.is_empty());
    let outcome = committed.resolve();
    assert_siege_entered(&outcome, invasion);
    outcome.assert_zone(&[two], Zone::Battlefield);
}
