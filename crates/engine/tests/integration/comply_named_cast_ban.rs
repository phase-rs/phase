use engine::ai_support::legal_actions;
use engine::game::casting::{
    can_cast_modal_face_now, can_cast_object_now, current_casting_variant_choice_options,
};
use engine::game::derived_views::{derive_views, PlayerConditionKind};
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, ExileGrantCostProvenance};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn add(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(player, name, zone, shared_card_db().expect("card fixture"))
}

fn board(format: FormatConfig, count: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(format, count, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..count {
        let player = PlayerId(seat);
        scenario.with_library_top(player, &["Island"; 8]);
        for land in ["Plains", "Island", "Mountain"] {
            add(&mut scenario, player, land, Zone::Battlefield);
        }
    }
    scenario
}

fn start(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let db = shared_card_db().expect("card fixture");
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().all_card_names = db.card_names();
    runner
}

fn cast_action(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn name_on_resolution(runner: &mut GameRunner, player: PlayerId, name: &str) {
    runner.resolve_top();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { player: chooser, .. } if chooser == player),
        "expected {player:?} to name a card, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: name.into(),
        })
        .expect("choose a printed card name");
}

fn comply(runner: &mut GameRunner, spell: ObjectId, name: &str) {
    runner.cast(spell).modal_back_face(true).commit();
    name_on_resolution(runner, P0, name);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
}

fn cast_through_plunder(runner: &mut GameRunner, plunder: ObjectId, spell: ObjectId) {
    runner.cast(plunder).target_object(spell).commit();
    runner.resolve_top();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Memory Plunder's cast");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ModalFaceChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseModalFace { back_face: true })
            .expect("choose Comply");
    }
    assert_eq!(runner.state().stack.back().unwrap().id, spell);
    assert_eq!(runner.state().objects[&spell].name, "Comply");
}

fn castable(runner: &GameRunner, player: PlayerId, card: ObjectId) -> bool {
    can_cast_object_now(runner.state(), player, card)
}

fn advance(runner: &mut GameRunner, reached: impl Fn(&GameRunner) -> bool) {
    for _ in 0..100 {
        if reached(runner) {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                let player = candidates[0];
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player })
                    .expect("choose the next teammate to draw");
            }
            ref other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("did not reach requested turn or phase");
}

fn next_upkeep(runner: &mut GameRunner, expected: PlayerId) {
    let turn = runner.state().turn_number;
    advance(runner, |r| r.state().turn_number > turn);
    assert_eq!(runner.state().active_player, expected);
    assert_eq!(runner.state().phase, Phase::Upkeep);
}

fn add_plunder(scenario: &mut GameScenario) -> ObjectId {
    let mana = [
        ManaType::Blue,
        ManaType::Black,
        ManaType::Blue,
        ManaType::Black,
    ]
    .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, mana.to_vec());
    add(scenario, P0, "Memory Plunder", Zone::Hand)
}

// CR 608.2d + CR 601.3: pick a name during resolution and prohibit its casting.
#[test]
fn comply_only_bans_the_named_spell_for_each_opponent() {
    assert_named_ban("Failure", Zone::Graveyard);
}

// CR 608.2d + CR 601.3: Academic Probation's first mode has the same scope.
#[test]
fn academic_probation_only_bans_the_named_spell_for_each_opponent() {
    assert_named_ban("Academic Probation", Zone::Hand);
}

fn assert_named_ban(card: &str, zone: Zone) {
    let mut scenario = board(FormatConfig::standard(), 3);
    let spell = add(&mut scenario, P0, card, zone);
    let own_bolt = add(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let opponents = [P1, P2].map(|player| {
        let bolt = add(&mut scenario, player, "Lightning Bolt", Zone::Hand);
        let opt = add(&mut scenario, player, "Opt", Zone::Hand);
        (player, bolt, opt)
    });
    let mut runner = start(scenario);

    if zone == Zone::Graveyard {
        runner.cast(spell).modal_back_face(true).commit();
    } else {
        runner.cast(spell).modes(&[0]).commit();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for (player, bolt, _) in opponents {
        assert!(
            castable(&runner, player, bolt),
            "{card} is still on the stack"
        );
    }
    name_on_resolution(&mut runner, P0, "Lightning Bolt");

    for (player, bolt, opt) in opponents {
        assert!(
            !castable(&runner, player, bolt),
            "{card} bans {player:?}'s Bolt"
        );
        assert!(
            castable(&runner, player, opt),
            "{card} allows {player:?}'s Opt"
        );
    }
    assert!(castable(&runner, P0, own_bolt));
}

// CR 101.2 + CR 601.3: a casting ban takes precedence over permission in any zone.
#[test]
fn named_spell_is_prohibited_in_each_castable_zone() {
    let mut scenario = board(FormatConfig::standard(), 2);
    let comply_card = add(&mut scenario, P0, "Failure", Zone::Graveyard);
    add(&mut scenario, P1, "Future Sight", Zone::Battlefield);
    let zones = [Zone::Hand, Zone::Graveyard, Zone::Exile, Zone::Library];
    let spells = zones.map(|zone| add(&mut scenario, P1, "Think Twice", zone));
    let opt = add(&mut scenario, P1, "Opt", Zone::Hand);
    let mut runner = start(scenario);
    let library = runner.state_mut().library_of_mut(P1);
    assert_eq!(library.pop_back(), Some(spells[3]));
    library.push_front(spells[3]);
    runner
        .state_mut()
        .objects
        .get_mut(&spells[2])
        .unwrap()
        .casting_permissions
        .push(CastingPermission::ExileWithAltCost {
            cost: ManaCost::zero(),
            cost_provenance: ExileGrantCostProvenance::Alternative,
            cast_transformed: false,
            constraint: None,
            granted_to: Some(P1),
            resolution_cleanup: None,
            duration: None,
            source_id: None,
            graveyard_replacement: None,
            enters_with_counter: None,
            enters_with_modifications: Default::default(),
            mana_spend_permission: None,
            cast_cost_modifier: None,
            single_use_group: None,
            alt_ability_cost: None,
        });
    for (zone, spell) in zones.into_iter().zip(spells) {
        assert!(castable(&runner, P1, spell), "reachable from {zone:?}");
    }

    comply(&mut runner, comply_card, "Think Twice");
    for (zone, spell) in zones.into_iter().zip(spells) {
        assert!(!castable(&runner, P1, spell), "prohibited from {zone:?}");
    }
    assert!(castable(&runner, P1, opt));
}

// CR 611.2a: the named ban ends at the start of the caster's next turn.
#[test]
fn comply_expires_before_upkeep_priority_of_the_casters_next_turn() {
    let mut scenario = board(FormatConfig::standard(), 3);
    let spell = add(&mut scenario, P0, "Failure", Zone::Graveyard);
    let bolt = add(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let opt = add(&mut scenario, P1, "Opt", Zone::Hand);
    let mut runner = start(scenario);
    assert!(castable(&runner, P1, bolt));

    comply(&mut runner, spell, "Lightning Bolt");
    next_upkeep(&mut runner, P1);
    assert!(!castable(&runner, P1, bolt));
    assert!(castable(&runner, P1, opt));
    advance(&mut runner, |r| r.state().phase == Phase::End);
    assert!(!castable(&runner, P1, bolt));
    next_upkeep(&mut runner, P2);
    assert!(!castable(&runner, P1, bolt));
    next_upkeep(&mut runner, P0);
    assert!(castable(&runner, P1, bolt));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
}

// CR 109.5: the spell's opponents are determined by its caster.
#[test]
fn stolen_comply_binds_to_its_casters_opponents_after_resolution() {
    let mut scenario = board(FormatConfig::standard(), 2);
    let spell = add(&mut scenario, P1, "Failure", Zone::Graveyard);
    let plunder = add_plunder(&mut scenario);
    let own_bolt = add(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let opposing_bolt = add(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let mut runner = start(scenario);
    assert!(castable(&runner, P1, opposing_bolt));

    cast_through_plunder(&mut runner, plunder, spell);
    name_on_resolution(&mut runner, P0, "Lightning Bolt");
    let source = &runner.state().objects[&spell];
    assert_eq!(source.zone, Zone::Exile);
    assert_eq!(source.controller, P1);
    assert!(!castable(&runner, P1, opposing_bolt));
    assert!(castable(&runner, P0, own_bolt));
}

// CR 709.3a + CR 709.4a + CR 702.102b: a fused spell has both names.
#[test]
fn naming_a_back_half_blocks_that_half_and_fuse() {
    for (front, chosen, has_fuse) in [("Fire", "Ice", false), ("Wear", "Tear", true)] {
        let mut scenario = board(FormatConfig::standard(), 2);
        let spell = add(&mut scenario, P0, "Failure", Zone::Graveyard);
        let split = add(&mut scenario, P1, front, Zone::Hand);
        add(&mut scenario, P0, "Darksteel Citadel", Zone::Battlefield);
        add(&mut scenario, P0, "Seal of Cleansing", Zone::Battlefield);
        let mut runner = start(scenario);
        let can_fuse = |runner: &GameRunner| {
            current_casting_variant_choice_options(runner.state(), P1, split)
                .iter()
                .any(|option| option.variant == CastingVariant::Fuse)
        };

        assert!(can_cast_modal_face_now(runner.state(), P1, split, true));
        assert!(can_cast_modal_face_now(runner.state(), P1, split, false));
        assert_eq!(can_fuse(&runner), has_fuse, "{front} before Comply");

        comply(&mut runner, spell, chosen);
        assert!(
            !can_cast_modal_face_now(runner.state(), P1, split, true),
            "{chosen}"
        );
        assert!(
            can_cast_modal_face_now(runner.state(), P1, split, false),
            "{front}"
        );
        assert!(!can_fuse(&runner), "{front} // {chosen}");
    }
}

// CR 305.1: naming a land does not prohibit playing it.
#[test]
fn comply_allows_playing_the_named_land() {
    let mut scenario = board(FormatConfig::standard(), 2);
    let spell = add(&mut scenario, P0, "Failure", Zone::Graveyard);
    let island = add(&mut scenario, P1, "Island", Zone::Hand);
    let mut runner = start(scenario);
    comply(&mut runner, spell, "Island");
    next_upkeep(&mut runner, P1);
    advance(&mut runner, |r| r.state().phase == Phase::PreCombatMain);

    let play = GameAction::PlayLand {
        object_id: island,
        card_id: runner.state().objects[&island].card_id,
    };
    assert!(legal_actions(runner.state()).contains(&play));
    runner.act(play).expect("play the land named by Comply");
    assert_eq!(runner.state().objects[&island].zone, Zone::Battlefield);
}

// CR 608.2d + CR 704.5e + CR 611.2a: the copy's name and duration outlive it.
#[test]
fn copied_comply_keeps_its_own_name_after_the_copy_ceases_to_exist() {
    let mut scenario = board(FormatConfig::standard(), 2);
    add(&mut scenario, P0, "Mountain", Zone::Battlefield);
    let spell = add(&mut scenario, P0, "Failure", Zone::Graveyard);
    let reverberate = add(&mut scenario, P0, "Reverberate", Zone::Hand);
    let bolt = add(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let think_twice = add(&mut scenario, P1, "Think Twice", Zone::Hand);
    let opt = add(&mut scenario, P1, "Opt", Zone::Hand);
    let mut runner = start(scenario);
    assert!(castable(&runner, P1, bolt));
    assert!(castable(&runner, P1, think_twice));
    runner.cast(spell).modal_back_face(true).commit();
    runner.cast(reverberate).target_object(spell).commit();
    advance(&mut runner, |r| {
        r.state()
            .stack
            .back()
            .is_some_and(|entry| entry.id != spell && entry.id != reverberate)
    });
    let copy = runner.state().stack.back().unwrap().id;
    assert_ne!(copy, spell);

    name_on_resolution(&mut runner, P0, "Lightning Bolt");
    assert!(!runner.state().objects.contains_key(&copy));
    assert!(!castable(&runner, P1, bolt), "the copy's ban survives it");
    name_on_resolution(&mut runner, P0, "Think Twice");
    assert!(
        !castable(&runner, P1, bolt),
        "the original has a separate name"
    );
    assert!(!castable(&runner, P1, think_twice));
    assert!(castable(&runner, P1, opt));
}

// CR 102.3 + CR 805.4: an opponent ban excludes teammates and uses the shared turn.
#[test]
fn comply_excludes_teammates_and_expires_on_the_casters_next_team_turn() {
    let mut scenario = board(FormatConfig::two_headed_giant(), 4);
    let spell = add(&mut scenario, P1, "Failure", Zone::Graveyard);
    let bolts = [P0, P2, P3].map(|p| add(&mut scenario, p, "Lightning Bolt", Zone::Hand));
    let mut runner = start(scenario);
    cast_teammates_comply(&mut runner, spell);

    assert!(castable(&runner, P0, bolts[0]), "P0 is on P1's team");
    assert!(!castable(&runner, P2, bolts[1]));
    assert!(!castable(&runner, P3, bolts[2]));

    next_upkeep(&mut runner, P2);
    assert!(!castable(&runner, P2, bolts[1]));
    next_upkeep(&mut runner, P0);
    assert!(castable(&runner, P2, bolts[1]));
    assert!(castable(&runner, P3, bolts[2]));
}

fn cast_teammates_comply(runner: &mut GameRunner, spell: ObjectId) {
    let cast = cast_action(runner, spell);
    apply(runner.state_mut(), P1, cast).expect("P1 casts while their team has priority");
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("choose Comply");
    name_on_resolution(runner, P1, "Lightning Bolt");
}

// CR 102.3: the cast restriction is shown only for the caster's opponents.
#[test]
fn comply_player_status_lists_only_the_casters_opponents() {
    let mut scenario = board(FormatConfig::two_headed_giant(), 4);
    let spell = add(&mut scenario, P1, "Failure", Zone::Graveyard);
    let mut runner = start(scenario);
    cast_teammates_comply(&mut runner, spell);
    let mut badged: Vec<_> = derive_views(runner.state(), None)
        .player_status
        .into_iter()
        .filter(|status| {
            status.kind == PlayerConditionKind::CantCastSpells && status.source == Some(spell)
        })
        .map(|status| status.player)
        .collect();
    badged.sort_unstable();
    assert_eq!(badged, [P2, P3]);
}

// CR 601.3: a spell cast before Comply resolves remains on the stack.
#[test]
fn comply_does_not_stop_a_spell_already_on_the_stack() {
    let mut scenario = board(FormatConfig::standard(), 2);
    let spell = add(&mut scenario, P1, "Failure", Zone::Graveyard);
    let plunder = add_plunder(&mut scenario);
    let bolt = add(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let mut runner = start(scenario);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority");
    runner.cast(bolt).target_player(P0).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 receives priority");
    cast_through_plunder(&mut runner, plunder, spell);
    name_on_resolution(&mut runner, P0, "Lightning Bolt");
    assert_eq!(runner.state().stack.back().unwrap().id, bolt);
    runner.resolve_top();
    assert_eq!(runner.state().players[0].life, 17);
}

// CR 102.3: the graveyard ban on other players includes the caster's teammate.
#[test]
fn shamans_trance_still_stops_its_casters_teammate() {
    let mut scenario = board(FormatConfig::two_headed_giant(), 4);
    let trance = add(&mut scenario, P0, "Shaman's Trance", Zone::Hand);
    let teammate = add(&mut scenario, P1, "Think Twice", Zone::Graveyard);
    let opponent = add(&mut scenario, P2, "Think Twice", Zone::Graveyard);
    let mut runner = start(scenario);
    assert!(castable(&runner, P1, teammate));
    assert!(castable(&runner, P2, opponent));
    runner.cast(trance).resolve();
    assert!(!castable(&runner, P1, teammate));
    assert!(!castable(&runner, P2, opponent));
}

// CR 800.4m: the ban persists until the departed caster's next turn would start.
#[test]
fn comply_expires_when_the_departed_casters_next_turn_would_begin() {
    let mut scenario = board(FormatConfig::standard(), 3);
    let spell = add(&mut scenario, P0, "Failure", Zone::Graveyard);
    let first = add(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let second = add(&mut scenario, P2, "Lightning Bolt", Zone::Hand);
    let mut runner = start(scenario);
    assert!(castable(&runner, P1, first));
    assert!(castable(&runner, P2, second));

    comply(&mut runner, spell, "Lightning Bolt");
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");
    if runner.state().active_player == P0 {
        next_upkeep(&mut runner, P1);
    }
    assert_eq!(runner.state().active_player, P1);
    assert!(!castable(&runner, P1, first));
    next_upkeep(&mut runner, P2);
    assert!(!castable(&runner, P2, second));
    next_upkeep(&mut runner, P1);
    assert!(castable(&runner, P1, first));
    assert!(castable(&runner, P2, second));
}
