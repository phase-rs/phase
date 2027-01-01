//! CR 602.1a + CR 107.3a + CR 601.2b via CR 602.2b: an activation cost that exiles cards from the
//! graveyard announces its X, whether X is the number of cards (Necropolis Fiend, Ludevic, Taigam,
//! Winter) or their mana value (Osgir), and whether or not the same X is also paid as `{X}` mana.
//! The announced X fixes the mana cost when it contains X, the exile prompt, and the effect.
//! CR 601.2g: Mana abilities precede cost payment. This engine pays the mana leg before the exile
//! leg, an order permitted by CR 601.2h. A source's own delve pays for none of it (CR 702.66a).
//!
//! Every card is the printed card from the integration fixture, placed with `add_real_card` and
//! driven through the public `GameRunner` actions from `GameAction::ActivateAbility` until the stack
//! is empty again.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::database::card_db::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, interaction_action_id,
};
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::parse_counter_type;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ManaChoice, PayCostKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionPresentationSurface, InteractionResponseSpec,
    InteractionSessionId, SelectionConstraint,
};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::{ExileCostSourceZone, Zone};

use crate::support::shared_card_db;

const OSGIR: &str = "Osgir, the Reconstructor";
const FIEND: &str = "Necropolis Fiend";
const LUDEVIC: &str = "Ludevic, Necrogenius";
const TAIGAM: &str = "Taigam, Sidisi's Hand";
const WINTER: &str = "Winter, Cursed Rider";
const TASIGUR: &str = "Tasigur, the Golden Fang";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

struct Board {
    runner: GameRunner,
    source: ObjectId,
    /// The `graveyard` cards, in the order they were asked for.
    graveyard: Vec<ObjectId>,
}

/// P0 to act in the precombat main phase with `source` on the battlefield, `graveyard` in P0's
/// graveyard and `mana` in P0's pool.
fn board(source: &str, graveyard: &[&str], mana: &[ManaType]) -> Board {
    board_with(source, graveyard, mana, |_| ()).0
}

fn board_with<T>(
    source: &str,
    graveyard: &[&str],
    mana: &[ManaType],
    extra: impl FnOnce(&mut GameScenario) -> T,
) -> (Board, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, source, Zone::Battlefield, db());
    let graveyard = graveyard
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db()))
        .collect();
    let extra = extra(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    let board = Board {
        runner: scenario.build(),
        source,
        graveyard,
    };
    (board, extra)
}

impl Board {
    /// `land` untapped with exactly `count` counters, as after some turns of use.
    fn ready_with_counters(&mut self, land: ObjectId, counter: &str, count: u32) {
        let land = self.runner.state_mut().objects.get_mut(&land).unwrap();
        land.tapped = false;
        land.counters_mut(Reader::Outside)
            .insert(parse_counter_type(counter), count);
    }

    /// Cast `card` for its mutate cost and put it on top of `host`.
    fn mutate(&mut self, card: ObjectId, host: ObjectId) {
        self.runner
            .cast(card)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(host)
            .commit();
        self.runner.advance_until_stack_empty();
        self.runner
            .act(GameAction::ChooseMutateMergeSide {
                side: engine::game::merge::MergeSide::Top,
            })
            .expect("the creatures merge");
        self.runner.advance_until_stack_empty();
    }

    fn activation(&self, payment_mode: CastPaymentMode) -> GameAction {
        GameAction::ActivateAbility {
            source_id: self.source,
            ability_index: self.runner.state().objects[&self.source]
                .abilities
                .iter()
                .position(|ability| {
                    ability
                        .description
                        .as_deref()
                        .is_some_and(|text| text.contains("from your graveyard"))
                })
                .expect("the source has the graveyard-exile ability"),
            payment_mode,
        }
    }

    fn activate(&mut self) {
        let action = self.activation(CastPaymentMode::Auto);
        self.runner.act(action).expect("the activation is legal");
    }

    fn is_offered(&self) -> bool {
        legal_actions(self.runner.state()).contains(&self.activation(CastPaymentMode::Auto))
    }

    fn x_range(&self) -> (u32, u32) {
        let WaitingFor::ChooseXValue {
            player, min, max, ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected the X announcement, found {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        (*min, *max)
    }

    fn choose_x(&mut self, value: u32) {
        self.runner
            .act(GameAction::ChooseX { value })
            .unwrap_or_else(|error| panic!("X={value} is payable: {error:?}"));
    }

    fn choose_target(&mut self, target: ObjectId) {
        assert!(
            matches!(
                self.runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "expected the target prompt, found {:?}",
            self.runner.state().waiting_for
        );
        self.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the target is legal");
    }

    /// The cards the graveyard-exile prompt offers, and how many it asks for: exactly that many.
    fn exile_prompt(&self) -> (Vec<ObjectId>, usize) {
        let WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Graveyard,
                },
            choices,
            count,
            min_count,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected the graveyard-exile prompt, found {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(min_count, count, "the exile takes exactly this many cards");
        (choices.clone(), *count)
    }

    fn exile(&mut self, cards: &[ObjectId]) {
        self.runner
            .act(GameAction::SelectCards {
                cards: cards.to_vec(),
            })
            .expect("the selection pays the exile cost");
    }

    fn activate_manually(&mut self) {
        let action = self.activation(CastPaymentMode::Manual);
        self.runner.act(action).expect("the activation is legal");
    }

    fn assert_mana_window(&self) {
        assert!(
            matches!(
                self.runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ),
            "expected the mana window, found {:?}",
            self.runner.state().waiting_for
        );
    }

    /// The ability of `source` whose text contains `text`.
    fn mana_ability(&self, source: ObjectId, text: &str) -> GameAction {
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: self.runner.state().objects[&source]
                .abilities
                .iter()
                .position(|ability| {
                    ability
                        .description
                        .as_deref()
                        .is_some_and(|description| description.contains(text))
                })
                .expect("the source has that ability"),
            payment_mode: CastPaymentMode::Auto,
        }
    }

    /// In the mana window, activate a mana ability that adds one mana of any color, exiling
    /// `fuel` if it asks for a card.
    fn make_mana(&mut self, source: ObjectId, text: &str, color: ManaType, fuel: Option<ObjectId>) {
        self.assert_mana_window();
        let action = self.mana_ability(source, text);
        self.runner.act(action).expect("the mana ability is legal");
        if let Some(fuel) = fuel {
            self.exile(&[fuel]);
        }
        if matches!(
            self.runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ) {
            self.runner
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(color),
                    count: 1,
                })
                .expect("the color is legal");
        }
        self.assert_mana_window();
    }

    fn pass(&mut self) {
        self.runner
            .act(GameAction::PassPriority)
            .expect("the mana is payable");
    }

    fn refuses_to_pass(&mut self) -> EngineError {
        self.assert_mana_window();
        self.refuses(GameAction::PassPriority)
    }

    fn snapshot(&self) -> serde_json::Value {
        let mut state = serde_json::to_value(self.runner.state()).unwrap();
        // What each library's owner knew at a zone change: stamps the scenario's setup left behind,
        // which the first submitted action discards whether or not it is accepted.
        state
            .as_object_mut()
            .unwrap()
            .remove("zone_change_library_knowledge_stamps");
        state
    }

    /// `action` is refused and leaves the game exactly as it was.
    fn refuses(&mut self, action: GameAction) -> EngineError {
        let before = self.snapshot();
        let Err(error) = self.runner.act(action.clone()) else {
            panic!("{action:?} must be refused");
        };
        assert_eq!(self.snapshot(), before, "a refused action changes nothing");
        error
    }

    /// Whether P0's interaction view offers exactly `action`.
    fn view_offers(&self, action: &GameAction) -> bool {
        let mut bound = self.runner.state().clone();
        bind_interaction_authority(&mut bound, InteractionSessionId("viewer".to_string()))
            .expect("the interaction authority binds");
        let filtered = filter_state_for_viewer(&bound, P0);
        let wanted = interaction_action_id(action);
        derive_viewer_interaction(&bound, &filtered, P0)
            .opportunities
            .iter()
            .flat_map(|opportunity| match &opportunity.response {
                InteractionOpportunityResponse::ExactChoices { choices } => choices.iter(),
                InteractionOpportunityResponse::Schema { candidates, .. } => candidates.iter(),
            })
            .flat_map(|choice| &choice.surfaces)
            .any(|surface| {
                matches!(
                    surface,
                    InteractionPresentationSurface::Action { action_id: Some(id), .. }
                        if *id == wanted
                )
            })
    }

    /// CR 702.66a: in the open mana window, no graveyard card can be delved to pay.
    fn refuses_every_delve_tap(&mut self) {
        assert!(
            matches!(
                self.runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ),
            "expected the mana window, found {:?}",
            self.runner.state().waiting_for
        );
        assert!(!self.graveyard.is_empty());
        let legal = legal_actions(self.runner.state());
        assert!(legal.contains(&GameAction::PassPriority));
        assert!(self.view_offers(&GameAction::PassPriority));
        for object_id in self.graveyard.clone() {
            let tap = GameAction::TapForConvoke {
                object_id,
                mana_type: ManaType::Colorless,
            };
            assert!(!legal.contains(&tap), "{tap:?}");
            assert!(!self.view_offers(&tap), "{tap:?}");
            self.refuses(tap);
        }
    }

    /// The ability reached the stack; resolve it and check that play returned to P0.
    fn resolve(&mut self) {
        assert_eq!(
            self.runner.state().stack.len(),
            1,
            "the activation is on the stack, found {:?}",
            self.runner.state().waiting_for
        );
        self.runner.advance_until_stack_empty();
        assert!(self.runner.state().stack.is_empty());
        assert!(
            matches!(
                self.runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ),
            "P0 has priority, found {:?}",
            self.runner.state().waiting_for
        );
    }

    fn mana_left(&self) -> usize {
        self.runner.state().players[usize::from(P0.0)]
            .mana_pool
            .total()
    }

    fn source_is_tapped(&self) -> bool {
        self.runner.state().objects[&self.source].tapped
    }

    fn zones(&self, cards: &[ObjectId]) -> Vec<Zone> {
        cards
            .iter()
            .map(|id| self.runner.state().objects[id].zone)
            .collect()
    }

    fn size(&self, creature: ObjectId) -> (Option<i32>, Option<i32>) {
        let object = &self.runner.state().objects[&creature];
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside),
        )
    }

    fn tokens(&self) -> Vec<(String, PlayerId)> {
        let state = self.runner.state();
        state
            .battlefield
            .iter()
            .map(|id| &state.objects[id])
            .filter(|object| object.is_token)
            .map(|object| (object.name.clone(), object.controller))
            .collect()
    }
}

const fn colorless<const N: usize>() -> [ManaType; N] {
    [ManaType::Colorless; N]
}

/// Osgir: "{X}, {T}, Exile an artifact card with mana value X from your graveyard: Create two tokens
/// that are copies of the exiled card."
#[test]
fn osgir_exiles_only_an_artifact_of_the_announced_mana_value() {
    let mut b = board(
        OSGIR,
        &["Mind Stone", "Sol Ring", "Ornithopter"],
        &colorless::<3>(),
    );
    let [mind_stone, sol_ring, ornithopter] = b.graveyard[..] else {
        unreachable!()
    };
    b.activate();
    assert_eq!(b.x_range(), (0, 2));
    b.choose_x(2);
    assert_eq!(b.exile_prompt(), (vec![mind_stone], 1));
    assert_eq!(b.mana_left(), 1, "{{X}} was paid before the exile");

    b.refuses(GameAction::SelectCards {
        cards: vec![sol_ring],
    });
    b.exile(&[mind_stone]);
    assert!(b.source_is_tapped());
    b.resolve();

    assert_eq!(
        b.zones(&[mind_stone, sol_ring, ornithopter]),
        [Zone::Exile, Zone::Graveyard, Zone::Graveyard]
    );
    assert_eq!(b.mana_left(), 1);
    assert_eq!(
        b.tokens(),
        vec![("Mind Stone".to_string(), P0); 2],
        "both tokens copy the exiled card, and no other"
    );
}

/// An X inside the prompt's range that no card in the graveyard matches is refused (CR 601.2h), and
/// the engine doesn't list it.
#[test]
fn osgir_refuses_an_in_range_x_without_a_matching_card() {
    let mut b = board(OSGIR, &["Ornithopter", "Mind Stone"], &colorless::<2>());
    b.activate();
    assert_eq!(b.x_range(), (0, 2));

    let mut listed: Vec<u32> = legal_actions(b.runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseX { value } => Some(value),
            _ => None,
        })
        .collect();
    listed.sort_unstable();
    assert_eq!(listed, [0, 2]);

    let error = b.refuses(GameAction::ChooseX { value: 1 });
    assert!(
        matches!(&error, EngineError::InvalidAction(message)
            if message == "X=1 cannot pay the activation cost"),
        "{error:?}"
    );

    b.choose_x(2);
    let mind_stone = b.graveyard[1];
    assert_eq!(b.exile_prompt(), (vec![mind_stone], 1));
    b.exile(&[mind_stone]);
    b.resolve();
    assert_eq!(b.tokens().len(), 2);
}

/// The prompt runs from the cheapest matching card to the dearest one the mana reaches.
#[test]
fn osgir_x_range_follows_the_graveyard_and_the_mana() {
    for (graveyard, mana, expected) in [
        (&["Mind Stone"][..], &colorless::<5>()[..], (2, 2)),
        (&["Sol Ring", "Gilded Lotus"], &colorless::<3>(), (1, 3)),
        (
            &["Sol Ring", "Gilded Lotus", "Ornithopter"],
            &colorless::<3>(),
            (0, 3),
        ),
    ] {
        let mut b = board(OSGIR, graveyard, mana);
        b.activate();
        assert_eq!(b.x_range(), expected, "{graveyard:?}");
    }
}

/// CR 118.3: with every matching card dearer than the mana, the activation isn't offered and a
/// direct submission changes nothing.
#[test]
fn osgir_is_not_offered_when_no_x_is_payable() {
    let mut short = board(OSGIR, &["Mind Stone"], &colorless::<1>());
    assert!(!short.is_offered());
    let action = short.activation(CastPaymentMode::Auto);
    short.refuses(action);

    assert!(board(OSGIR, &["Mind Stone"], &colorless::<2>()).is_offered());
}

#[test]
fn osgir_x_zero_copies_a_free_artifact() {
    let mut b = board(OSGIR, &["Ornithopter", "Sol Ring"], &[]);
    let ornithopter = b.graveyard[0];
    assert!(b.is_offered());
    b.activate();
    assert_eq!(b.x_range(), (0, 0));
    b.choose_x(0);
    assert_eq!(b.exile_prompt(), (vec![ornithopter], 1));
    b.exile(&[ornithopter]);
    b.resolve();
    assert_eq!(b.zones(&[ornithopter]), [Zone::Exile]);
    assert_eq!(b.tokens(), vec![("Ornithopter".to_string(), P0); 2]);
}

/// "an artifact card ... from your graveyard": not a creature card, not another graveyard.
#[test]
fn osgir_offers_only_artifact_cards_from_his_controllers_graveyard() {
    let (mut b, opposing) = board_with(
        OSGIR,
        &["Mind Stone", "Grizzly Bears"],
        &colorless::<2>(),
        |s| s.add_real_card(P1, "Mind Stone", Zone::Graveyard, db()),
    );
    let mind_stone = b.graveyard[0];
    b.activate();
    b.choose_x(2);
    assert_eq!(b.exile_prompt(), (vec![mind_stone], 1));
    b.refuses(GameAction::SelectCards {
        cards: vec![opposing],
    });
    b.exile(&[mind_stone]);
    b.resolve();
    assert_eq!(b.zones(&[opposing]), [Zone::Graveyard]);
}

/// CR 601.2g: a manually paid activation opens its mana window before the exile prompt.
#[test]
fn osgir_manual_payment_opens_the_mana_window_before_the_exile() {
    let mut b = board(OSGIR, &["Mind Stone"], &colorless::<2>());
    let mind_stone = b.graveyard[0];
    let action = b.activation(CastPaymentMode::Manual);
    b.runner.act(action).expect("the activation is legal");
    b.choose_x(2);
    assert!(
        matches!(b.runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "expected the mana window, found {:?}",
        b.runner.state().waiting_for
    );
    assert_eq!(b.zones(&[mind_stone]), [Zone::Graveyard]);
    b.runner
        .act(GameAction::PassPriority)
        .expect("the pool pays X=2");
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.exile_prompt(), (vec![mind_stone], 1));
    b.exile(&[mind_stone]);
    b.resolve();
    assert_eq!(b.tokens().len(), 2);
}

/// Necropolis Fiend: "{X}, {T}, Exile X cards from your graveyard: Target creature gets -X/-X until
/// end of turn."
#[test]
fn necropolis_fiend_x_sets_the_mana_the_count_and_the_size() {
    let (mut b, giant) = board_with(
        FIEND,
        &["Mind Stone", "Sol Ring", "Ornithopter", "Grizzly Bears"],
        &colorless::<3>(),
        |s| s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
    );
    let cards = b.graveyard.clone();
    b.activate();
    assert_eq!(b.x_range(), (0, 3));
    b.choose_x(2);
    b.choose_target(giant);
    assert_eq!(b.mana_left(), 1, "X=2 is paid before the exile prompt");
    assert_eq!(b.exile_prompt(), (cards.clone(), 2));
    let mut bound = b.runner.state().clone();
    bind_interaction_authority(&mut bound, InteractionSessionId("viewer".to_string()))
        .expect("the interaction authority binds");
    let published: Vec<SelectionConstraint> =
        derive_viewer_interaction(&bound, &filter_state_for_viewer(&bound, P0), P0)
            .opportunities
            .into_iter()
            .filter_map(|opportunity| match opportunity.response {
                InteractionOpportunityResponse::Schema {
                    spec: InteractionResponseSpec::Select { constraint, .. },
                    ..
                } => Some(constraint),
                _ => None,
            })
            .collect();
    assert_eq!(published, [SelectionConstraint::Count { min: 2, max: 2 }]);
    let listed: Vec<usize> = legal_actions(b.runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::SelectCards { cards } => Some(cards.len()),
            _ => None,
        })
        .collect();
    assert!(
        !listed.is_empty() && listed.iter().all(|&cards| cards == 2),
        "{listed:?}"
    );
    for wrong in [&cards[..1], &cards[..3]] {
        b.refuses(GameAction::SelectCards {
            cards: wrong.to_vec(),
        });
    }
    b.exile(&cards[..2]);
    assert!(b.source_is_tapped());
    b.resolve();
    assert_eq!(
        b.zones(&cards),
        [Zone::Exile, Zone::Exile, Zone::Graveyard, Zone::Graveyard]
    );
    assert_eq!(b.size(giant), (Some(1), Some(1)));
}

/// An automatic payment taps lands and goes straight to the exile prompt.
#[test]
fn necropolis_fiend_auto_payment_taps_lands_without_a_mana_window() {
    let (mut b, (giant, swamps)) = board_with(FIEND, &["Mind Stone", "Sol Ring"], &[], |s| {
        (
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
            [(); 2].map(|()| s.add_real_card(P0, "Swamp", Zone::Battlefield, db())),
        )
    });
    let cards = b.graveyard.clone();
    b.activate();
    assert_eq!(b.x_range(), (0, 2));
    b.choose_x(2);
    b.choose_target(giant);
    assert_eq!(b.exile_prompt(), (cards.clone(), 2));
    for swamp in swamps {
        assert!(b.runner.state().objects[&swamp].tapped);
    }
    b.exile(&cards);
    b.resolve();
    assert_eq!(b.zones(&cards), [Zone::Exile; 2]);
    assert_eq!(b.size(giant), (Some(1), Some(1)));
}

/// CR 702.66a: delve pays for the spell with delve, not for that card's activated ability.
#[test]
fn necropolis_fiend_delve_does_not_pay_for_his_ability() {
    let (mut b, giant) = board_with(
        FIEND,
        &["Mind Stone", "Sol Ring", "Ornithopter"],
        &colorless::<2>(),
        |s| s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
    );
    let cards = b.graveyard.clone();
    let action = b.activation(CastPaymentMode::Manual);
    b.runner.act(action).expect("the activation is legal");
    b.choose_x(2);
    b.choose_target(giant);
    b.refuses_every_delve_tap();
    b.runner
        .act(GameAction::PassPriority)
        .expect("the pool pays X=2");
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.exile_prompt(), (cards.clone(), 2));
    b.exile(&cards[..2]);
    b.resolve();
    assert_eq!(b.size(giant), (Some(1), Some(1)));
}

/// Tasigur: "Delve" and "{2}{G/U}{G/U}: Mill two cards, then return a nonland card of an opponent's
/// choice from your graveyard to your hand."
#[test]
fn tasigur_delve_does_not_pay_for_his_ability() {
    let mut b = board(
        TASIGUR,
        &["Mind Stone", "Sol Ring"],
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Blue,
        ],
    );
    let action = b.activation(CastPaymentMode::Manual);
    b.runner.act(action).expect("the activation is legal");
    b.refuses_every_delve_tap();
    b.runner
        .act(GameAction::PassPriority)
        .expect("the pool pays {2}{G/U}{G/U}");
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.runner.state().stack.len(), 1);
    assert_eq!(b.zones(&b.graveyard), [Zone::Graveyard; 2]);
}

/// Control for the refusals above: the same delve taps are listed, offered and accepted while
/// Tasigur himself is being cast.
#[test]
fn tasigur_delve_pays_for_his_spell() {
    let (mut b, tasigur) = board_with(
        FIEND,
        &["Mind Stone", "Sol Ring"],
        &[ManaType::Black; 4],
        |s| s.add_real_card(P0, TASIGUR, Zone::Hand, db()),
    );
    let card_id = b.runner.state().objects[&tasigur].card_id;
    b.runner
        .act(GameAction::CastSpell {
            object_id: tasigur,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("cast Tasigur");
    for object_id in b.graveyard.clone() {
        let tap = GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        };
        assert!(legal_actions(b.runner.state()).contains(&tap), "{tap:?}");
        assert!(b.view_offers(&tap), "{tap:?}");
        b.runner.act(tap).expect("delve pays generic mana");
    }
    b.runner
        .act(GameAction::PassPriority)
        .expect("four mana and two delved cards pay {5}{B}");
    b.resolve();
    assert_eq!(b.zones(&b.graveyard), [Zone::Exile; 2]);
    assert_eq!(b.zones(&[tasigur]), [Zone::Battlefield]);
}

#[test]
fn necropolis_fiend_x_is_capped_by_cards_and_by_mana() {
    for (graveyard, mana, max) in [
        (
            &["Mind Stone", "Sol Ring", "Ornithopter", "Grizzly Bears"][..],
            &colorless::<2>()[..],
            2,
        ),
        (&["Mind Stone"], &colorless::<4>(), 1),
    ] {
        let mut b = board(FIEND, graveyard, mana);
        b.activate();
        assert_eq!(b.x_range(), (0, max));
        b.refuses(GameAction::ChooseX { value: max + 1 });
    }
}

/// CR 107.3a: nothing forbids X = 0. No cards are exiled, so no exile prompt appears.
#[test]
fn necropolis_fiend_x_zero_exiles_nothing() {
    let (mut b, giant) = board_with(FIEND, &[], &[], |s| {
        s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db())
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 0));
    b.choose_x(0);
    b.choose_target(giant);
    assert!(b.source_is_tapped());
    b.resolve();
    assert_eq!(b.size(giant), (Some(3), Some(3)));
}

const LUDEVIC_X2: [ManaType; 6] = [
    ManaType::Colorless,
    ManaType::Colorless,
    ManaType::Blue,
    ManaType::Blue,
    ManaType::Black,
    ManaType::Black,
];

/// Ludevic: "{X}{U}{U}{B}{B}, Exile X creature cards from your graveyard: Transform Ludevic. X can't
/// be 0."
#[test]
fn ludevic_pays_x_mana_and_exiles_x_creature_cards() {
    let mut b = board(
        LUDEVIC,
        &[
            "Grizzly Bears",
            "Hill Giant",
            "Centaur Courser",
            "Mind Stone",
        ],
        &LUDEVIC_X2,
    );
    let cards = b.graveyard.clone();
    b.activate();
    assert_eq!(b.x_range(), (1, 2));
    b.refuses(GameAction::ChooseX { value: 0 });
    b.choose_x(2);
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.exile_prompt(), (cards[..3].to_vec(), 2));
    b.exile(&cards[..2]);
    assert_eq!(
        b.zones(&cards),
        [Zone::Exile, Zone::Exile, Zone::Graveyard, Zone::Graveyard]
    );
    b.resolve();
    assert!(b.runner.state().objects[&b.source].transformed);
}

/// "X can't be 0": without a creature card to exile, no X is payable.
#[test]
fn ludevic_is_not_offered_without_a_creature_card() {
    let mut none = board(LUDEVIC, &["Mind Stone"], &LUDEVIC_X2);
    assert!(!none.is_offered());
    let action = none.activation(CastPaymentMode::Auto);
    none.refuses(action);

    assert!(board(LUDEVIC, &["Mind Stone", "Grizzly Bears"], &LUDEVIC_X2).is_offered());
}

/// Taigam: "{B}, {T}, Exile X cards from your graveyard: Target creature gets -X/-X until end of
/// turn." X is announced even though no mana reads it.
#[test]
fn taigam_announces_x_for_the_exile_alone() {
    let (mut b, giant) = board_with(
        TAIGAM,
        &["Mind Stone", "Grizzly Bears"],
        &[ManaType::Black],
        |s| s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
    );
    let cards = b.graveyard.clone();
    b.activate();
    assert_eq!(b.x_range(), (0, 2));
    b.choose_x(1);
    b.choose_target(giant);
    assert_eq!(b.mana_left(), 0, "{{B}} is paid before the exile prompt");
    assert_eq!(b.exile_prompt(), (cards.clone(), 1));
    b.exile(&cards[1..]);
    assert!(b.source_is_tapped());
    b.resolve();
    assert_eq!(b.zones(&cards), [Zone::Graveyard, Zone::Exile]);
    assert_eq!(b.size(giant), (Some(2), Some(2)));
}

/// Winter: "Exhaust — {2}{U}{B}, {T}, Exile X artifact cards from your graveyard: Each other
/// nonartifact creature gets -X/-X until end of turn."
#[test]
fn winter_exiles_x_artifact_cards_and_shrinks_the_other_nonartifact_creatures() {
    let (mut b, [own_giant, opposing_giant, thopter]) = board_with(
        WINTER,
        &["Mind Stone", "Sol Ring", "Gilded Lotus", "Grizzly Bears"],
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Black,
        ],
        |s| {
            [
                s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db()),
                s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
                s.add_real_card(P1, "Ornithopter", Zone::Battlefield, db()),
            ]
        },
    );
    let cards = b.graveyard.clone();
    b.activate();
    assert_eq!(b.x_range(), (0, 3), "three artifact cards");
    b.choose_x(2);
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.exile_prompt(), (cards[..3].to_vec(), 2));
    b.exile(&[cards[0], cards[2]]);
    assert!(b.source_is_tapped());
    b.resolve();
    assert_eq!(
        b.zones(&cards),
        [Zone::Exile, Zone::Graveyard, Zone::Exile, Zone::Graveyard]
    );
    assert_eq!(b.size(own_giant), (Some(1), Some(1)));
    assert_eq!(b.size(opposing_giant), (Some(1), Some(1)));
    assert_eq!(
        b.size(b.source),
        (Some(3), Some(2)),
        "Winter is not \"other\""
    );
    assert_eq!(b.size(thopter), (Some(0), Some(2)), "an artifact creature");
}

/// CR 107.3c + CR 601.2b: the card chosen for Nourishing Shoal's pitch cost
/// defines X, so casting it this way needs no separate numeric X prompt.
#[test]
fn nourishing_shoal_pitch_does_not_announce_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shoal = scenario.add_real_card(P0, "Nourishing Shoal", Zone::Hand, db());
    let courser = scenario.add_real_card(P0, "Centaur Courser", Zone::Hand, db());
    let mut runner = scenario.build();
    let life = runner.life(P0);
    let card_id = runner.state().objects[&shoal].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: shoal,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Nourishing Shoal");
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("choose the pitch cost");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Hand,
                },
                choices,
                ..
            } if *choices == [courser]
        ),
        "the pitch goes straight to its exile prompt, found {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![courser],
        })
        .expect("exile the green card");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    assert_eq!(runner.life(P0), life + 3);
}

const PETAL: &str = "Lotus Petal";
const TENDER: &str = "Molt Tender";
/// Molt Tender's mana ability; its other one mills.
const TENDER_MANA: &str = "Exile a card from your graveyard";
const ANY_COLOR: &str = "any color";

/// Three of the four mana Winter needs.
const WINTER_SHORT: [ManaType; 3] = [ManaType::Colorless, ManaType::Blue, ManaType::Black];
const WINTER_FULL: [ManaType; 4] = [
    ManaType::Colorless,
    ManaType::Colorless,
    ManaType::Blue,
    ManaType::Black,
];

fn permanents(s: &mut GameScenario, names: &[&str]) -> Vec<ObjectId> {
    names
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()))
        .collect()
}

/// CR 601.2g: a card a mana ability sacrifices is in the graveyard before the exile is paid, so
/// Winter can be paid with a Lotus Petal that is still on the battlefield when X is announced.
#[test]
fn winter_exiles_the_lotus_petal_that_paid_for_him() {
    let (mut b, (petal, giant)) = board_with(WINTER, &[], &WINTER_SHORT, |s| {
        (
            s.add_real_card(P0, PETAL, Zone::Battlefield, db()),
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
        )
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    assert_eq!(b.zones(&[petal]), [Zone::Graveyard]);
    assert_eq!(b.mana_left(), 0);
    assert_eq!(b.exile_prompt(), (vec![petal], 1));
    b.exile(&[petal]);
    b.resolve();
    assert_eq!(b.zones(&[petal]), [Zone::Exile]);
    assert_eq!(b.size(giant), (Some(2), Some(2)));
}

/// CR 601.2g + CR 601.2h: Molt Tender's mana takes the only artifact card, so no X above 0 can
/// be paid in full.
#[test]
fn winter_is_not_offered_the_card_molt_tender_needs() {
    let (mut b, tender) = board_with(WINTER, &[PETAL], &WINTER_SHORT, |s| {
        s.add_real_card(P0, TENDER, Zone::Battlefield, db())
    });
    let petal = b.graveyard[0];
    b.activate();
    assert_eq!(b.x_range(), (0, 0));
    b.refuses(GameAction::ChooseX { value: 1 });
    b.choose_x(0);
    b.refuses_to_pass();
    b.make_mana(tender, TENDER_MANA, ManaType::Black, Some(petal));
    b.pass();
    assert_eq!(b.zones(&[petal]), [Zone::Exile]);
    b.resolve();
}

/// With a second artifact card, Molt Tender exiles one and Winter the other.
#[test]
fn winter_and_molt_tender_share_two_artifact_cards() {
    let (mut b, tender) = board_with(WINTER, &[PETAL, "Sol Ring"], &WINTER_SHORT, |s| {
        s.add_real_card(P0, TENDER, Zone::Battlefield, db())
    });
    let [petal, sol_ring] = b.graveyard[..] else {
        unreachable!()
    };
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.make_mana(tender, TENDER_MANA, ManaType::Black, Some(petal));
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![sol_ring], 1));
    b.exile(&[sol_ring]);
    b.resolve();
}

/// Automatic payment has no reason to sacrifice the Petal when four lands pay the mana, so the
/// mana window opens and the player does it.
#[test]
fn winter_opens_the_mana_window_when_automatic_payment_leaves_nothing_to_exile() {
    let (mut b, extra) = board_with(WINTER, &[], &[], |s| {
        permanents(s, &["Island", "Swamp", "Swamp", "Swamp", PETAL])
    });
    let petal = extra[4];
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    let error = b.refuses_to_pass();
    assert!(
        matches!(&error, EngineError::ActionNotAllowed(message)
            if message == "Paying this mana leaves too few cards to exile"),
        "{error:?}"
    );
    b.make_mana(petal, ANY_COLOR, ManaType::Black, None);
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![petal], 1));
    b.exile(&[petal]);
    b.resolve();
}

/// In the mana window, passing with an unused Petal is fine when the payment itself needs it.
#[test]
fn winter_manual_payment_may_sacrifice_the_petal_by_itself() {
    let (mut b, petal) = board_with(WINTER, &[], &WINTER_SHORT, |s| {
        s.add_real_card(P0, PETAL, Zone::Battlefield, db())
    });
    b.activate_manually();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.assert_mana_window();
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![petal], 1));
    b.exile(&[petal]);
    b.resolve();
}

/// Only one Molt Tender is needed beside the Plains. A player who uses both has nothing left to
/// exile: the payment is refused and the activation can still be cancelled.
#[test]
fn winter_refuses_a_payment_that_exiled_too_many_cards() {
    let (mut b, extra) = board_with(
        WINTER,
        &[PETAL, "Sol Ring"],
        &[ManaType::Blue, ManaType::Black],
        |s| permanents(s, &[TENDER, TENDER, "Plains"]),
    );
    let cards = b.graveyard.clone();
    b.activate_manually();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.make_mana(extra[0], TENDER_MANA, ManaType::Black, Some(cards[0]));
    b.make_mana(extra[1], TENDER_MANA, ManaType::Black, Some(cards[1]));
    b.refuses_to_pass();
    b.runner
        .act(GameAction::CancelCast)
        .expect("the activation can be cancelled");
    assert!(b.runner.state().stack.is_empty());
    assert!(!b.source_is_tapped());
}

/// Taigam's mana has no X in it, and his target is chosen after X.
#[test]
fn taigam_exiles_the_petal_that_paid_for_him() {
    let (mut b, (petal, giant)) = board_with(TAIGAM, &[], &[], |s| {
        (
            s.add_real_card(P0, PETAL, Zone::Battlefield, db()),
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
        )
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.choose_target(giant);
    assert_eq!(b.exile_prompt(), (vec![petal], 1));
    b.exile(&[petal]);
    b.resolve();
    assert_eq!(b.size(giant), (Some(2), Some(2)));
}

/// Osgir reads X as a mana value: Chromatic Star ("{1}, {T}, Sacrifice this artifact: Add one mana
/// of any color.") returns the mana it costs and is then the card with mana value 1.
#[test]
fn osgir_exiles_the_chromatic_star_that_paid_for_him() {
    let (mut b, star) = board_with(OSGIR, &["Ornithopter"], &colorless::<1>(), |s| {
        s.add_real_card(P0, "Island", Zone::Library, db());
        s.add_real_card(P0, "Chromatic Star", Zone::Battlefield, db())
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.make_mana(star, ANY_COLOR, ManaType::Red, None);
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![star], 1));
    b.exile(&[star]);
    // Star's "When this artifact is put into a graveyard from the battlefield" trigger waits
    // until a player would get priority (CR 603.3).
    assert_eq!(b.runner.state().stack.len(), 2);
    b.runner.advance_until_stack_empty();
    assert_eq!(b.zones(&[star]), [Zone::Exile]);
    assert_eq!(b.tokens(), vec![("Chromatic Star".to_string(), P0); 2]);
}

/// CR 601.2g: X = 0 costs Osgir no mana, so there is no window in which the Petal (mana value 0)
/// could reach the graveyard.
#[test]
fn osgir_x_zero_opens_no_window_for_a_petal() {
    let (mut b, _petal) = board_with(OSGIR, &["Sol Ring"], &colorless::<1>(), |s| {
        s.add_real_card(P0, PETAL, Zone::Battlefield, db())
    });
    b.activate();
    assert_eq!(b.x_range(), (1, 1));
}

/// Ludevic: Blood Pet ("Sacrifice this creature: Add {B}.") joins the creature card already there.
#[test]
fn ludevic_counts_the_blood_pet_he_can_sacrifice() {
    let (mut b, pet) = board_with(LUDEVIC, &["Grizzly Bears"], &LUDEVIC_X2, |s| {
        s.add_real_card(P0, "Blood Pet", Zone::Battlefield, db())
    });
    let bears = b.graveyard[0];
    b.activate();
    assert_eq!(b.x_range(), (1, 2));
    b.choose_x(2);
    b.make_mana(pet, "Add {B}", ManaType::Black, None);
    b.pass();
    let (mut offered, count) = b.exile_prompt();
    offered.sort_unstable();
    let mut both = vec![bears, pet];
    both.sort_unstable();
    assert_eq!((offered, count), (both, 2));
    b.exile(&[bears, pet]);
    b.resolve();
    assert!(b.runner.state().objects[&b.source].transformed);
}

/// Crystal Vein has "{T}: Add {C}." and "{T}, Sacrifice this land: Add {C}{C}." Automatic payment
/// uses the first, after which the second can't be paid.
#[test]
fn necropolis_fiend_exiles_a_crystal_vein() {
    let (mut b, (vein, giant)) = board_with(FIEND, &[], &[], |s| {
        (
            s.add_real_card(P0, "Crystal Vein", Zone::Battlefield, db()),
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db()),
        )
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.choose_target(giant);
    b.make_mana(vein, "Sacrifice", ManaType::Colorless, None);
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![vein], 1));
    b.exile(&[vein]);
    b.resolve();
    assert_eq!(b.size(giant), (Some(2), Some(2)));
}

/// Dimir Signet ("{1}, {T}: Add {U}{B}.") nets one mana. With two in the pool that makes three of
/// Winter's four, so Molt Tender must exile the only artifact card; with three, it makes four.
#[test]
fn winter_counts_a_signet_as_one_mana() {
    for (mana, expected) in [
        (&[ManaType::Blue, ManaType::Black][..], (0, 0)),
        (&WINTER_SHORT, (0, 1)),
    ] {
        let (mut b, extra) = board_with(WINTER, &[PETAL], mana, |s| {
            permanents(s, &["Dimir Signet", TENDER])
        });
        b.activate();
        assert_eq!(b.x_range(), expected, "{mana:?}");
        if expected.1 == 1 {
            b.choose_x(1);
            b.make_mana(extra[0], "Add {U}{B}", ManaType::Black, None);
            b.pass();
            assert_eq!(b.exile_prompt(), (b.graveyard.clone(), 1));
        }
    }
}

/// CR 614.6: under Rest in Peace the sacrificed Petal is exiled instead, so it never pays.
#[test]
fn winter_does_not_count_a_petal_that_rest_in_peace_exiles() {
    let (mut b, _) = board_with(WINTER, &[], &WINTER_SHORT, |s| {
        permanents(s, &[PETAL, "Rest in Peace"])
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 0));
}

/// Copies of the game made by `action`, over both counters that record them.
fn copies(action: impl FnOnce()) -> u64 {
    let count = || {
        perf_counters::snapshot().state_clone_for_legality
            + perf_counters::bounded_reader_snapshot().state_clones
    };
    let before = count();
    action();
    count() - before
}

/// CR 601.2g: Krark-Clan Stoker: "{T}, Sacrifice an artifact: Add {R}{R}." Mox Sapphire
/// ("{T}: Add {U}.") or Darksteel Ingot ("{T}: Add one mana of any color.") pays for Winter's blue
/// first, and is then sacrificed and exiled.
#[test]
fn winter_exiles_an_artifact_that_was_tapped_and_then_sacrificed() {
    let mana = [ManaType::Colorless, ManaType::Colorless, ManaType::Black];
    for name in ["Mox Sapphire", "Darksteel Ingot"] {
        let (mut b, extra) = board_with(WINTER, &[], &mana, |s| {
            permanents(s, &[name, "Krark-Clan Stoker"])
        });
        let [artifact, stoker] = extra[..] else {
            unreachable!()
        };
        b.activate();
        assert_eq!(b.x_range(), (0, 1));
        b.choose_x(1);
        b.make_mana(artifact, "{T}: Add", ManaType::Blue, None);
        b.make_mana(
            stoker,
            "Sacrifice an artifact",
            ManaType::Red,
            Some(artifact),
        );
        b.pass();
        assert_eq!(b.exile_prompt(), (vec![artifact], 1));
        b.exile(&[artifact]);
        b.resolve();
        assert_eq!(b.zones(&[artifact]), [Zone::Exile]);
    }
}

/// CR 304.5 + CR 605.1: Lion's Eye Diamond ("Discard your hand, Sacrifice this artifact: Add three
/// mana of any one color. Activate only as an instant.") needs priority, which nobody has while
/// Winter is being paid for.
#[test]
fn winter_does_not_count_lions_eye_diamond() {
    for hand in [&[][..], &["Sol Ring"]] {
        let (mut b, _) = board_with(WINTER, &[], &WINTER_FULL, |s| {
            for name in hand {
                s.add_real_card(P0, name, Zone::Hand, db());
            }
            permanents(s, &["Lion's Eye Diamond"])
        });
        b.activate();
        assert_eq!(b.x_range(), (0, 0), "hand: {hand:?}");
        b.refuses(GameAction::ChooseX { value: 1 });
    }
}

/// `size` after a -`by`/-`by` effect.
fn smaller((power, toughness): (Option<i32>, Option<i32>), by: i32) -> (Option<i32>, Option<i32>) {
    (power.map(|n| n - by), toughness.map(|n| n - by))
}

/// CR 605.3b: Peat Bog ("{T}, Remove a depletion counter from this land: Add {B}{B}. If there are no
/// depletion counters on this land, sacrifice it.") and the lands like it are sacrificed as the mana
/// ability resolves, before Necropolis Fiend's exile is paid.
#[test]
fn necropolis_fiend_exiles_the_depletion_land_that_paid_for_him() {
    for (land, counter) in [
        ("Peat Bog", "depletion"),
        ("Hickory Woodlot", "depletion"),
        ("Remote Farm", "depletion"),
        ("Sandstone Needle", "depletion"),
        ("Saprazzan Skerry", "depletion"),
        ("Gemstone Mine", "mining"),
    ] {
        let depletion_board = |counters: u32| {
            let (mut b, extra) = board_with(FIEND, &[], &[], |s| permanents(s, &[land]));
            b.ready_with_counters(extra[0], counter, counters);
            (b, extra[0])
        };
        let (mut b, id) = depletion_board(1);
        let before = b.size(b.source);
        b.activate();
        assert_eq!(b.x_range(), (0, 1), "{land}");
        b.choose_x(1);
        assert_eq!(b.exile_prompt(), (vec![id], 1), "{land}");
        b.exile(&[id]);
        b.resolve();
        assert_eq!(b.zones(&[id]), [Zone::Exile], "{land}");
        assert_eq!(b.size(b.source), smaller(before, 1), "{land}");

        // With a counter left, the land stays on the battlefield.
        let (mut b, _) = depletion_board(2);
        b.activate();
        assert_eq!(b.x_range(), (0, 0), "{land} with two counters");
    }
}

/// When automatic payment taps a Swamp instead, the mana window opens for the Bog.
#[test]
fn necropolis_fiend_opens_the_mana_window_for_peat_bog() {
    let (mut b, extra) = board_with(FIEND, &[], &[], |s| permanents(s, &["Swamp", "Peat Bog"]));
    let bog = extra[1];
    b.ready_with_counters(bog, "depletion", 1);
    let before = b.size(b.source);
    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.make_mana(bog, "Add {B}{B}", ManaType::Black, None);
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![bog], 1));
    b.exile(&[bog]);
    b.resolve();
    assert_eq!(b.size(b.source), smaller(before, 1));
}

/// CR 712.6a: Treasure Cove is Treasure Map again in the graveyard, an artifact card. Squandered
/// Resources: "Sacrifice a land: Add one mana of any type the sacrificed land could produce."
#[test]
fn winter_exiles_the_treasure_map_behind_treasure_cove() {
    let mana = [
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Blue,
        ManaType::Black,
    ];
    let (mut b, extra) = board_with(WINTER, &[], &mana, |s| {
        let extra = permanents(s, &["Treasure Map", "Squandered Resources"]);
        s.with_counter(extra[0], parse_counter_type("landmark"), 2);
        extra
    });
    let [map, squandered] = extra[..] else {
        unreachable!()
    };
    let transform = b.mana_ability(map, "Scry 1");
    b.runner
        .act(transform)
        .expect("Treasure Map can be activated");
    b.runner.advance_until_stack_empty();
    assert!(b.runner.state().objects[&map].transformed);
    assert_eq!(b.runner.state().objects[&map].name, "Treasure Cove");
    assert_eq!(b.mana_left(), 3);

    b.activate_manually();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.make_mana(
        squandered,
        "Sacrifice a land",
        ManaType::Colorless,
        Some(map),
    );
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![map], 1));
    assert_eq!(b.runner.state().objects[&map].name, "Treasure Map");
    b.exile(&[map]);
    b.resolve();
    assert_eq!(b.zones(&[map]), [Zone::Exile]);
}

/// CR 113.7a: Ludevic's ability has no {T}, so nothing needs him on the battlefield. Phyrexian Altar
/// ("Sacrifice a creature: Add one mana of any color.") turns him into the sixth mana and the second
/// creature card.
#[test]
fn ludevic_exiles_himself_after_a_sacrifice() {
    let (mut b, altar) = board_with(LUDEVIC, &["Grizzly Bears"], &LUDEVIC_X2[1..], |s| {
        s.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db())
    });
    let (ludevic, bears) = (b.source, b.graveyard[0]);
    b.activate();
    assert_eq!(b.x_range(), (1, 2));
    b.choose_x(2);
    b.make_mana(altar, "Sacrifice a creature", ManaType::Red, Some(ludevic));
    b.pass();
    let (mut offered, count) = b.exile_prompt();
    offered.sort_unstable();
    let mut both = vec![ludevic, bears];
    both.sort_unstable();
    assert_eq!((offered, count), (both.clone(), 2));
    b.exile(&both);
    b.resolve();
    assert_eq!(b.zones(&[ludevic, bears]), [Zone::Exile; 2]);
    let card = &b.runner.state().objects[&ludevic];
    assert!(!card.transformed);
    assert_eq!(card.name, LUDEVIC);
}

/// Necropolis Fiend must still be untapped on the battlefield to pay {T}.
#[test]
fn necropolis_fiend_does_not_count_himself() {
    let (mut b, _) = board_with(FIEND, &[], &[ManaType::Black], |s| {
        permanents(s, &["Phyrexian Altar"])
    });
    b.activate();
    assert_eq!(b.x_range(), (0, 0));
}

/// CR 731.3: a merged creature is put into the graveyard as each of its cards.
#[test]
fn necropolis_fiend_exiles_both_cards_of_a_merged_creature() {
    let mana = [
        ManaType::Colorless,
        ManaType::Green,
        ManaType::Green,
        ManaType::Colorless,
    ];
    let (mut b, (bears, altar, gemrazer)) = board_with(FIEND, &[], &mana, |s| {
        (
            s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db()),
            s.add_real_card(P0, "Gemrazer", Zone::Hand, db()),
        )
    });
    engine::game::rehydrate_game_from_card_db(b.runner.state_mut(), db());
    b.mutate(gemrazer, bears);
    assert_eq!(b.runner.state().objects[&bears].merged_components.len(), 2);
    assert_eq!(b.mana_left(), 1);

    let before = b.size(b.source);
    b.activate();
    assert_eq!(b.x_range(), (0, 2));
    b.choose_x(2);
    b.choose_target(b.source);
    b.make_mana(altar, "Sacrifice a creature", ManaType::Black, Some(bears));
    b.pass();
    let (mut offered, count) = b.exile_prompt();
    offered.sort_unstable();
    let mut both = vec![bears, gemrazer];
    both.sort_unstable();
    assert_eq!((offered, count), (both.clone(), 2));
    b.exile(&both);
    b.resolve();
    assert_eq!(b.size(b.source), smaller(before, 2));
}

/// "The same is true for ... creature cards you own that aren't on the battlefield"
/// (Biotransference; Encroaching Mycosynth has it for nonland permanent cards): Grizzly Bears is an
/// artifact card in the graveyard too.
#[test]
fn winter_exiles_a_creature_card_that_a_static_makes_an_artifact_there() {
    let mana = [ManaType::Colorless, ManaType::Blue, ManaType::Black];
    for (enchantment, range) in [
        (Some("Biotransference"), (0, 1)),
        (Some("Encroaching Mycosynth"), (0, 1)),
        (None, (0, 0)),
    ] {
        let (mut b, extra) = board_with(WINTER, &[], &mana, |s| {
            let extra = permanents(s, &["Phyrexian Altar", "Grizzly Bears"]);
            permanents(s, enchantment.as_slice());
            extra
        });
        let (altar, bears) = (extra[0], extra[1]);
        b.activate_manually();
        assert_eq!(b.x_range(), range, "{enchantment:?}");
        if enchantment.is_none() {
            continue;
        }
        b.choose_x(1);
        b.make_mana(altar, "Sacrifice a creature", ManaType::Red, Some(bears));
        b.pass();
        assert_eq!(b.exile_prompt(), (vec![bears], 1), "{enchantment:?}");
        b.exile(&[bears]);
        b.resolve();
        assert_eq!(b.zones(&[bears]), [Zone::Exile], "{enchantment:?}");
    }
}

/// Song of the Dryads ("Enchanted permanent is a colorless Forest land.") ends for Grizzly Bears once
/// Squandered Resources ("Sacrifice a land: Add one mana of any type the sacrificed land could
/// produce.") sacrifices it, so only in the graveyard is it a creature card, and thus Biotransference's
/// artifact.
#[test]
fn winter_exiles_a_card_that_is_a_land_until_it_is_sacrificed() {
    let mana = [
        ManaType::Green,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Green,
    ];
    for (enchantment, range) in [(Some("Biotransference"), (0, 1)), (None, (0, 0))] {
        let (mut b, (extra, song)) = board_with(WINTER, &[], &mana, |s| {
            let extra = permanents(s, &["Squandered Resources", "Grizzly Bears"]);
            permanents(s, enchantment.as_slice());
            let song = s.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
            (extra, song)
        });
        let (resources, bears) = (extra[0], extra[1]);
        b.runner.cast(song).target_object(bears).resolve();
        let types = &b.runner.state().objects[&bears].card_types.core_types;
        assert_eq!(types, &[CoreType::Land]);
        assert_eq!(b.mana_left(), 3);

        b.activate_manually();
        assert_eq!(b.x_range(), range, "{enchantment:?}");
        if enchantment.is_none() {
            continue;
        }
        b.choose_x(1);
        b.make_mana(resources, "Sacrifice a land", ManaType::Green, Some(bears));
        assert_eq!(b.zones(&[bears]), [Zone::Graveyard]);
        b.pass();
        assert_eq!(b.exile_prompt(), (vec![bears], 1));
        b.exile(&[bears]);
        b.resolve();
        assert_eq!(b.zones(&[bears]), [Zone::Exile]);
    }
}

/// "As long as Grist isn't on the battlefield, it's a 1/1 Insect creature in addition to its other
/// types." Skirge Familiar ("Discard a card: Add {B}.") puts that creature card into the graveyard.
#[test]
fn ludevic_exiles_a_card_that_is_a_creature_only_off_the_battlefield() {
    for (discarded, range) in [("Grist, the Hunger Tide", (1, 2)), ("Lotus Petal", (1, 1))] {
        let (mut b, (familiar, card)) =
            board_with(LUDEVIC, &["Grizzly Bears"], &LUDEVIC_X2[..5], |s| {
                (
                    s.add_real_card(P0, "Skirge Familiar", Zone::Battlefield, db()),
                    s.add_real_card(P0, discarded, Zone::Hand, db()),
                )
            });
        b.activate();
        assert_eq!(b.x_range(), range, "{discarded}");
        if range.1 == 1 {
            continue;
        }
        b.choose_x(2);
        // The only card in hand is discarded without a prompt.
        b.make_mana(familiar, "Discard a card", ManaType::Black, None);
        assert_eq!(b.zones(&[card]), [Zone::Graveyard]);
        b.pass();
        let cards = [b.graveyard[0], card];
        let (offered, count) = b.exile_prompt();
        assert_eq!((offered.len(), count), (2, 2));
        b.exile(&cards);
        b.resolve();
        assert_eq!(b.zones(&cards), [Zone::Exile; 2]);
        assert!(b.runner.state().objects[&b.source].transformed);
    }
}

/// Mutavault ("{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's
/// still a land.") can be sacrificed to Phyrexian Altar, but is no creature card in the graveyard.
#[test]
fn ludevic_does_not_count_an_animated_land() {
    let mut mana = LUDEVIC_X2.to_vec();
    mana.push(ManaType::Colorless);
    let range = |creature: &str| {
        let (mut b, extra) = board_with(LUDEVIC, &["Grizzly Bears"], &mana, |s| {
            permanents(s, &["Phyrexian Altar", creature])
        });
        if creature == "Mutavault" {
            let animate = b.mana_ability(extra[1], "becomes a 2/2");
            b.runner.act(animate).expect("Mutavault can be animated");
            b.runner.advance_until_stack_empty();
            let types = &b.runner.state().objects[&extra[1]].card_types.core_types;
            assert!(types.contains(&CoreType::Creature));
        }
        b.activate();
        b.x_range()
    };
    // Ludevic himself is the second creature card, a real creature the third.
    assert_eq!(range("Mutavault"), (1, 2));
    assert_eq!(range("Grizzly Bears"), (1, 3));
}

/// CR 702.103b: bestowed Boon Satyr isn't a creature, but its card in the graveyard is. Liquimetal
/// Coating makes it an artifact that Krark-Clan Ironworks can sacrifice for {C}{C}.
#[test]
fn ludevic_exiles_a_card_that_was_bestowed() {
    let mut mana = LUDEVIC_X2[2..].to_vec();
    mana.extend([ManaType::Colorless; 3]);
    mana.extend([ManaType::Green; 2]);
    let (mut b, extra) = board_with(LUDEVIC, &["Grizzly Bears"], &mana, |s| {
        let mut extra = permanents(
            s,
            &[
                "Krark-Clan Ironworks",
                "Liquimetal Coating",
                "Grizzly Bears",
            ],
        );
        extra.push(s.add_real_card(P0, "Boon Satyr", Zone::Hand, db()));
        extra
    });
    let [ironworks, coating, host, satyr] = extra[..] else {
        unreachable!()
    };
    engine::game::rehydrate_game_from_card_db(b.runner.state_mut(), db());
    b.runner
        .cast(satyr)
        .casting_variant(CastingVariant::Bestow)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .resolve();
    assert_eq!(b.mana_left(), 4);
    b.runner.activate(coating, 0).target_object(satyr).resolve();
    let types = &b.runner.state().objects[&satyr].card_types.core_types;
    assert!(types.contains(&CoreType::Artifact) && !types.contains(&CoreType::Creature));

    b.activate();
    assert_eq!(b.x_range(), (1, 2));
    b.choose_x(2);
    b.make_mana(
        ironworks,
        "Sacrifice an artifact",
        ManaType::Colorless,
        Some(satyr),
    );
    b.pass();
    let cards = [b.graveyard[0], satyr];
    let (offered, count) = b.exile_prompt();
    assert_eq!((offered.len(), count), (2, 2));
    b.exile(&cards);
    b.resolve();
    assert_eq!(b.zones(&cards), [Zone::Exile; 2]);
}

/// CR 731.3: Gemrazer on top of an Eldrazi Spawn token ("Sacrifice this token: Add {C}.") has the
/// token's id and ability; the ability puts Gemrazer's card into the graveyard.
#[test]
fn taigam_exiles_a_card_merged_with_a_self_sacrificing_token() {
    let mut mana = vec![ManaType::Colorless; 2];
    mana.extend([ManaType::Green; 3]);
    let (mut b, extra) = board_with(TAIGAM, &[], &mana, |s| {
        let mut extra = permanents(s, &["Basking Broodscale", "Swamp"]);
        extra.push(s.add_real_card(P0, "Gemrazer", Zone::Hand, db()));
        extra
    });
    let [broodscale, _, gemrazer] = extra[..] else {
        unreachable!()
    };
    engine::game::rehydrate_game_from_card_db(b.runner.state_mut(), db());
    b.runner.activate(broodscale, 0).accept_optional().resolve();
    b.runner.advance_until_stack_empty();
    let state = b.runner.state();
    let spawn = *state
        .battlefield
        .iter()
        .find(|id| state.objects[id].name == "Eldrazi Spawn Token")
        .expect("Basking Broodscale made a token");
    b.mutate(gemrazer, spawn);
    assert_eq!(b.runner.state().objects[&spawn].name, "Gemrazer");
    assert_eq!(b.mana_left(), 0);

    b.activate();
    assert_eq!(b.x_range(), (0, 1));
    b.choose_x(1);
    b.choose_target(b.source);
    b.make_mana(spawn, "Sacrifice", ManaType::Colorless, None);
    b.pass();
    assert_eq!(b.exile_prompt(), (vec![gemrazer], 1));
    b.exile(&[gemrazer]);
    b.resolve();
    assert_eq!(b.zones(&[gemrazer]), [Zone::Exile]);
}

/// An ability activated from the graveyard may exile its own card, unless its cost says "other".
#[test]
fn an_ability_exiles_its_own_card_unless_the_cost_says_other() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Salvage Titan", Zone::Graveyard, db());
    let artifacts: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Sol Ring", Zone::Graveyard, db()))
        .collect();
    let mut b = Board {
        runner: scenario.build(),
        source: titan,
        graveyard: artifacts.clone(),
    };
    b.activate();
    let (offered, count) = b.exile_prompt();
    assert_eq!((offered.len(), count), (4, 3));
    assert!(offered.contains(&titan));
    let paid = [titan, artifacts[0], artifacts[1]];
    b.exile(&paid);
    b.resolve();
    assert_eq!(b.zones(&paid), [Zone::Exile; 3]);
    assert_eq!(b.zones(&artifacts[2..]), [Zone::Graveyard]);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario
        .add_creature_to_graveyard(P0, "Bone Dragon", 5, 4)
        .from_oracle_text(
            "Flying\n{3}{B}{B}, Exile seven other cards from your graveyard: Return this card from \
             your graveyard to the battlefield tapped.",
        )
        .id();
    let others: Vec<ObjectId> = (0..8)
        .map(|_| scenario.add_real_card(P0, "Sol Ring", Zone::Graveyard, db()))
        .collect();
    scenario.with_mana_pool(
        P0,
        [ManaType::Black; 5]
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut b = Board {
        runner: scenario.build(),
        source: dragon,
        graveyard: others.clone(),
    };
    b.activate();
    assert_eq!(b.exile_prompt(), (others, 7));
}

/// Listing the legal actions never searches the mana window: the copies it makes don't grow with the
/// mana sources, the cards in the graveyard or the mana that is missing.
#[test]
fn listing_winter_never_searches_the_mana_window() {
    for mana in [&WINTER_SHORT[..], &[]] {
        for (lands, cards) in [(4, 1), (24, 1), (4, 10), (24, 10)] {
            let (b, _) = board_with(WINTER, &vec!["Mind Stone"; cards], mana, |s| {
                permanents(s, &[PETAL]);
                permanents(s, &vec!["Swamp"; lands])
            });
            let copied = copies(|| {
                legal_actions(b.runner.state());
            });
            assert!(
                copied <= 2,
                "{mana:?}, {lands} lands, {cards} cards: {copied} copies"
            );
        }
    }
}

/// Announcing X copies the game a bounded number of times, whatever the board.
#[test]
fn announcing_x_makes_a_bounded_number_of_copies() {
    let announcing = |names: &[&str], lands: usize, mana: &[ManaType]| {
        let (mut b, _) = board_with(WINTER, &["Mind Stone"; 5], mana, |s| {
            permanents(s, names);
            permanents(s, &vec!["Swamp"; lands])
        });
        let copied = copies(|| b.activate());
        (copied, b.x_range())
    };
    let (few, range) = announcing(&[PETAL], 4, &WINTER_FULL);
    assert_eq!(range, (0, 6));
    assert_eq!(announcing(&[PETAL], 24, &WINTER_FULL), (few, (0, 6)));

    let many = ["Sol Ring"; 12];
    let (without, _) = announcing(&many, 4, &WINTER_FULL);
    let mut with_ironworks = vec!["Krark-Clan Ironworks"];
    with_ironworks.extend(many);
    let (with, (min, max)) = announcing(&with_ironworks, 4, &WINTER_FULL);
    assert_eq!(min, 0);
    assert!(max >= 5, "the five cards already there stay payable: {max}");
    assert!(
        with <= without + 64 + 16,
        "{with} copies against {without} without Krark-Clan Ironworks"
    );
}

/// Take back the activation at its X announcement.
fn cancel(b: &mut Board) {
    b.runner
        .act(GameAction::CancelCast)
        .expect("the activation can be cancelled");
}

/// CR 601.2b + CR 734.1: announcing X again after a cancel reuses the range already searched for, also
/// in a copy of the game.
#[test]
fn announcing_x_again_after_a_cancel_does_not_search_again() {
    let mut names = vec!["Krark-Clan Ironworks"];
    names.extend(["Sol Ring"; 12]);
    let (mut b, _) = board_with(WINTER, &["Mind Stone"; 5], &WINTER_FULL, |s| {
        permanents(s, &names)
    });
    // The first action also settles the layers of the scenario's board.
    b.activate();
    cancel(&mut b);
    b.runner = GameRunner::from_state(b.runner.state().clone());
    let first = copies(|| b.activate());
    let range = b.x_range();
    assert!(first > 20, "the board needs a search: {first} copies");
    let again = copies(|| {
        for _ in 0..10 {
            cancel(&mut b);
            b.activate();
            assert_eq!(b.x_range(), range);
        }
    });
    assert!(again <= 10, "{again} copies for ten more announcements");

    cancel(&mut b);
    b.runner = GameRunner::from_state(b.runner.state().clone());
    let copied = copies(|| b.activate());
    assert_eq!(b.x_range(), range);
    assert!(copied <= 1, "{copied} copies in a copy of the game");
}

/// Tapping a land again after untapping it adds the same mana, so a cancel in between doesn't start
/// a new search either. Hushwood Verge's "{T}: Add {W}. Activate only if you control a Forest or a
/// Plains." is restricted, but not in how often it can be activated.
#[test]
fn retapping_a_land_between_announcements_does_not_search_again() {
    retap_loop("Forest", ManaType::Green);
    retap_loop("Hushwood Verge", ManaType::White);
}

fn retap_loop(land: &str, color: ManaType) {
    let mut names = vec![land, "Forest", "Krark-Clan Ironworks"];
    names.extend(["Sol Ring"; 12]);
    let (mut b, extra) = board_with(FIEND, &["Mind Stone"; 5], &[], |s| permanents(s, &names));
    let land = extra[0];
    let tap = |b: &mut Board| {
        let (_, _, grouped) = legal_actions_full(b.runner.state());
        let action = grouped[&land]
            .iter()
            .find(|action| {
                matches!(action, GameAction::TapLandForMana { .. })
                    && format!("{action:?}").contains(&format!("{color:?}"))
            })
            .unwrap_or_else(|| panic!("the land taps for {color:?}: {:?}", grouped[&land]))
            .clone();
        b.runner.act(action).expect("the land taps for mana");
        assert_eq!(b.mana_left(), 1);
        let pool = &b.runner.state().players[usize::from(P0.0)].mana_pool;
        assert_eq!(pool.count_color(color), 1);
    };
    tap(&mut b);
    let first = copies(|| b.activate());
    let range = b.x_range();
    assert!(first > 20, "the board needs a search: {first} copies");
    let mut again = 0;
    for _ in 0..10 {
        cancel(&mut b);
        b.runner
            .act(GameAction::UntapLandForMana { object_id: land })
            .expect("the unspent mana can be taken back");
        assert_eq!(b.mana_left(), 0);
        tap(&mut b);
        again += copies(|| b.activate());
        assert_eq!(b.x_range(), range);
    }
    assert!(again <= 10, "{again} copies for ten more announcements");
}

/// A range searched for before is not offered once the board pays for another one: Ornithopter ({0}) is
/// one more artifact for Krark-Clan Ironworks ("Sacrifice an artifact: Add {C}{C}."), and Alpha Myr
/// ({2}) takes the mana Osgir would have paid X = 2 with.
#[test]
fn a_changed_board_gets_a_fresh_x_range() {
    for (source, graveyard, mana, outlet, spell, before, after) in [
        (
            WINTER,
            &[][..],
            &WINTER_FULL[..],
            "Krark-Clan Ironworks",
            "Ornithopter",
            (0, 1),
            (0, 2),
        ),
        (
            OSGIR,
            &["Sol Ring", "Mind Stone"],
            &colorless::<2>(),
            PETAL,
            "Alpha Myr",
            (1, 2),
            (1, 1),
        ),
    ] {
        let (mut b, card) = board_with(source, graveyard, mana, |s| {
            permanents(s, &[outlet]);
            s.add_real_card(P0, spell, Zone::Hand, db())
        });
        for _ in 0..2 {
            b.activate();
            assert_eq!(b.x_range(), before, "{source}");
            cancel(&mut b);
        }
        b.runner.cast(card).resolve();
        assert_eq!(b.zones(&[card]), [Zone::Battlefield]);
        b.activate();
        assert_eq!(b.x_range(), after, "{source} after {spell}");
    }
}
