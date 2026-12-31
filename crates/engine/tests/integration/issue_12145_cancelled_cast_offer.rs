//! Issues #12145 and #12154: cancelling a madness or miracle cast returns its caster to the offer
//! it was made from, to try again or decline. The game used to move on without asking, which left
//! a madness card in exile.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::CastPaymentMode::{self, Auto, Manual};
use engine::types::game_state::{ActionResult, CastOfferKind, WaitingFor};
use engine::types::game_state::{DistributionScope, DistributionUnit};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::mana::ManaCostShard::{self, Black, Blue, Red, White, X};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone::{self, Battlefield, Exile, Graveyard, Hand, Library};

use crate::support::shared_card_db;

// Verbatim Oracle text of the cards the committed fixture lacks.
const DARK_WITHERING: &str = "Destroy target nonblack creature.\nMadness {B} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const GORGON_RECLUSE: &str = "Whenever this creature blocks or becomes blocked by a nonblack creature, destroy that creature at end of combat.\nMadness {B}{B} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const FROM_UNDER_THE_FLOORBOARDS: &str = "Madness {X}{B}{B} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)\nCreate three tapped 2/2 black Zombie creature tokens and you gain 3 life. If this spell's madness cost was paid, instead create X of those tokens and you gain X life.";
const DESERTED_TEMPLE: &str = "{T}: Add {C}.\n{1}, {T}: Untap target land.";
const PUTRID_IMP: &str = "Discard a card: This creature gains flying until end of turn.\nThreshold — As long as there are seven or more cards in your graveyard, this creature gets +1/+1 and can't block.";
const LOREHOLD: &str = "Flying, haste\nEach instant and sorcery card in your hand has miracle {2}. (You may cast a card for its miracle cost when you draw it if it's the first card you drew this turn.)\nAt the beginning of each opponent's upkeep, you may discard a card. If you do, draw a card.";
const SHRAPNEL_BLAST: &str = "As an additional cost to cast this spell, sacrifice an artifact.\nShrapnel Blast deals 5 damage to any target.";

const LOOTER: &str = "Merfolk Looter";
const PRIORITY: WaitingFor = WaitingFor::Priority { player: P0 };

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    let shards = shards.to_vec();
    ManaCost::Cost { shards, generic }
}

fn add(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the committed fixture holds this card");
    scenario.add_real_card(player, name, zone, db)
}

/// P0's main phase with `permanents` and an untapped Merfolk Looter, whose draw can offer a
/// miracle card and whose discard a madness card. P0's Grizzly Bears, in zone `spare`, is the
/// other card looted. P1 has Grizzly Bears too.
fn board(spare: Zone, permanents: &[&str]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in permanents.iter().chain(&[LOOTER]) {
        add(&mut scenario, P0, name, Battlefield);
    }
    add(&mut scenario, P0, "Grizzly Bears", spare);
    add(&mut scenario, P1, "Grizzly Bears", Battlefield);
    scenario
}

fn add_dark_withering(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Dark Withering", true, DARK_WITHERING)
        .with_mana_cost(cost(4, &[Black, Black]))
        .id()
}

fn add_lorehold(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Lorehold, the Historian", 5, 5)
        .from_oracle_text_with_keywords(&["Flying", "Haste"], LOREHOLD)
        .as_legendary()
        .with_mana_cost(cost(3, &[Red, White]))
        .id()
}

/// A game in which P0 is offered a cast of `card`.
struct Game {
    runner: GameRunner,
    card: ObjectId,
    kind: CastOfferKind,
}

impl Game {
    /// P0 discards the card to `outlet`, up to the offer to cast it for `cost`.
    fn madness(scenario: GameScenario, outlet: &str, object_id: ObjectId, cost: ManaCost) -> Self {
        let kind = CastOfferKind::Madness { object_id, cost };
        let game = Self::start(scenario, outlet, object_id, kind);
        game.assert_offered();
        game
    }

    /// P0 draws the card, up to its reveal.
    fn draw(scenario: GameScenario, object_id: ObjectId, cost: ManaCost) -> Self {
        let kind = CastOfferKind::Miracle { object_id, cost };
        Self::start(scenario, LOOTER, object_id, kind)
    }

    /// P0 draws and reveals `card`, up to the offer to cast it for `cost`.
    fn miracle(scenario: GameScenario, card: ObjectId, cost: ManaCost) -> Self {
        let mut game = Self::draw(scenario, card, cost);
        game.cast(Auto).expect("reveal the card");
        game.play_on();
        game.assert_offered();
        game
    }

    fn start(scenario: GameScenario, outlet: &str, card: ObjectId, kind: CastOfferKind) -> Self {
        let runner = scenario.build();
        let mut game = Game { runner, card, kind };
        game.act(GameAction::ActivateAbility {
            source_id: game.id(P0, outlet),
            ability_index: 0,
            payment_mode: Auto,
        });
        game.play_on();
        game
    }

    fn is_madness(&self) -> bool {
        matches!(self.kind, CastOfferKind::Madness { .. })
    }

    fn id(&self, owner: PlayerId, name: &str) -> ObjectId {
        let mut objects = self.runner.state().objects.values();
        let found = objects.find(|object| object.owner == owner && object.name == name);
        found.expect("a card of this board").id
    }

    #[track_caller]
    fn act(&mut self, action: GameAction) {
        let prompt = self.runner.state().waiting_for.clone();
        if let Err(error) = self.runner.act(action.clone()) {
            panic!("{action:?} refused at {prompt:?}: {error:?}");
        }
    }

    /// Discards and passes priority until a card can be revealed or cast.
    fn play_on(&mut self) {
        for _ in 0..20 {
            let action = match &self.runner.state().waiting_for {
                WaitingFor::MiracleReveal { .. } | WaitingFor::CastOffer { .. } => return,
                WaitingFor::DiscardChoice { .. } | WaitingFor::PayCost { .. } => {
                    let cards = vec![match self.kind {
                        CastOfferKind::Madness { object_id, .. } => object_id,
                        _ => self.id(P0, "Grizzly Bears"),
                    }];
                    GameAction::SelectCards { cards }
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                prompt => panic!("no offer, but {prompt:?}"),
            };
            self.act(action);
        }
        panic!("no offer: {:?}", self.runner.state().waiting_for);
    }

    /// The action that accepts the reveal or the offer.
    fn accept(&self, payment_mode: CastPaymentMode) -> GameAction {
        let object_id = self.card;
        let card_id = self.runner.state().objects[&object_id].card_id;
        if self.is_madness() {
            GameAction::CastSpellAsMadness {
                object_id,
                card_id,
                payment_mode,
            }
        } else {
            GameAction::CastSpellAsMiracle {
                object_id,
                card_id,
                payment_mode,
            }
        }
    }

    fn cast(&mut self, payment_mode: CastPaymentMode) -> Result<ActionResult, EngineError> {
        self.runner.act(self.accept(payment_mode))
    }

    /// `None` chooses no further target.
    #[track_caller]
    fn pick(&mut self, target: Option<TargetRef>) -> Result<ActionResult, EngineError> {
        assert_eq!(self.runner.waiting_for_kind(), "TargetSelection");
        self.runner.act(GameAction::ChooseTarget { target })
    }

    /// Targets P1 and their Grizzly Bears with Violent Eruption, up to dividing its damage.
    #[track_caller]
    fn reach_division(&mut self) {
        let bears = TargetRef::Object(self.id(P1, "Grizzly Bears"));
        for target in [Some(bears), Some(TargetRef::Player(P1)), None] {
            self.pick(target).expect("two targets are legal and enough");
        }
        assert_eq!(self.runner.waiting_for_kind(), "DistributeAmong");
    }

    /// Cancels the cast, which must lead back to its offer.
    fn cancel(&mut self) {
        self.act(GameAction::CancelCast);
        self.assert_offered();
    }

    /// Declines the offer: a madness card goes to the graveyard, a miracle card stays in hand.
    fn decline(&mut self) {
        self.act(GameAction::DecideOptionalEffect { accept: false });
        self.assert_at(&PRIORITY, if self.is_madness() { Graveyard } else { Hand });
    }

    #[track_caller]
    fn assert_offered(&self) {
        let kind = self.kind.clone();
        let offer = WaitingFor::CastOffer { player: P0, kind };
        self.assert_at(&offer, if self.is_madness() { Exile } else { Hand });
    }

    #[track_caller]
    fn assert_at(&self, prompt: &WaitingFor, zone: Zone) {
        assert_eq!(self.runner.state().waiting_for, *prompt);
        assert_eq!(self.runner.state().objects[&self.card].zone, zone);
    }

    /// The mana cost of the cast in progress.
    #[track_caller]
    fn pending_cost(&self) -> ManaCost {
        let pending = self.runner.state().pending_cast.as_ref();
        pending.expect("a cast to pay for").cost.clone()
    }

    fn tapped_lands(&self) -> usize {
        let objects = self.runner.state().objects.values();
        let lands = objects.filter(|object| object.card_types.core_types.contains(&CoreType::Land));
        lands.filter(|land| land.tapped).count()
    }
}

/// Sunken Ruins needs {U/B} to make black mana, and neither land can give it that.
#[test]
fn dark_withering_returns_to_its_offer_after_cancel() {
    let mut scenario = board(Library, &["Sunken Ruins"]);
    scenario.add_land_from_oracle(P0, "Deserted Temple", DESERTED_TEMPLE);
    let card = add_dark_withering(&mut scenario);
    let mut game = Game::madness(scenario, LOOTER, card, cost(0, &[Black]));
    let bears = TargetRef::Object(game.id(P1, "Grizzly Bears"));

    game.cast(Auto).expect("targets come before payment");
    let refused = game.pick(Some(bears)).expect_err("{B} can't be paid");
    assert!(matches!(refused, EngineError::ActionNotAllowed(_)));
    game.cancel();
    assert!(game.runner.state().stack.is_empty());
    game.decline();
}

/// Automatic payment is refused with the offer still open. Manual payment opens a window that only
/// Cancel can leave.
#[test]
fn gorgon_recluse_returns_to_its_offer_from_the_payment_window() {
    for payment_mode in [Auto, Manual] {
        let mut scenario = board(Library, &["Sunken Ruins"; 2]);
        let card = scenario
            .add_creature_to_hand_from_oracle(P0, "Gorgon Recluse", 2, 4, GORGON_RECLUSE)
            .with_mana_cost(cost(3, &[Black, Black]))
            .id();
        let mut game = Game::madness(scenario, LOOTER, card, cost(0, &[Black, Black]));

        let announced = game.cast(payment_mode);
        assert_eq!(announced.is_ok(), payment_mode == Manual, "{announced:?}");
        if payment_mode == Manual {
            assert_eq!(game.runner.waiting_for_kind(), "ManaPayment");
            game.cancel();
        }
        game.assert_offered();
        game.decline();
    }
}

#[test]
fn a_cancelled_madness_cast_can_be_cast_again() {
    for tap_before_cancel in [false, true] {
        let mut scenario = board(Library, &["Swamp"]);
        let card = add_dark_withering(&mut scenario);
        let mut game = Game::madness(scenario, LOOTER, card, cost(0, &[Black]));
        let bears = game.id(P1, "Grizzly Bears");

        game.cast(Manual).expect("announce Dark Withering");
        game.pick(Some(TargetRef::Object(bears))).expect("a target");
        assert_eq!(game.runner.waiting_for_kind(), "ManaPayment");
        if tap_before_cancel {
            let (_, _, by_source) = legal_actions_full(game.runner.state());
            let mut actions = by_source[&game.id(P0, "Swamp")].iter();
            let tap = actions.find(|action| matches!(action, GameAction::TapLandForMana { .. }));
            game.act(tap.expect("the Swamp makes {B}").clone());
        }
        game.cancel();
        let floating = usize::from(tap_before_cancel);
        assert_eq!(game.tapped_lands(), floating);
        assert_eq!(game.runner.state().players[0].mana_pool.total(), floating);

        let again = game.accept(Auto);
        assert!(legal_actions(game.runner.state()).contains(&again));
        game.act(again);
        game.pick(Some(TargetRef::Object(bears)))
            .expect("{B} is paid");
        game.runner.advance_until_stack_empty();
        game.assert_at(&PRIORITY, Graveyard);
        assert_eq!(game.runner.state().objects[&bears].zone, Graveyard);
    }
}

/// Baral makes the cast cost {U}, but the offer is for the miracle cost {1}{U}.
#[test]
fn a_cancelled_miracle_offers_its_own_cost_again() {
    for cast_again in [true, false] {
        let mut scenario = board(Hand, &["Baral, Chief of Compliance", "Island"]);
        let card = add(&mut scenario, P0, "Temporal Mastery", Library);
        let mut game = Game::miracle(scenario, card, cost(1, &[Blue]));

        game.cast(Manual).expect("announce Temporal Mastery");
        assert_eq!(game.runner.waiting_for_kind(), "ManaPayment");
        assert_eq!(game.pending_cost(), cost(0, &[Blue]));
        game.cancel();
        if cast_again {
            game.cast(Auto).expect("{U} is paid");
            game.runner.advance_until_stack_empty();
            game.assert_at(&PRIORITY, Exile);
            assert_eq!(game.runner.state().extra_turns.len(), 1);
            assert_eq!(game.tapped_lands(), 1);
        } else {
            game.decline();
            assert!(game.runner.state().pending_miracle_offers.is_empty());
        }
    }
}

#[test]
fn a_cancelled_x_madness_offers_x_again() {
    let mut scenario = board(Library, &["Swamp"; 3]);
    let name = "From Under the Floorboards";
    let card = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, FROM_UNDER_THE_FLOORBOARDS)
        .with_mana_cost(cost(3, &[Black, Black]))
        .id();
    let mut game = Game::madness(scenario, LOOTER, card, cost(0, &[X, Black, Black]));

    game.cast(Manual).expect("announce the first cast");
    game.act(GameAction::ChooseX { value: 1 });
    assert_eq!(game.runner.waiting_for_kind(), "ManaPayment");
    game.cancel();
    game.cast(Auto).expect("announce the second cast");
    game.act(GameAction::ChooseX { value: 0 });
    game.runner.advance_until_stack_empty();
    game.assert_at(&PRIORITY, Graveyard);
    assert_eq!(game.tapped_lands(), 2, "X is 0 this time");
}

/// P1's creatures are the only legal targets, so the cast can't go on when P1 leaves.
#[test]
fn a_departure_that_removes_every_target_reopens_the_offer() {
    for leaver in [P0, P1] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        add(&mut scenario, P0, "Swamp", Battlefield);
        add(&mut scenario, P1, "Grizzly Bears", Battlefield);
        add(&mut scenario, P1, "Runeclaw Bear", Battlefield);
        scenario
            .add_creature_from_oracle(P0, "Putrid Imp", 1, 1, PUTRID_IMP)
            .with_mana_cost(cost(0, &[Black]));
        let card = add_dark_withering(&mut scenario);
        let mut game = Game::madness(scenario, "Putrid Imp", card, cost(0, &[Black]));

        game.cast(Auto).expect("announce Dark Withering");
        assert_eq!(game.runner.waiting_for_kind(), "TargetSelection");
        game.act(GameAction::Concede { player_id: leaver });
        let state = game.runner.state();
        assert!(state.players[usize::from(leaver.0)].is_eliminated);
        assert!(state.game_end.is_none());
        if leaver == P0 {
            let prompt = &state.waiting_for;
            assert!(matches!(prompt, WaitingFor::Priority { player } if *player != P0));
            continue;
        }
        game.assert_offered();
        game.decline();
        // The game goes on with the Imp's ability.
        assert_eq!(game.runner.state().stack.len(), 1);
        game.runner.advance_until_stack_empty();
        assert!(game.runner.state().stack.is_empty());
    }
}

/// CR 601.2d: with no targets there is nothing to divide, so the cast ends without a prompt to
/// cancel at. `a_cancel_while_dividing_damage_reopens_the_offer` covers a cancel at the division.
#[test]
fn a_madness_cast_with_no_targets_is_paid_once_without_a_division() {
    let mut scenario = board(Library, &["Mountain"; 6]);
    let card = add(&mut scenario, P0, "Violent Eruption", Hand);
    let mut game = Game::madness(scenario, LOOTER, card, cost(1, &[Red, Red]));

    game.cast(Auto).expect("announce Violent Eruption");
    game.pick(None).expect("any number of targets can be none");
    assert_eq!(game.runner.state().objects[&card].zone, Zone::Stack);
    game.runner.advance_until_stack_empty();
    game.assert_at(&PRIORITY, Graveyard);
    assert_eq!(game.tapped_lands(), 3, "paid once");
}

/// With targets, the damage is divided before the spell is paid for (CR 601.2d).
#[test]
fn a_cancel_while_dividing_damage_reopens_the_offer() {
    let mut scenario = board(Library, &["Mountain"; 3]);
    let card = add(&mut scenario, P0, "Violent Eruption", Hand);
    let mut game = Game::madness(scenario, LOOTER, card, cost(1, &[Red, Red]));
    let bears = game.id(P1, "Grizzly Bears");
    let targets = vec![TargetRef::Object(bears), TargetRef::Player(P1)];
    let division = WaitingFor::DistributeAmong {
        player: P0,
        total: 4,
        targets: targets.clone(),
        unit: DistributionUnit::Damage,
        scope: DistributionScope::AnnouncedTargets,
    };

    for cancelled in [true, false] {
        game.cast(Auto).expect("announce Violent Eruption");
        for target in &targets {
            game.pick(Some(target.clone())).expect("a legal target");
        }
        game.pick(None).expect("two targets are enough");
        assert_eq!(game.runner.state().waiting_for, division);
        assert_eq!(game.tapped_lands(), 0);
        if cancelled {
            game.cancel();
        }
    }

    let distribution = targets.into_iter().map(|target| (target, 2)).collect();
    game.act(GameAction::DistributeAmong { distribution });
    game.runner.advance_until_stack_empty();
    game.assert_at(&PRIORITY, Graveyard);
    assert_eq!(game.runner.state().objects[&bears].zone, Graveyard);
    assert_eq!(game.runner.life(P1), 18);
    assert_eq!(game.tapped_lands(), 3, "paid once");
}

/// With Lorehold gone the card has no miracle left to read a cost from. A normal cast after the
/// offer was declined has no offer to return to.
#[test]
fn a_granted_miracle_keeps_its_cost_after_lorehold_leaves() {
    let lands = ["Mountain", "Mountain", "Mountain", "Mountain", "Island"];
    let mut scenario = board(Hand, &lands);
    let lorehold = add_lorehold(&mut scenario);
    let unsummon = add(&mut scenario, P0, "Unsummon", Hand);
    let card = add(&mut scenario, P0, "Violent Eruption", Library);
    let mut game = Game::draw(scenario, card, cost(2, &[]));
    game.cast(Auto).expect("reveal Violent Eruption");
    game.runner.cast(unsummon).target_object(lorehold).commit();
    game.play_on();
    assert_eq!(game.runner.state().objects[&lorehold].zone, Hand);
    game.assert_offered();

    game.cast(Auto).expect("announce the miracle cast");
    game.reach_division();
    assert_eq!(game.pending_cost(), cost(2, &[]));
    // CR 601.2d comes before CR 601.2g: the damage is divided before any land is tapped for mana.
    assert_eq!(game.tapped_lands(), 1, "the Island paid for Unsummon");
    game.cancel();
    assert_eq!(game.tapped_lands(), 1);
    game.decline();

    game.act(GameAction::CastSpell {
        object_id: card,
        card_id: game.runner.state().objects[&card].card_id,
        targets: vec![],
        payment_mode: Auto,
    });
    game.reach_division();
    assert_eq!(game.pending_cost(), cost(1, &[Red, Red, Red]));
    assert_eq!(game.tapped_lands(), 1, "divided before payment again");
    game.act(GameAction::CancelCast);
    game.assert_at(&PRIORITY, Hand);
    assert_eq!(game.tapped_lands(), 1);
}

/// Lorehold gives Shrapnel Blast miracle {2}, but without an artifact to sacrifice the engine
/// itself ends the cast once the target is chosen.
fn shrapnel_blast_without_an_artifact(permanents: &[&str]) {
    let mut scenario = board(Hand, permanents);
    add_lorehold(&mut scenario);
    let card = scenario
        .add_spell_to_library_top(P0, "Shrapnel Blast", true)
        .from_oracle_text(SHRAPNEL_BLAST)
        .with_mana_cost(cost(1, &[Red]))
        .id();
    let mut game = Game::miracle(scenario, card, cost(2, &[]));

    game.cast(Auto).expect("announce Shrapnel Blast");
    game.pick(Some(TargetRef::Player(P1))).expect("not refused");
    game.assert_offered();
    assert_eq!(game.tapped_lands(), 0);
    game.decline();
}

#[test]
fn an_unpayable_required_cost_returns_to_the_miracle_offer() {
    shrapnel_blast_without_an_artifact(&["Mountain", "Mountain"]);
}

/// Wort's conspire is a second additional cost, which makes the cast end in another place.
#[test]
fn an_unpayable_required_cost_with_conspire_returns_to_the_miracle_offer() {
    shrapnel_blast_without_an_artifact(&["Mountain", "Mountain", "Wort, the Raidmother"]);
}
