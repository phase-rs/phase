//! CR 611.3d: "If you do, it gains …" on a once-per-turn graveyard play/cast
//! permission (Serra Paragon). The card played or cast
//! through the permission gains the ability; nothing else does.

use super::blitz_em_dash_graveyard_cast::{add_mana, offered_cast};
use crate::support::shared_card_db as load_db;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::object_reads::Reader;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ContinuousModification, Duration, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastingVariant, CastingVariantChoiceOption, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const SERRA: &str = "Flying\nOnce during each of your turns, you may play a land from your graveyard or cast a permanent spell with mana value 3 or less from your graveyard. If you do, it gains \"When this permanent is put into a graveyard from the battlefield, exile it and you gain 2 life.\"";
const STEAM_VENTS: &str = "({T}: Add {U} or {R}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.";
const DESTROY: &str = "Destroy target permanent.";
const BOUNCE: &str = "Return target permanent to its owner's hand.";
const COUNTER: &str = "Counter target spell.";

fn mv(card: &mut CardBuilder<'_>, generic: u32) -> ObjectId {
    card.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic,
    })
    .id()
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
    scenario
}

fn serra(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Serra Paragon", 3, 4, SERRA)
        .id()
}

fn creature(scenario: &mut GameScenario, cost: u32) -> ObjectId {
    mv(
        &mut scenario.add_creature_to_graveyard(P0, "Bear", 2, 2),
        cost,
    )
}

fn spell(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    mv(
        &mut scenario.add_spell_to_hand_from_oracle(P0, name, true, oracle),
        0,
    )
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    add_mana(&mut runner, ManaType::Colorless, 20);
    runner
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn land_offered(runner: &GameRunner, land: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(
            |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == land),
        )
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land play is legal");
}

/// Cast `spell` at `target` and resolve everything, triggers included.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).resolve();
    runner.advance_until_stack_empty();
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).resolve();
    runner.advance_until_stack_empty();
}

#[test]
fn land_play_spends_the_shared_use_and_the_land_gains_the_trigger() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bear = creature(&mut scenario, 3);
    let big = creature(&mut scenario, 4);
    let bolt = mv(&mut scenario.add_spell_to_graveyard(P0, "Shock", true), 1);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_some());
    assert!(offered_cast(&runner, big).is_none(), "mana value 4");
    assert!(
        offered_cast(&runner, bolt).is_none(),
        "not a permanent spell"
    );

    play_land(&mut runner, land);
    assert!(offered_cast(&runner, bear).is_none(), "the use is spent");

    let life = runner.life(P0);
    cast_at(&mut runner, destroy, land);
    assert_eq!(zone(&runner, land), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn cast_creature_gains_the_trigger_and_others_do_not() {
    let mut scenario = scenario();
    let paragon = serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bystander = scenario.add_creature(P0, "Bystander", 1, 1).id();
    let hand_land = scenario.add_land_to_hand(P0, "Island").id();
    let kill: Vec<_> = (0..4)
        .map(|_| spell(&mut scenario, "Vindicate", DESTROY))
        .collect();
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    cast(&mut runner, bear);
    assert_eq!(zone(&runner, bear), Zone::Battlefield);
    assert!(!land_offered(&runner, land), "the use is spent");
    play_land(&mut runner, hand_land);

    let life = runner.life(P0);
    for (destroy, other) in [(kill[0], bystander), (kill[1], hand_land)] {
        cast_at(&mut runner, destroy, other);
        assert_eq!(zone(&runner, other), Zone::Graveyard);
    }
    assert_eq!(runner.life(P0), life);

    // CR 611.3d: the grant outlives Serra Paragon.
    cast_at(&mut runner, kill[2], paragon);
    assert_eq!(zone(&runner, paragon), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
    cast_at(&mut runner, kill[3], bear);
    assert_eq!(zone(&runner, bear), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn land_with_an_entry_prompt_keeps_the_rider() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let vents = scenario
        .add_land_to_graveyard(P0, "Steam Vents")
        .from_oracle_text(STEAM_VENTS)
        .id();
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    play_land(&mut runner, vents);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("answer the entry prompt");
    assert_eq!(zone(&runner, vents), Zone::Battlefield);
    let life = runner.life(P0);
    cast_at(&mut runner, destroy, vents);
    assert_eq!(zone(&runner, vents), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn bounced_permanent_loses_the_grant() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let bounce = spell(&mut scenario, "Unsummon", BOUNCE);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    cast(&mut runner, bear);
    let life = runner.life(P0);
    cast_at(&mut runner, bounce, bear);
    assert_eq!(zone(&runner, bear), Zone::Hand);
    assert_eq!(runner.life(P0), life, "a bounce is not a death");
    cast(&mut runner, bear);
    cast_at(&mut runner, destroy, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
}

fn has_transient_effect_on(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| effect.affected == TargetFilter::SpecificObject { id })
}

#[test]
fn countered_spell_loses_the_grant() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let counter = spell(&mut scenario, "Cancel", COUNTER);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    runner.cast(bear).commit();
    assert!(has_transient_effect_on(&runner, bear));
    cast_at(&mut runner, counter, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert!(!has_transient_effect_on(&runner, bear));
    // Put the card in hand: the recast uses no graveyard permission.
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), bear, Zone::Hand, &mut events);
    cast(&mut runner, bear);
    let life = runner.life(P0);
    cast_at(&mut runner, destroy, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
}

#[test]
fn use_resets_on_your_next_turn_and_is_off_on_theirs() {
    let mut scenario = scenario();
    // Defender keeps the turn walk free of an attack declaration.
    scenario
        .add_creature_from_oracle(P0, "Serra Paragon", 3, 4, SERRA)
        .defender();
    let first = scenario.add_land_to_graveyard(P0, "Forest").id();
    let flash = mv(
        scenario
            .add_creature_to_graveyard(P0, "Ambusher", 2, 2)
            .flash(),
        2,
    );
    let hand_flash = mv(scenario.add_creature_to_hand(P0, "Lurker", 2, 2).flash(), 2);
    scenario.with_library_top(engine::game::scenario::P1, &["Card E", "Card F"]);
    let mut runner = build(scenario);
    play_land(&mut runner, first);
    assert!(offered_cast(&runner, flash).is_none());

    runner.advance_to_upkeep();
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent passes");
    add_mana(&mut runner, ManaType::Colorless, 2);
    assert!(offered_cast(&runner, hand_flash).is_some());
    assert!(offered_cast(&runner, flash).is_none(), "opponent's turn");

    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_upkeep();
    runner.advance_to_phase(Phase::PreCombatMain);
    add_mana(&mut runner, ManaType::Colorless, 2);
    assert!(offered_cast(&runner, flash).is_some());
}

/// A card from the fixture database. Serra Paragon is built from its printed
/// text instead: the fixture's stored parse predates its permission.
fn real(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    if name == "Serra Paragon" {
        return serra(scenario);
    }
    let db = load_db().expect("card database");
    scenario.add_real_card(P0, name, zone, db)
}

/// The announcement menu `PlayLand` asks.
fn land_menu(runner: &mut GameRunner, land: ObjectId) -> Vec<CastingVariantChoiceOption> {
    play_land(runner, land);
    current_menu(runner)
}

fn current_menu(runner: &GameRunner) -> Vec<CastingVariantChoiceOption> {
    match &runner.state().waiting_for {
        WaitingFor::CastingVariantChoice { options, .. } => options.clone(),
        other => panic!("the land play must ask for its permission, got {other:?}"),
    }
}

/// The menu index of the grant on `source`, or of the card's own permission.
fn under(options: &[CastingVariantChoiceOption], source: Option<ObjectId>) -> usize {
    options
        .iter()
        .position(|option| {
            option
                .authority
                .as_ref()
                .map(|authority| authority.announcement.permission.source)
                == source
        })
        .unwrap_or_else(|| panic!("no option under {source:?} in {options:?}"))
}

fn choose(runner: &mut GameRunner, index: usize) {
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("an offered permission is legal");
}

#[test]
fn serra_or_crucible_is_elected_for_a_land_play() {
    for (elect_serra, serra_first) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut scenario = scenario();
        let mut sources = ["Serra Paragon", "Crucible of Worlds"];
        if !serra_first {
            sources.reverse();
        }
        let ids = sources.map(|name| (name, real(&mut scenario, name, Zone::Battlefield)));
        let find = |wanted| ids.iter().find(|(name, _)| *name == wanted).unwrap().1;
        let (paragon, crucible) = (find("Serra Paragon"), find("Crucible of Worlds"));
        let wilds = real(&mut scenario, "Evolving Wilds", Zone::Graveyard);
        let bear = creature(&mut scenario, 2);
        let mut runner = build(scenario);
        let options = land_menu(&mut runner, wilds);
        assert_eq!(options.len(), 2, "{options:?}");
        let source = if elect_serra { paragon } else { crucible };
        choose(&mut runner, under(&options, Some(source)));
        assert_eq!(zone(&runner, wilds), Zone::Battlefield);
        assert_eq!(offered_cast(&runner, bear).is_none(), elect_serra);

        let life = runner.life(P0);
        runner
            .act(GameAction::ActivateAbility {
                source_id: wilds,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .expect("sacrificing Evolving Wilds is legal");
        runner.advance_until_stack_empty();
        let (destination, gained) = if elect_serra {
            (Zone::Exile, 2)
        } else {
            (Zone::Graveyard, 0)
        };
        assert_eq!(zone(&runner, wilds), destination);
        assert_eq!(runner.life(P0), life + gained);
    }
}

#[test]
fn a_land_under_serra_and_muldrotha_spends_only_the_elected_use() {
    for (land_name, elect_serra) in [
        ("Forest", true),
        ("Forest", false),
        ("Dryad Arbor", true),
        ("Dryad Arbor", false),
    ] {
        let mut scenario = scenario();
        let paragon = real(&mut scenario, "Serra Paragon", Zone::Battlefield);
        let muldrotha = real(&mut scenario, "Muldrotha, the Gravetide", Zone::Battlefield);
        let land = real(&mut scenario, land_name, Zone::Graveyard);
        let mut runner = build(scenario);
        let options = land_menu(&mut runner, land);
        let source = if elect_serra { paragon } else { muldrotha };
        choose(&mut runner, under(&options, Some(source)));
        if !elect_serra && land_name == "Dryad Arbor" {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::ChoosePermanentTypeSlot { .. }
                ),
                "{:?}",
                runner.state().waiting_for
            );
            // The creature slot is still a land play (CR 305.9).
            runner
                .act(GameAction::ChoosePermanentTypeSlot {
                    slot: CoreType::Creature,
                })
                .expect("the slot answer is legal");
        }
        assert_eq!(zone(&runner, land), Zone::Battlefield, "{land_name}");
        let once = &runner.state().graveyard_cast_permissions_used;
        let per_type = &runner.state().graveyard_cast_permissions_used_per_type;
        assert_eq!(once.contains(&paragon), elect_serra);
        assert_eq!(per_type.len(), usize::from(!elect_serra));
    }
}

#[test]
fn two_crucibles_ask_nothing() {
    let mut scenario = scenario();
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let mut runner = build(scenario);
    play_land(&mut runner, land);
    assert_eq!(zone(&runner, land), Zone::Battlefield);
}

/// A land milled by Ark of Hunger carries its own play permission.
#[test]
fn a_lands_own_permission_is_offered_beside_serra_and_spends_nothing() {
    for own in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Forest"]);
        let paragon = real(&mut scenario, "Serra Paragon", Zone::Battlefield);
        let ark = real(&mut scenario, "Ark of Hunger", Zone::Battlefield);
        let mut runner = build(scenario);
        let land = runner.state().players[0].library[0];
        {
            let object = runner.state_mut().objects.get_mut(&land).unwrap();
            object.card_types.core_types = vec![CoreType::Land];
            object.base_card_types.core_types = vec![CoreType::Land];
        }
        runner
            .act(GameAction::ActivateAbility {
                source_id: ark,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .expect("Ark of Hunger mills");
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, land), Zone::Graveyard);

        let options = land_menu(&mut runner, land);
        assert_eq!(options.len(), 2, "{options:?}");
        choose(&mut runner, under(&options, (!own).then_some(paragon)));
        assert_eq!(zone(&runner, land), Zone::Battlefield);
        assert_eq!(
            runner
                .state()
                .graveyard_cast_permissions_used
                .contains(&paragon),
            !own
        );
    }
}

#[test]
fn a_pathway_chooses_its_face_then_its_permission_and_can_be_cancelled() {
    let mut scenario = scenario();
    let paragon = real(&mut scenario, "Serra Paragon", Zone::Battlefield);
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    let land = real(&mut scenario, "Branchloft Pathway", Zone::Graveyard);
    let mut runner = build(scenario);
    for cancel in [true, false] {
        play_land(&mut runner, land);
        runner
            .act(GameAction::ChooseModalFace { back_face: true })
            .expect("the back face is a land");
        let options = current_menu(&runner);
        if cancel {
            runner
                .act(GameAction::CancelCast)
                .expect("the land play can be cancelled");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert_eq!(zone(&runner, land), Zone::Graveyard);
            assert_eq!(runner.state().objects[&land].name, "Branchloft Pathway");
        } else {
            choose(&mut runner, under(&options, Some(paragon)));
        }
    }
    assert_eq!(zone(&runner, land), Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].name, "Boulderloft Pathway");
}

#[test]
fn an_invalid_or_stale_land_permission_is_refused() {
    let mut scenario = scenario();
    let paragon = real(&mut scenario, "Serra Paragon", Zone::Battlefield);
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let mut runner = build(scenario);
    let options = land_menu(&mut runner, land);
    assert!(runner
        .act(GameAction::ChooseCastingVariant { index: 2 })
        .is_err());
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), paragon, Zone::Exile, &mut events);
    assert!(runner
        .act(GameAction::ChooseCastingVariant {
            index: under(&options, Some(paragon)),
        })
        .is_err());
    assert_eq!(zone(&runner, land), Zone::Graveyard);
}

#[test]
fn legal_actions_offer_one_land_play_then_each_permission() {
    let mut scenario = scenario();
    real(&mut scenario, "Serra Paragon", Zone::Battlefield);
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let mut runner = build(scenario);
    let plays = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .filter(|action| matches!(action, GameAction::PlayLand { .. }))
        .count();
    assert_eq!(plays, 1);
    play_land(&mut runner, land);
    let actions = engine::ai_support::legal_actions(runner.state());
    for index in 0..2 {
        assert!(
            actions.contains(&GameAction::ChooseCastingVariant { index }),
            "{actions:?}"
        );
    }
}

/// {X}{X}: X=1 is mana value 2, X=2 is mana value 4.
fn ballista_board(sources: &[&str]) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let mut scenario = scenario();
    let sources: Vec<_> = sources
        .iter()
        .map(|name| real(&mut scenario, name, Zone::Battlefield))
        .collect();
    let ballista = real(&mut scenario, "Walking Ballista", Zone::Graveyard);
    let mut scenario_runner = scenario.build();
    engine::game::layers::flush_layers(scenario_runner.state_mut());
    add_mana(&mut scenario_runner, ManaType::Colorless, 4);
    (scenario_runner, sources, ballista)
}

fn announce_cast(runner: &mut GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("the graveyard cast starts");
}

fn x_offered(runner: &GameRunner, value: u32) -> bool {
    engine::ai_support::legal_actions(runner.state()).contains(&GameAction::ChooseX { value })
}

/// The X prompt's maximum and the values it previews a cost for.
fn x_prompt(runner: &GameRunner) -> (u32, Vec<u32>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseXValue {
            max,
            x_cost_previews,
            ..
        } => (*max, x_cost_previews.iter().map(|(x, _)| *x).collect()),
        other => panic!("expected the X prompt, got {other:?}"),
    }
}

/// Combat Thresher has mana value 7 as printed and 3 as a prototyped spell
/// (Prototype {2}{W}), so only the prototyped cast fits Serra Paragon.
fn thresher_board(
    sources: &[&str],
    white: usize,
    colorless: usize,
) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let mut scenario = scenario();
    let sources: Vec<_> = sources
        .iter()
        .map(|name| real(&mut scenario, name, Zone::Battlefield))
        .collect();
    let thresher = real(&mut scenario, "Combat Thresher", Zone::Graveyard);
    spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    add_mana(&mut runner, ManaType::White, white);
    add_mana(&mut runner, ManaType::Colorless, colorless);
    (runner, sources, thresher)
}

fn assert_prototyped_on_battlefield(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert_eq!(object.effective_mana_value(), 3);
}

#[test]
fn a_prototype_card_is_cast_prototyped_through_serra_and_gains_the_rider() {
    let (mut runner, ids, thresher) = thresher_board(&["Serra Paragon"], 1, 2);
    assert!(offered_cast(&runner, thresher).is_some());
    announce_cast(&mut runner, thresher);
    runner.advance_until_stack_empty();
    assert_prototyped_on_battlefield(&runner, thresher);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert!(runner
        .state()
        .graveyard_cast_permissions_used
        .contains(&ids[0]));

    // The rider: put into a graveyard, it is exiled and its controller gains 2.
    let life = runner.life(P0);
    let destroy = runner.state().players[0].hand[0];
    cast_at(&mut runner, destroy, thresher);
    assert_eq!(zone(&runner, thresher), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn serra_never_admits_the_printed_seven_mana_cast() {
    // Seven mana, none of it white: the printed cost is payable, Prototype is not.
    let (runner, _, thresher) = thresher_board(&["Serra Paragon"], 0, 7);
    assert!(offered_cast(&runner, thresher).is_none());

    // With both payable, the only cast is the prototyped one.
    let (mut runner, _, thresher) = thresher_board(&["Serra Paragon"], 1, 6);
    announce_cast(&mut runner, thresher);
    runner.advance_until_stack_empty();
    assert_prototyped_on_battlefield(&runner, thresher);
    assert_eq!(runner.state().players[0].mana_pool.total(), 4);
}

#[test]
fn a_prototype_cast_is_an_option_beside_the_printed_one_under_muldrotha() {
    let (mut runner, ids, thresher) =
        thresher_board(&["Serra Paragon", "Muldrotha, the Gravetide"], 1, 6);
    announce_cast(&mut runner, thresher);
    let options = current_menu(&runner);
    let index = options
        .iter()
        .position(|option| {
            option.variant == CastingVariant::Prototype
                && option
                    .authority
                    .as_ref()
                    .is_some_and(|authority| authority.announcement.permission.source == ids[0])
        })
        .unwrap_or_else(|| panic!("Prototype under Serra: {options:?}"));
    assert_eq!(
        options.len(),
        4,
        "printed, and prototyped per permission and slot"
    );
    choose(&mut runner, index);
    runner.advance_until_stack_empty();
    assert_prototyped_on_battlefield(&runner, thresher);
    assert!(runner
        .state()
        .graveyard_cast_permissions_used
        .contains(&ids[0]));
}

#[test]
fn announced_x_must_fit_the_graveyard_permission() {
    for source in ["Serra Paragon", "Lurrus of the Dream-Den"] {
        let (mut runner, ids, ballista) = ballista_board(&[source]);
        announce_cast(&mut runner, ballista);
        assert_eq!(x_prompt(&runner), (1, vec![0, 1]), "{source}");
        assert!(x_offered(&runner, 1), "{source}");
        assert!(!x_offered(&runner, 2), "{source}");
        assert!(runner.act(GameAction::ChooseX { value: 2 }).is_err());
        assert_eq!(runner.state().players[0].mana_pool.total(), 4);
        assert!(!runner
            .state()
            .graveyard_cast_permissions_used
            .contains(&ids[0]));
        runner
            .act(GameAction::ChooseX { value: 1 })
            .expect("X=1 is still open");
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, ballista), Zone::Battlefield, "{source}");

        if source == "Serra Paragon" {
            let life = runner.life(P0);
            let counters = GameAction::ActivateAbility {
                source_id: ballista,
                ability_index: 1,
                payment_mode: Default::default(),
            };
            runner.act(counters).expect("remove the counter: 1 damage");
            runner
                .choose_first_legal_target()
                .expect("a target for the damage");
            runner.advance_until_stack_empty();
            assert_eq!(zone(&runner, ballista), Zone::Exile);
            assert!(runner.life(P0) > life, "the rider gains 2 life");
        }
    }
}

#[test]
fn announced_x_is_judged_against_the_elected_permission_only() {
    let (mut runner, ids, ballista) =
        ballista_board(&["Serra Paragon", "Muldrotha, the Gravetide"]);
    announce_cast(&mut runner, ballista);
    let options = current_menu(&runner);
    choose(&mut runner, under(&options, Some(ids[1])));
    if let WaitingFor::ChoosePermanentTypeSlot {
        available_slots, ..
    } = &runner.state().waiting_for
    {
        let slot = available_slots[0];
        runner
            .act(GameAction::ChoosePermanentTypeSlot { slot })
            .expect("the slot answer is legal");
    }
    assert_eq!(x_prompt(&runner), (2, vec![0, 1, 2]));
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("Muldrotha has no mana value limit");
    assert!(!runner
        .state()
        .graveyard_cast_permissions_used
        .contains(&ids[0]));
}

#[test]
fn a_hand_land_drop_leaves_the_use_unspent() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let hand_land = scenario.add_land_to_hand(P0, "Island").id();
    let mut runner = build(scenario);
    play_land(&mut runner, hand_land);
    assert_eq!(zone(&runner, hand_land), Zone::Battlefield);
    assert!(offered_cast(&runner, bear).is_some());
}

#[test]
fn permission_ends_when_serra_paragon_leaves() {
    let mut scenario = scenario();
    let paragon = serra(&mut scenario);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bear = creature(&mut scenario, 2);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_some());
    cast_at(&mut runner, destroy, paragon);
    assert_eq!(zone(&runner, paragon), Zone::Graveyard);
    assert!(!land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_none());
}

/// No printed card creates a mana-value-limited graveyard permission that
/// outlives its source, so Lurrus's printed grant is installed as a
/// resolution-created one. With no source object to judge the announced spell
/// against it rejects no X; with one it limits X like a static grant.
#[test]
fn a_transient_grant_with_a_missing_source_rejects_no_x() {
    for source_exists in [true, false] {
        let mut scenario = scenario();
        let lurrus = real(&mut scenario, "Lurrus of the Dream-Den", Zone::Battlefield);
        let ballista = real(&mut scenario, "Walking Ballista", Zone::Graveyard);
        let mut runner = scenario.build();
        let definition = runner.state().objects[&lurrus]
            .static_definitions
            .iter_unchecked()
            .find(|definition| {
                matches!(definition.mode, StaticMode::GraveyardCastPermission { .. })
            })
            .expect("Lurrus's printed permission")
            .clone();
        let mut events = Vec::new();
        engine::game::zones::move_to_zone(runner.state_mut(), lurrus, Zone::Exile, &mut events);
        let source = if source_exists {
            lurrus
        } else {
            ObjectId(9999)
        };
        runner.state_mut().add_transient_continuous_effect(
            source,
            P0,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: P0 },
            vec![ContinuousModification::GrantStaticAbility {
                definition: Box::new(definition),
            }],
            None,
        );
        add_mana(&mut runner, ManaType::Colorless, 4);
        announce_cast(&mut runner, ballista);
        let result = runner.act(GameAction::ChooseX { value: 2 });
        assert_eq!(result.is_err(), source_exists, "{result:?}");
    }
}

/// Save the game and load it again through the persisted-restore boundary.
fn save_and_restore(runner: &mut GameRunner) {
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the state serializes");
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .expect("the save deserializes")
        .into_game_state()
        .expect("a save paused on the land menu restores");
    *runner.state_mut() = restored;
}

#[test]
fn a_game_saved_on_the_land_menu_restores_and_plays() {
    for (land_name, back_face) in [("Forest", false), ("Branchloft Pathway", true)] {
        let mut scenario = scenario();
        let paragon = real(&mut scenario, "Serra Paragon", Zone::Battlefield);
        real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
        let land = real(&mut scenario, land_name, Zone::Graveyard);
        let mut runner = build(scenario);
        play_land(&mut runner, land);
        if back_face {
            runner
                .act(GameAction::ChooseModalFace { back_face })
                .expect("the back face is a land");
        }
        let saved = current_menu(&runner);
        save_and_restore(&mut runner);
        let options = current_menu(&runner);
        assert_eq!(options, saved, "{land_name}");
        choose(&mut runner, under(&options, Some(paragon)));
        assert_eq!(zone(&runner, land), Zone::Battlefield, "{land_name}");
        assert!(runner
            .state()
            .graveyard_cast_permissions_used
            .contains(&paragon));
        if back_face {
            assert_eq!(runner.state().objects[&land].name, "Boulderloft Pathway");
        }
    }
}

#[test]
fn the_land_menu_publishes_cancel_to_players_only() {
    let mut scenario = scenario();
    real(&mut scenario, "Serra Paragon", Zone::Battlefield);
    real(&mut scenario, "Crucible of Worlds", Zone::Battlefield);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let mut runner = build(scenario);
    play_land(&mut runner, land);
    assert!(runner.state().allows_cancel_cast);
    assert!(engine::ai_support::legal_actions(runner.state()).contains(&GameAction::CancelCast));
    assert!(!engine::ai_support::candidate_actions(runner.state())
        .iter()
        .any(|candidate| candidate.action == GameAction::CancelCast));

    let mut bound = runner.state().clone();
    bind_interaction_authority(&mut bound, InteractionSessionId("land-menu".to_string()))
        .expect("interaction authority binds");
    let filtered = filter_state_for_viewer(&bound, P0);
    let view = derive_viewer_interaction(&bound, &filtered, P0);
    assert!(
        format!("{:?}", view.opportunities).contains("CancelCast"),
        "{:?}",
        view.opportunities
    );
}
