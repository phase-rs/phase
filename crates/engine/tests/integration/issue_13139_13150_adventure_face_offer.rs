//! Issues #13139 and #13150: the Adventure face wasn't offered (a) when the card's
//! normal face is itself an instant or sorcery, and (b) when an effect other than
//! the card's own Adventure lets a player cast it from exile.
//!
//! CR 716.3a: casting a card as an Adventure evaluates only the alternative
//! characteristics. CR 716.3d: a card exiled by its own Adventure can't be cast
//! as an Adventure that way, although other effects that allow a player to cast
//! it may allow them to.

use engine::ai_support::legal_actions;
use engine::game::casting::{can_cast_object_now, spell_objects_available_to_cast};
use engine::game::perf_counters::take_cost_snapshot;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    CardPlayMode, CastingPermission, Duration, ExileGrantCostProvenance, PlayFromExileProvenance,
    TargetFilter, TargetRef, TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::CastFrequency;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn set_mana(runner: &mut GameRunner, mana: &[ManaType]) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .unwrap()
        .mana_pool;
    pool.clear();
    for m in mana {
        pool.add(ManaUnit::new(*m, ObjectId(0), false, vec![]));
    }
}

fn cast_listed(runner: &GameRunner, object_id: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id: id, .. } if *id == object_id),
    )
}

/// Announce the cast and, when the face prompt opens, report the offered faces
/// (`true` is the normal face).
fn begin_cast(runner: &mut GameRunner, object_id: ObjectId) -> Vec<bool> {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("listed cast should be accepted");
    legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseAdventureFace { creature } => Some(creature),
            _ => None,
        })
        .collect()
}

fn face_prompt_open(runner: &GameRunner) -> bool {
    matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Adventure { .. },
            ..
        }
    )
}

fn stack_variant(runner: &GameRunner, object_id: ObjectId) -> Option<CastingVariant> {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == object_id)
        .and_then(|entry| match entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } => Some(casting_variant),
            _ => None,
        })
}

fn zone_of(runner: &GameRunner, object_id: ObjectId) -> Zone {
    runner.state().objects[&object_id].zone
}

fn add_red(runner: &mut GameRunner, player: PlayerId, count: usize) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .mana_pool;
    for _ in 0..count {
        pool.add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    }
}

/// Cast Stomp from exile after `object_id` was exiled by another card's effect,
/// paying its {1}{R} with `mana`.
fn assert_stomp_castable_from_exile(runner: &mut GameRunner, giant: ObjectId, mana: [ManaType; 2]) {
    assert_eq!(zone_of(runner, giant), Zone::Exile, "reach: giant exiled");
    set_mana(runner, &mana);
    assert!(cast_listed(runner, giant), "Stomp costs {{1}}{{R}}");
    let faces = begin_cast(runner, giant);
    assert!(face_prompt_open(runner), "{:?}", runner.state().waiting_for);
    assert!(faces.contains(&false), "Stomp must be offered: {faces:?}");
    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose Stomp");
    let target = legal_actions(runner.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Player(p)) } if *p == P1)
        })
        .expect("Stomp targets a player");
    runner.act(target).expect("target the opponent");
    assert_eq!(
        stack_variant(runner, giant),
        Some(CastingVariant::Adventure)
    );
}

fn scenario_with_hand_card(
    name: &str,
) -> Option<(
    GameScenario,
    ObjectId,
    &'static engine::database::CardDatabase,
)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let id = scenario.add_real_card(P0, name, Zone::Hand, db);
    Some((scenario, id, db))
}

fn build(scenario: GameScenario, db: &engine::database::CardDatabase) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
}

#[test]
fn retrieve_prey_grant_offers_the_adventure_face() {
    let Some((mut scenario, hunter, db)) = scenario_with_hand_card("Tlincalli Hunter") else {
        return;
    };
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Graveyard, db);
    let mut runner = build(scenario, db);
    set_mana(
        &mut runner,
        &[ManaType::Green, ManaType::Green, ManaType::Green],
    );
    runner
        .cast(hunter)
        .adventure_face(false)
        .target_object(giant)
        .resolve();
    assert_stomp_castable_from_exile(&mut runner, giant, [ManaType::Red, ManaType::Red]);
}

#[test]
fn savvy_trader_grant_offers_the_adventure_face() {
    let Some((mut scenario, trader, db)) = scenario_with_hand_card("Savvy Trader") else {
        return;
    };
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Graveyard, db);
    let mut runner = build(scenario, db);
    set_mana(
        &mut runner,
        &[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
        ],
    );
    runner.cast(trader).target_object(giant).resolve();
    assert_stomp_castable_from_exile(&mut runner, giant, [ManaType::Red, ManaType::Red]);
}

#[test]
fn author_of_shadows_grant_offers_the_adventure_face() {
    let Some((mut scenario, author, db)) = scenario_with_hand_card("Author of Shadows") else {
        return;
    };
    let giant = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Graveyard, db);
    let mut runner = build(scenario, db);
    set_mana(
        &mut runner,
        &[
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
        ],
    );
    runner.cast(author).resolve();
    runner
        .act(GameAction::SelectCards { cards: vec![giant] })
        .expect("choose the exiled giant");
    assert_eq!(zone_of(&runner, giant), Zone::Exile, "reach: giant exiled");
    // The grant's any-color permission covers the Adventure too: {1}{R} from
    // black mana.
    assert_stomp_castable_from_exile(&mut runner, giant, [ManaType::Black, ManaType::Black]);
}

/// CR 716.3d: the permission the Adventure itself grants casts only the creature.
#[test]
fn own_adventure_exile_offers_only_the_normal_face() {
    let Some((scenario, giant, db)) = scenario_with_hand_card("Bonecrusher Giant") else {
        return;
    };
    let mut runner = build(scenario, db);
    set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
    runner
        .cast(giant)
        .adventure_face(false)
        .target_player(P1)
        .resolve();
    assert_eq!(
        zone_of(&runner, giant),
        Zone::Exile,
        "reach: went on an adventure"
    );

    set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
    assert!(
        !cast_listed(&runner, giant),
        "two red mana pays Stomp but not the creature"
    );
    set_mana(&mut runner, &[ManaType::Red, ManaType::Red, ManaType::Red]);
    assert!(cast_listed(&runner, giant));
    begin_cast(&mut runner, giant);
    assert!(!face_prompt_open(&runner));
    assert_eq!(stack_variant(&runner, giant), Some(CastingVariant::Normal));
}

/// CR 716.3a: Unlikely Meeting is evaluated on its own characteristics, so Twice
/// Upon a Time's "cast this spell only if you control two or more Doctors"
/// doesn't apply to it.
#[test]
fn sorcery_front_adventurer_can_be_cast_as_its_adventure() {
    let Some((scenario, card, db)) = scenario_with_hand_card("Twice Upon a Time") else {
        return;
    };
    let mut runner = build(scenario, db);
    set_mana(
        &mut runner,
        &[ManaType::Blue, ManaType::Blue, ManaType::Blue],
    );
    assert!(
        cast_listed(&runner, card),
        "Unlikely Meeting costs {{2}}{{U}}"
    );
    begin_cast(&mut runner, card);
    if face_prompt_open(&runner) {
        runner
            .act(GameAction::ChooseAdventureFace { creature: false })
            .expect("choose Unlikely Meeting");
    }
    assert_eq!(
        stack_variant(&runner, card),
        Some(CastingVariant::Adventure)
    );
    assert_eq!(runner.state().objects[&card].name, "Unlikely Meeting");
}

/// CR 716.3d: after Unlikely Meeting resolves, its own exile permission still
/// casts the normal sorcery face, under that face's casting restriction.
#[test]
fn sorcery_front_adventurer_casts_its_normal_face_from_its_adventure_exile() {
    let Some((mut scenario, card, db)) = scenario_with_hand_card("Twice Upon a Time") else {
        return;
    };
    scenario
        .add_creature(P0, "First Doctor", 2, 2)
        .with_subtypes(vec!["Doctor"]);
    scenario
        .add_creature(P0, "Second Doctor", 2, 2)
        .with_subtypes(vec!["Doctor"]);
    let mut runner = build(scenario, db);
    set_mana(
        &mut runner,
        &[ManaType::Blue, ManaType::Blue, ManaType::Blue],
    );
    runner.cast(card).adventure_face(false).resolve();
    assert_eq!(
        zone_of(&runner, card),
        Zone::Exile,
        "reach: went on an adventure"
    );

    set_mana(&mut runner, &[ManaType::Blue; 6]);
    assert!(cast_listed(&runner, card));
    begin_cast(&mut runner, card);
    assert!(!face_prompt_open(&runner));
    assert_eq!(runner.state().objects[&card].name, "Twice Upon a Time");
    assert_eq!(stack_variant(&runner, card), Some(CastingVariant::Normal));
}

/// Pushes a standing grant onto an exiled Bonecrusher Giant.
fn exiled_giant_with(
    grants: impl FnOnce(ObjectId) -> Vec<CastingPermission>,
) -> Option<(GameRunner, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Exile, db);
    let mut runner = build(scenario, db);
    runner
        .state_mut()
        .objects
        .get_mut(&giant)
        .expect("giant exists")
        .casting_permissions = grants(giant);
    Some((runner, giant))
}

/// The airbend shape: "its owner may cast it for {2} rather than its mana cost".
/// Stomp is cast for {2} as well, not for its printed {1}{R}.
#[test]
fn alternative_cost_grant_prices_the_adventure_face() {
    let Some((mut runner, giant)) = exiled_giant_with(|_| {
        vec![CastingPermission::ExileWithAltCost {
            cost: ManaCost::generic(2),
            cost_provenance: ExileGrantCostProvenance::Alternative,
            cast_transformed: false,
            constraint: None,
            granted_to: Some(P0),
            resolution_cleanup: None,
            duration: None,
            graveyard_replacement: None,
            single_use_group: None,
            enters_with_counter: None,
            enters_with_modifications: Default::default(),
            mana_spend_permission: None,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            source_id: None,
        }]
    }) else {
        return;
    };
    set_mana(&mut runner, &[ManaType::Colorless, ManaType::Colorless]);
    assert!(cast_listed(&runner, giant));
    begin_cast(&mut runner, giant);
    assert!(
        face_prompt_open(&runner),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose Stomp");
    let target = legal_actions(runner.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Player(p)) } if *p == P1)
        })
        .expect("Stomp targets a player");
    runner.act(target).expect("Stomp is paid with {2}");
    assert_eq!(
        stack_variant(&runner, giant),
        Some(CastingVariant::Adventure)
    );
}

fn impulse_grant(card_filter: TargetFilter) -> CastingPermission {
    CastingPermission::PlayFromExile {
        graveyard_replacement: None,
        provenance: PlayFromExileProvenance::Impulse,
        mode: CardPlayMode::Cast,
        duration: Duration::Permanent,
        granted_to: P0,
        frequency: CastFrequency::Unlimited,
        source_id: None,
        invalidation: None,
        source_name: None,
        exiled_by_ability_controller: None,
        mana_spend_permission: None,
        card_filter: Some(card_filter),
        single_use_group: None,
        single_use: false,
        cast_cost_modifier: None,
        alt_ability_cost: None,
        without_paying_mana_cost: false,
        land_enter_tapped: Default::default(),
        play_window: None,
    }
}

/// CR 716.3a: a grant for instant spells admits Stomp although it doesn't admit
/// Bonecrusher Giant.
#[test]
fn grant_admitting_only_the_adventure_lists_the_cast() {
    let Some((mut runner, giant)) = exiled_giant_with(|_| {
        vec![impulse_grant(TargetFilter::Typed(TypedFilter::new(
            TypeFilter::Instant,
        )))]
    }) else {
        return;
    };
    set_mana(&mut runner, &[ManaType::Red; 3]);
    assert!(cast_listed(&runner, giant));
    let faces = begin_cast(&mut runner, giant);
    assert_eq!(faces, vec![false], "only Stomp: {faces:?}");
}

/// CR 716.3d: the card's own Adventure permission doesn't lend the Adventure face
/// to a sibling grant that admits only the creature.
#[test]
fn own_adventure_permission_does_not_admit_the_adventure_beside_a_creature_grant() {
    let Some((mut runner, giant)) = exiled_giant_with(|_| {
        vec![
            CastingPermission::AdventureCreature { granted_to: None },
            impulse_grant(TargetFilter::Typed(TypedFilter::creature())),
        ]
    }) else {
        return;
    };
    set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
    assert!(!cast_listed(&runner, giant), "Stomp has no permission");
    set_mana(&mut runner, &[ManaType::Red; 3]);
    assert!(
        cast_listed(&runner, giant),
        "reach: the creature is castable"
    );
}

/// A grant made to another player lets them cast the owner's card as Stomp, and
/// gives the owner nothing.
#[test]
fn a_grant_to_another_player_gives_the_owner_no_cast() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Exile, db);
    let mut runner = build(scenario, db);
    runner
        .state_mut()
        .objects
        .get_mut(&giant)
        .expect("giant exists")
        .casting_permissions = vec![impulse_grant(TargetFilter::Any)];
    set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
    assert!(
        cast_listed(&runner, giant),
        "reach: the grantee may cast it"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("pass to the owner");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    add_red(&mut runner, P1, 3);
    assert!(!cast_listed(&runner, giant));
}

/// Asking which faces the grant admits leaves the real card as it was.
#[test]
fn the_face_prompt_leaves_the_exiled_card_unchanged() {
    let Some((mut runner, giant)) = exiled_giant_with(|_| vec![impulse_grant(TargetFilter::Any)])
    else {
        return;
    };
    set_mana(&mut runner, &[ManaType::Red; 3]);
    let permissions = runner.state().objects[&giant].casting_permissions.clone();
    begin_cast(&mut runner, giant);
    assert!(face_prompt_open(&runner));
    let card = &runner.state().objects[&giant];
    assert_eq!(card.zone, Zone::Exile);
    assert_eq!(card.name, "Bonecrusher Giant");
    assert_eq!(card.casting_permissions, permissions);
}

/// CR 800.4a: the card leaves the game with its owner while another player is
/// choosing its face.
#[test]
fn the_owner_conceding_at_the_face_prompt_ends_the_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Exile, db);
    let mut runner = build(scenario, db);
    runner
        .state_mut()
        .objects
        .get_mut(&giant)
        .expect("giant exists")
        .casting_permissions = vec![impulse_grant(TargetFilter::Any)];
    set_mana(&mut runner, &[ManaType::Red; 3]);
    begin_cast(&mut runner, giant);
    assert!(face_prompt_open(&runner));
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(!cast_listed(&runner, giant));
    runner
        .act(GameAction::PassPriority)
        .expect("play continues");
}

#[test]
fn conceding_at_the_face_prompt_does_not_stall_the_game() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Exile, db);
    let mut runner = build(scenario, db);
    runner
        .state_mut()
        .objects
        .get_mut(&giant)
        .expect("giant exists")
        .casting_permissions = vec![impulse_grant(TargetFilter::Any)];
    set_mana(&mut runner, &[ManaType::Red; 3]);
    begin_cast(&mut runner, giant);
    assert!(face_prompt_open(&runner));
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("concede");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player != P0),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .expect("play continues");
}

/// CR 716.3d: "that player" is the Adventure spell's controller, so casting an
/// opponent's card as Stomp leaves the creature to the caster, not the owner.
#[test]
fn stomp_cast_from_an_opponents_card_leaves_the_creature_to_the_caster() {
    let Some((mut scenario, author, db)) = scenario_with_hand_card("Author of Shadows") else {
        return;
    };
    let giant = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Graveyard, db);
    let mut runner = build(scenario, db);
    set_mana(&mut runner, &[ManaType::Black; 5]);
    runner.cast(author).resolve();
    runner
        .act(GameAction::SelectCards { cards: vec![giant] })
        .expect("choose the exiled giant");
    assert_stomp_castable_from_exile(&mut runner, giant, [ManaType::Black, ManaType::Black]);
    runner.advance_until_stack_empty();
    assert_eq!(
        zone_of(&runner, giant),
        Zone::Exile,
        "reach: Stomp resolved"
    );

    set_mana(&mut runner, &[ManaType::Red; 3]);
    assert!(
        cast_listed(&runner, giant),
        "the caster may cast the creature"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("pass to the owner");
    add_red(&mut runner, P1, 3);
    assert!(!cast_listed(&runner, giant), "not on the owner's priority");

    // The owner still may not on their own turn, when a creature could be cast.
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    add_red(&mut runner, P1, 3);
    assert!(!cast_listed(&runner, giant), "the owner has no permission");
}

/// The same for a land-front Adventure: the caster may play the land.
#[test]
fn adventure_cast_from_an_opponents_land_leaves_the_land_to_the_caster() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_real_card(P1, "Lindblum, Industrial Regency", Zone::Exile, db);
    let mut runner = build(scenario, db);
    runner
        .state_mut()
        .objects
        .get_mut(&land)
        .expect("land exists")
        .casting_permissions = vec![impulse_grant(TargetFilter::Any)];
    set_mana(&mut runner, &[ManaType::Red; 3]);
    assert!(cast_listed(&runner, land), "Mage Siege");
    begin_cast(&mut runner, land);
    if face_prompt_open(&runner) {
        runner
            .act(GameAction::ChooseAdventureFace { creature: false })
            .expect("choose Mage Siege");
    }
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, land), Zone::Exile, "reach: resolved");
    assert!(
        legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::PlayLand { object_id, .. } if *object_id == land
        )),
        "the caster may play the land: {:?}",
        runner.state().objects[&land].casting_permissions
    );
}

/// CR 800.4a: another player's departure can take the mana the choice needs.
#[test]
fn losing_the_only_mana_at_the_face_prompt_ends_the_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Exile, db);
    let lands = [
        scenario.add_real_card(p2, "Mountain", Zone::Battlefield, db),
        scenario.add_real_card(p2, "Mountain", Zone::Battlefield, db),
    ];
    let mut runner = build(scenario, db);
    for land in lands {
        let object = runner.state_mut().objects.get_mut(&land).expect("land");
        object.controller = P0;
        object.base_controller = Some(P0);
    }
    runner
        .state_mut()
        .objects
        .get_mut(&giant)
        .expect("giant exists")
        .casting_permissions = vec![impulse_grant(TargetFilter::Any)];
    assert!(cast_listed(&runner, giant), "reach: the borrowed lands pay");
    begin_cast(&mut runner, giant);
    assert!(face_prompt_open(&runner));
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("concede");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .expect("play continues");
}

/// However many exiled cards are asked about their other face, the listing pass
/// copies the game once for all of them. Judging whether each one can be cast
/// still copies per card, as it does for a card in hand.
#[test]
fn many_exiled_adventure_cards_share_one_copy_of_the_game() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for count in [1, 6] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let giants: Vec<ObjectId> = (0..count)
            .map(|_| scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Exile, db))
            .collect();
        let mut runner = build(scenario, db);
        // A grant for instants admits only Stomp, so each card has to be turned
        // over to be listed.
        for giant in &giants {
            runner
                .state_mut()
                .objects
                .get_mut(giant)
                .expect("giant exists")
                .casting_permissions = vec![impulse_grant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Instant,
            )))];
        }
        let before = take_cost_snapshot();
        let offered = spell_objects_available_to_cast(runner.state(), P0);
        assert_eq!(
            take_cost_snapshot().since(before).state_copies,
            1,
            "{count}"
        );
        assert!(
            giants.iter().all(|giant| offered.contains(giant)),
            "{count}"
        );
    }
}

/// Turning an exiled card over to judge its other face costs one copy of the
/// game: the copy that asks the grant is the one the face is then cast from.
#[test]
fn judging_an_exiled_adventure_card_copies_the_game_once_to_turn_it() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let copies = ["Lightning Bolt", "Bonecrusher Giant"].map(|name| {
        let mut scenario = GameScenario::new();
        // Outside a main phase only Stomp can be cast.
        scenario.at_phase(Phase::Upkeep);
        let card = scenario.add_real_card(P0, name, Zone::Exile, db);
        let mut runner = build(scenario, db);
        runner
            .state_mut()
            .objects
            .get_mut(&card)
            .expect("card exists")
            .casting_permissions = vec![impulse_grant(TargetFilter::Typed(TypedFilter::new(
            TypeFilter::Instant,
        )))];
        set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
        let before = take_cost_snapshot();
        assert!(can_cast_object_now(runner.state(), P0, card), "{name}");
        take_cost_snapshot().since(before).state_copies
    });
    // An instant under the same grant pays every other copy and no turning.
    assert_eq!(copies[1], copies[0] + 1, "instant and Adventure card");
}

/// CR 716.3d: "that player" is whoever controls the spell as it resolves.
#[test]
fn a_stolen_adventure_leaves_the_creature_to_the_thief() {
    let Some((mut scenario, giant, db)) = scenario_with_hand_card("Bonecrusher Giant") else {
        return;
    };
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    let mut runner = build(scenario, db);
    set_mana(&mut runner, &[ManaType::Red, ManaType::Red]);
    runner
        .cast(giant)
        .adventure_face(false)
        .target_player(P1)
        .commit();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P1)
        .unwrap()
        .mana_pool;
    for _ in 0..7 {
        pool.add(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    }
    runner.cast(commandeer).target_object(giant).resolve();
    runner.advance_until_stack_empty();

    let card = &runner.state().objects[&giant];
    assert_eq!(card.zone, Zone::Exile, "reach: Stomp resolved");
    assert_eq!(
        card.casting_permissions,
        vec![CastingPermission::AdventureCreature {
            granted_to: Some(P1)
        }]
    );
}

/// CR 716.3d: the thief of a spell that paused on its search gets the creature.
#[test]
fn a_stolen_adventure_paused_on_its_search_leaves_the_creature_to_the_thief() {
    let Some((mut scenario, giant, db)) = scenario_with_hand_card("Beanstalk Giant") else {
        return;
    };
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    let forest = scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let mut runner = build(scenario, db);
    set_mana(&mut runner, &[ManaType::Green; 3]);
    runner.cast(giant).adventure_face(false).commit();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P1)
        .unwrap()
        .mana_pool;
    for _ in 0..7 {
        pool.add(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    }
    runner.cast(commandeer).target_object(giant).resolve();

    let mut thief_searched = false;
    for _ in 0..16 {
        let action = match &runner.state().waiting_for {
            WaitingFor::SearchChoice { player, .. } => {
                assert_eq!(*player, P1, "the thief searches");
                thief_searched = true;
                GameAction::SelectCards {
                    cards: vec![forest],
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("answer");
    }

    assert!(thief_searched, "reach: the resolution paused on the search");
    let card = &runner.state().objects[&giant];
    assert_eq!(card.zone, Zone::Exile, "reach: Fertile Footsteps resolved");
    assert_eq!(
        card.casting_permissions,
        vec![CastingPermission::AdventureCreature {
            granted_to: Some(P1)
        }]
    );
}
