//! Issue #11717 — CR 601.2a + CR 601.2b: when two or more top-of-library cast
//! permissions with different terms admit the top card, the caster announces
//! which permission (and so which terms) the cast uses, through
//! `WaitingFor::CastingVariantChoice`. Each option names its permission in
//! `CastingVariantChoiceOption::library_permission`.
//!
//! Verbatim Oracle text (MTGJSON 5.3.0+20261015):
//!
//! Bolas's Citadel: "You may look at the top card of your library any time.
//! You may play lands and cast spells from the top of your library. If you cast
//! a spell this way, pay life equal to its mana value rather than pay its mana
//! cost. {T}, Sacrifice ten nonland permanents: Each opponent loses 10 life."
//!
//! Future Sight / Magus of the Future: "Play with the top card of your library
//! revealed. You may play lands and cast spells from the top of your library."
//!
//! Thundermane Dragon: "Flying / You may look at the top card of your library
//! any time. / You may cast creature spells with power 4 or greater from the top
//! of your library. If you cast a creature spell this way, it gains haste until
//! end of turn."
//!
//! Assemble the Players: "You may look at the top card of your library any
//! time. / Once each turn, you may cast a creature spell with power 2 or less
//! from the top of your library."
//!
//! Bonecrusher Giant // Stomp (integration fixture): Bonecrusher Giant {2}{R}
//! 4/3; Stomp {1}{R} Adventure.
//!
//! The library creatures are textless vanilla bodies named after the printed
//! vanilla creatures Craw Wurm (6/4, {4}{G}{G}) and Grizzly Bears (2/2,
//! {1}{G}).
//!
//! CR 118.9: Citadel's life payment is an alternative cost, so the permission
//! used is observable as the payment. CR 611.3d: Thundermane's haste rider
//! belongs to its permission. Assemble the Players ruling: each copy's
//! permission may be used once each turn, and each is its own permission.

use std::collections::BTreeSet;

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityCost;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariantChoiceOption, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::CastFrequency;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const BOLAS_CITADEL: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library. If you cast a spell this way, pay life equal to its mana value rather than pay its mana cost.\n{T}, Sacrifice ten nonland permanents: Each opponent loses 10 life.";

const FUTURE_SIGHT: &str = "Play with the top card of your library revealed.\nYou may play lands and cast spells from the top of your library.";

const THUNDERMANE: &str = "Flying\nYou may look at the top card of your library any time.\nYou may cast creature spells with power 4 or greater from the top of your library. If you cast a creature spell this way, it gains haste until end of turn.";

const ASSEMBLE_THE_PLAYERS: &str = "You may look at the top card of your library any time.\nOnce each turn, you may cast a creature spell with power 2 or less from the top of your library.";

fn add_citadel(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Bolas's Citadel", BOLAS_CITADEL)
        .id()
}

fn add_future_sight(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Future Sight", FUTURE_SIGHT)
        .id()
}

fn add_magus_of_the_future(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Magus of the Future", 2, 3, FUTURE_SIGHT)
        .id()
}

fn add_thundermane(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Thundermane Dragon", 4, 4, THUNDERMANE)
        .id()
}

fn add_assemble_the_players(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Assemble the Players", ASSEMBLE_THE_PLAYERS)
        .id()
}

/// Craw Wurm, {4}{G}{G} (mana value 6), on top of P0's library.
fn add_craw_wurm_to_library_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            generic: 4,
        })
        .id()
}

/// Grizzly Bears, {1}{G} (mana value 2), on top of P0's library.
fn add_bears_to_library_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id()
}

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// P0's precombat main at 20 life with `pool` floating; `setup` adds the cards.
fn board<T>(pool: Vec<ManaUnit>, setup: impl FnOnce(&mut GameScenario) -> T) -> (GameRunner, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ids = setup(&mut scenario);
    scenario.with_mana_pool(P0, pool);
    scenario.with_life(P0, 20);
    (scenario.build(), ids)
}

/// Citadel and Future Sight in `citadel_first` battlefield order, Craw Wurm on
/// top. Returns `(citadel, future_sight, wurm)`.
fn citadel_and_future_sight(
    pool: Vec<ManaUnit>,
    citadel_first: bool,
) -> (GameRunner, (ObjectId, ObjectId, ObjectId)) {
    board(pool, |scenario| {
        let (citadel, future_sight) = if citadel_first {
            let citadel = add_citadel(scenario);
            (citadel, add_future_sight(scenario))
        } else {
            let future_sight = add_future_sight(scenario);
            (add_citadel(scenario), future_sight)
        };
        (
            citadel,
            future_sight,
            add_craw_wurm_to_library_top(scenario),
        )
    })
}

/// Propose the cast of `spell` (CR 601.2a) through the public action.
fn announce_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast starts");
}

/// The open permission menu's options.
fn menu_options(runner: &GameRunner) -> Vec<CastingVariantChoiceOption> {
    match &runner.state().waiting_for {
        WaitingFor::CastingVariantChoice { options, .. } => options.clone(),
        other => panic!("expected the permission menu, got {other:?}"),
    }
}

fn permission_source(option: &CastingVariantChoiceOption) -> Option<ObjectId> {
    option.library_permission.as_ref().map(|latch| latch.source)
}

fn index_of(options: &[CastingVariantChoiceOption], source: ObjectId) -> usize {
    options
        .iter()
        .position(|option| permission_source(option) == Some(source))
        .unwrap_or_else(|| panic!("no option announces {source:?}: {options:?}"))
}

fn sources(options: &[CastingVariantChoiceOption]) -> BTreeSet<ObjectId> {
    options.iter().filter_map(permission_source).collect()
}

/// Answer the menu with `index` and resolve the spell onto the battlefield.
fn choose_and_resolve(runner: &mut GameRunner, index: usize, spell: ObjectId) {
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("the announced permission authorizes the cast");
    resolve_cast(runner, spell);
}

/// The cast went ahead with no permission menu; resolve it onto the battlefield.
fn resolve_without_menu(runner: &mut GameRunner, spell: ObjectId) {
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::CastingVariantChoice { .. }
        ),
        "no permission menu is offered, got {:?}",
        runner.state().waiting_for
    );
    resolve_cast(runner, spell);
}

fn resolve_cast(runner: &mut GameRunner, spell: ObjectId) {
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "reach guard: the spell is cast, waiting for {:?}",
        runner.state().waiting_for
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Battlefield,
        "the creature spell resolves onto the battlefield"
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
}

fn pool(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn has_haste(runner: &GameRunner, id: ObjectId) -> bool {
    object_has_effective_keyword_kind(runner.state(), id, KeywordKind::Haste)
}

fn slot_used(runner: &GameRunner, source: ObjectId) -> bool {
    runner
        .state()
        .top_of_library_cast_permissions_used
        .contains(&source)
}

/// T1 — CR 601.2b + CR 118.9: Citadel and Future Sight both admit Craw Wurm, on
/// different terms. The cast opens a menu with one option per permission, both
/// answerable, and electing Future Sight pays {4}{G}{G} and no life.
#[test]
fn citadel_and_future_sight_announce_future_sight() {
    let (mut runner, (citadel, future_sight, wurm)) =
        citadel_and_future_sight(mana(ManaType::Green, 6), true);
    announce_cast(&mut runner, wurm);
    let options = menu_options(&runner);
    assert_eq!(options.len(), 2, "reach guard: one option per permission");
    assert_eq!(sources(&options), BTreeSet::from([citadel, future_sight]));
    let legal = engine::ai_support::legal_actions(runner.state());
    for index in [0, 1] {
        assert!(
            legal.contains(&GameAction::ChooseCastingVariant { index }),
            "option {index} is answerable, legal {legal:?}"
        );
    }
    // CR 601.2f-h: Citadel's option shows its life payment; Future Sight's
    // pays mana only.
    assert!(matches!(
        options[index_of(&options, citadel)].additional_cost,
        Some(AbilityCost::PayLife { .. })
    ));
    assert_eq!(
        options[index_of(&options, future_sight)].additional_cost,
        None
    );

    choose_and_resolve(&mut runner, index_of(&options, future_sight), wurm);
    assert_eq!(runner.life(P0), 20, "Future Sight's cast pays no life");
    assert_eq!(pool(&runner), 0, "Future Sight's cast pays {{4}}{{G}}{{G}}");
}

/// T2 — CR 118.9: electing Citadel, entered second, pays 6 life rather than
/// the mana cost.
#[test]
fn citadel_and_future_sight_announce_citadel() {
    let (mut runner, (citadel, _future_sight, wurm)) =
        citadel_and_future_sight(mana(ManaType::Green, 6), false);
    announce_cast(&mut runner, wurm);
    let options = menu_options(&runner);
    assert_eq!(options.len(), 2, "reach guard: one option per permission");

    choose_and_resolve(&mut runner, index_of(&options, citadel), wurm);
    assert_eq!(
        runner.life(P0),
        14,
        "Citadel's cast pays Craw Wurm's mana value"
    );
    assert_eq!(pool(&runner), 6, "Citadel's cast spends no mana");
}

/// T4 — CR 601.2b + CR 118.9: with no mana only Citadel's terms are payable,
/// so the cast goes ahead under Citadel without a menu.
#[test]
fn only_payable_permission_needs_no_announcement() {
    let (mut runner, (_citadel, _future_sight, wurm)) = citadel_and_future_sight(Vec::new(), true);
    announce_cast(&mut runner, wurm);
    resolve_without_menu(&mut runner, wurm);
    assert_eq!(runner.life(P0), 14, "the cast used Citadel's life payment");
}

/// T5 — CR 601.2b: Future Sight and Magus of the Future grant the same terms,
/// so either casts the same spell and no announcement is asked for.
#[test]
fn equal_terms_permissions_collapse() {
    let (mut runner, wurm) = board(mana(ManaType::Green, 6), |scenario| {
        add_future_sight(scenario);
        add_magus_of_the_future(scenario);
        add_craw_wurm_to_library_top(scenario)
    });
    announce_cast(&mut runner, wurm);
    resolve_without_menu(&mut runner, wurm);
    assert_eq!(pool(&runner), 0, "the cast pays {{4}}{{G}}{{G}}");
    assert_eq!(runner.life(P0), 20);
}

/// T6 — CR 715.3 + CR 601.2b + CR 611.3d: Bonecrusher Giant on top of the
/// library under Thundermane Dragon and Citadel: choosing the creature face
/// reaches the permission menu, and electing Thundermane pays {2}{R} and
/// grants haste.
#[test]
fn library_adventure_creature_face_announces_its_permission() {
    let db = load_db().expect("the committed integration card fixture loads");
    let (mut runner, (thundermane, giant)) = board(mana(ManaType::Red, 3), |scenario| {
        let thundermane = add_thundermane(scenario);
        add_citadel(scenario);
        (
            thundermane,
            scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Library, db),
        )
    });
    assert_eq!(
        runner.state().players[0].library.front(),
        Some(&giant),
        "reach guard: Bonecrusher Giant is the top card"
    );
    announce_cast(&mut runner, giant);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            }
        ),
        "reach guard: the Adventure face offer comes first, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAdventureFace { creature: true })
        .expect("the creature face is chosen");
    let options = menu_options(&runner);
    assert_eq!(options.len(), 2, "one option per permission");

    choose_and_resolve(&mut runner, index_of(&options, thundermane), giant);
    assert!(
        has_haste(&runner, giant),
        "the cast used Thundermane's permission"
    );
    assert_eq!(pool(&runner), 0, "Thundermane's cast pays {{2}}{{R}}");
    assert_eq!(runner.life(P0), 20);
}

/// T7 — CR 601.2a (Assemble the Players ruling): two Assemble the Players are
/// two once-each-turn permissions, never merged. The first cast announces A,
/// which an unannounced cast would not elect (bounded grants are elected latest
/// first), and spends only A's slot; the second cast is authorized only by B,
/// so it needs no menu, and both slots are spent.
#[test]
fn two_bounded_permissions_are_announced_separately() {
    let (mut runner, (assemble_a, assemble_b, first, second)) =
        board(mana(ManaType::Green, 4), |scenario| {
            let assemble_a = add_assemble_the_players(scenario);
            let assemble_b = add_assemble_the_players(scenario);
            let second = add_bears_to_library_top(scenario);
            let first = add_bears_to_library_top(scenario);
            (assemble_a, assemble_b, first, second)
        });
    announce_cast(&mut runner, first);
    let options = menu_options(&runner);
    assert_eq!(options.len(), 2, "reach guard: one option per permission");
    assert_eq!(sources(&options), BTreeSet::from([assemble_a, assemble_b]));
    assert_eq!(
        permission_source(&options[0]),
        Some(assemble_b),
        "reach guard: B, entered last, heads the menu as the unannounced default"
    );

    choose_and_resolve(&mut runner, index_of(&options, assemble_a), first);
    assert!(slot_used(&runner, assemble_a), "A's slot is spent");
    assert!(!slot_used(&runner, assemble_b), "B's slot is untouched");

    assert_eq!(
        runner.state().players[0].library.front(),
        Some(&second),
        "reach guard: the second Grizzly Bears is now on top"
    );
    announce_cast(&mut runner, second);
    resolve_without_menu(&mut runner, second);
    assert!(
        slot_used(&runner, assemble_b),
        "the second cast spent B's slot"
    );
    assert!(slot_used(&runner, assemble_a));
}

/// T8 — CR 601.2a + CR 601.2b: an answer whose announced terms were forged
/// (Citadel's option with its life payment removed) is refused before
/// anything is paid.
#[test]
fn forged_permission_terms_are_refused() {
    let (mut runner, (citadel, _future_sight, wurm)) =
        citadel_and_future_sight(mana(ManaType::Green, 6), true);
    announce_cast(&mut runner, wurm);
    let options = menu_options(&runner);
    let index = index_of(&options, citadel);

    let mut control = GameRunner::from_state(runner.state().clone());
    control
        .act(GameAction::ChooseCastingVariant { index })
        .expect("reach guard: the unforged answer is accepted");

    let mut forged = options.clone();
    forged[index]
        .library_permission
        .as_mut()
        .expect("Citadel's option names its permission")
        .alt_cost = None;
    let WaitingFor::CastingVariantChoice { options, .. } = &mut runner.state_mut().waiting_for
    else {
        unreachable!("the menu is open");
    };
    *options = forged;

    assert!(
        runner
            .act(GameAction::ChooseCastingVariant { index })
            .is_err(),
        "forged permission terms are refused"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastingVariantChoice { .. }
        ),
        "the menu stays open, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&wurm].zone, Zone::Library);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(pool(&runner), 6);
}

/// T11 — CR 601.2a: Assemble the Players entered before Citadel, yet the menu
/// lists the unlimited Citadel first (the grant an unannounced read elects),
/// so the default answer never spends the once-each-turn slot.
#[test]
fn unlimited_permission_is_offered_first() {
    let (mut runner, (assemble, citadel, bears)) = board(mana(ManaType::Green, 2), |scenario| {
        let assemble = add_assemble_the_players(scenario);
        let citadel = add_citadel(scenario);
        (assemble, citadel, add_bears_to_library_top(scenario))
    });
    announce_cast(&mut runner, bears);
    let options = menu_options(&runner);
    assert_eq!(options.len(), 2, "reach guard: one option per permission");
    let first = options[0]
        .library_permission
        .as_ref()
        .expect("the option names its permission");
    assert_eq!(
        (first.source, first.frequency),
        (citadel, CastFrequency::Unlimited)
    );
    let second = options[1]
        .library_permission
        .as_ref()
        .expect("the option names its permission");
    assert_eq!(
        (second.source, second.frequency),
        (assemble, CastFrequency::OncePerTurn)
    );

    choose_and_resolve(&mut runner, 0, bears);
    assert_eq!(runner.life(P0), 18, "Citadel's cast pays 2 life");
    assert_eq!(pool(&runner), 2, "Citadel's cast spends no mana");
    assert!(
        !slot_used(&runner, assemble),
        "Assemble the Players' slot is not spent"
    );
}

/// T12 — CR 715.3 + CR 601.3: Bonecrusher Giant in hand is not admitted by
/// either library permission, so its creature face is cast for {2}{R} with no
/// permission menu and no haste.
#[test]
fn hand_adventure_creature_face_is_unchanged() {
    let db = load_db().expect("the committed integration card fixture loads");
    let (mut runner, giant) = board(mana(ManaType::Red, 3), |scenario| {
        add_citadel(scenario);
        add_thundermane(scenario);
        scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db)
    });
    announce_cast(&mut runner, giant);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            }
        ),
        "reach guard: the Adventure face offer comes first, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAdventureFace { creature: true })
        .expect("the creature face is chosen");
    resolve_without_menu(&mut runner, giant);
    assert_eq!(pool(&runner), 0, "the creature face pays {{2}}{{R}}");
    assert_eq!(runner.life(P0), 20);
    assert!(!has_haste(&runner, giant));
}
