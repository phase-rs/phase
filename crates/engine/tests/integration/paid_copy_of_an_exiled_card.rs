//! "Exile … card from your graveyard and copy it. You may cast the copy." (Kaervek, the Punisher;
//! Demilich; Founding the Third Path; Jacob Frye; Wizard's Spellbook; Blue Mage's Cane.) The copy
//! is created in exile and cast for its costs while the ability resolves (CR 707.12, CR 608.2g).
//! The exiled card itself stays in exile and is never offered.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{CastChoice, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::ops::RangeInclusive;

use crate::support::shared_card_db;

/// What P0 does with "You may cast the copy."
#[derive(Clone, Copy, PartialEq)]
enum Offer {
    Cast,
    Decline,
    CancelAtPayment,
}

/// P0's answers to the prompts of one resolution.
struct Answers {
    /// The card to exile, or none for "up to one".
    exile: Option<ObjectId>,
    offer: Offer,
    spell_target: Option<TargetRef>,
    x: u32,
    sacrifice: Vec<ObjectId>,
}

impl Answers {
    fn new(exile: Option<ObjectId>, offer: Offer) -> Self {
        Answers {
            exile,
            offer,
            spell_target: None,
            x: 0,
            sacrifice: Vec::new(),
        }
    }

    fn targeting(mut self, target: TargetRef) -> Self {
        self.spell_target = Some(target);
        self
    }
}

/// The prompts that came up, and the events.
#[derive(Default)]
struct Seen {
    /// The objects the paid-cast offers named.
    offered: Vec<ObjectId>,
    yes_or_no_prompts: usize,
    exile_prompts: usize,
    x_prompts: usize,
    cancelled: bool,
    events: Vec<GameEvent>,
}

impl Seen {
    fn act(&mut self, runner: &mut GameRunner, action: GameAction) {
        let waiting = runner.state().waiting_for.clone();
        let done = runner.act(action.clone());
        let done = done.unwrap_or_else(|error| panic!("{action:?} at {waiting:?}: {error:?}"));
        self.events.extend(done.events);
    }

    /// Answers the current prompt, or passes priority.
    fn step(&mut self, runner: &mut GameRunner, answers: &Answers) {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                let target = answers.exile.map(TargetRef::Object);
                let legal = &target_slots[0].legal_targets;
                match &target {
                    Some(card) => assert!(legal.contains(card), "{card:?} in {legal:?}"),
                    None => assert!(!legal.is_empty(), "a card could have been chosen"),
                }
                self.exile_prompts += 1;
                GameAction::ChooseTarget { target }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                self.yes_or_no_prompts += 1;
                GameAction::DecideOptionalEffect {
                    accept: answers.offer != Offer::Decline,
                }
            }
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
            } => {
                self.offered.push(*hit_card);
                GameAction::GraveyardPaidCastChoice {
                    choice: match answers.offer {
                        Offer::Cast | Offer::CancelAtPayment => CastChoice::Cast,
                        Offer::Decline => CastChoice::Decline,
                    },
                }
            }
            WaitingFor::ChooseXValue { .. } => {
                self.x_prompts += 1;
                GameAction::ChooseX { value: answers.x }
            }
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: answers.spell_target.clone(),
            },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: answers.sacrifice.clone(),
            },
            WaitingFor::ManaPayment { .. } if answers.offer == Offer::CancelAtPayment => {
                self.cancelled = true;
                GameAction::CancelCast
            }
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        self.act(runner, action);
    }

    /// Goes on until `stop`, or until the stack is empty and a player has priority.
    fn run(
        &mut self,
        runner: &mut GameRunner,
        answers: &Answers,
        stop: impl Fn(&GameState) -> bool,
    ) {
        for _ in 0..80 {
            let state = runner.state();
            let settled =
                matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty();
            if settled || stop(state) {
                return;
            }
            self.step(runner, answers);
        }
        panic!("stuck at {:?}", runner.state().waiting_for);
    }
}

fn settle(runner: &mut GameRunner, answers: &Answers) -> Seen {
    let mut seen = Seen::default();
    seen.run(runner, answers, |_| false);
    seen
}

fn at_offer(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::CastOffer { .. })
}

fn at_payment(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::ManaPayment { .. })
}

fn at_target(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::TargetSelection { .. })
}

/// CR 601.2a + CR 601.2i: the copy is on the stack from its announcement on, so this also waits
/// for the priority that follows the completed cast.
fn copy_was_cast(state: &GameState) -> bool {
    let is_copy = |id| state.objects.get(id).is_some_and(|object| object.is_copy);
    matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.stack.iter().any(|entry| is_copy(&entry.id))
}

/// Every copy of a card or spell that is not a permanent.
fn copies(runner: &GameRunner) -> Vec<(ObjectId, Zone)> {
    let objects = runner.state().objects.values();
    objects
        .filter(|object| object.is_copy && object.zone != Zone::Battlefield)
        .map(|object| (object.id, object.zone))
        .collect()
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for kind in mana {
        let unit = ManaUnit::new(*kind, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(player, unit);
    }
}

fn mana_left(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn hand(runner: &GameRunner, player: usize) -> usize {
    runner.state().players[player].hand.len()
}

/// The player with priority casts `spell`.
fn cast(runner: &mut GameRunner, spell: ObjectId, target: TargetRef) {
    let card_id = runner.state().objects[&spell].card_id;
    let spell_cast = GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    runner.act(spell_cast).expect("cast the spell");
    if at_target(runner.state()) {
        let target = Some(target);
        let chosen = runner.act(GameAction::ChooseTarget { target });
        chosen.expect("target");
    }
}

/// P0 has priority with an empty stack and enough mana for `card`, which is in exile and can't be
/// cast.
fn assert_stays_exiled(runner: &GameRunner, card: ObjectId, mana: &[ManaType]) {
    let state = runner.state();
    let turn = (&state.waiting_for, state.stack.len());
    assert_eq!(turn, (&WaitingFor::Priority { player: P0 }, 0));
    assert!(matches!(
        state.phase,
        Phase::PreCombatMain | Phase::PostCombatMain
    ));
    let object = &state.objects[&card];
    assert_eq!(object.zone, Zone::Exile, "{} stays in exile", object.name);
    assert_eq!(object.casting_permissions, [], "{}", object.name);

    let mut with_mana = GameRunner::from_state(state.clone());
    add_mana(&mut with_mana, P0, mana);
    let casts_it = |action: &GameAction| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card);
    assert!(!legal_actions(with_mana.state()).iter().any(casts_it));
    let cast = with_mana.act(GameAction::CastSpell {
        object_id: card,
        card_id: object.card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(cast.is_err(), "{} can't be cast", object.name);
}

/// The one object offered is a copy, and not `card`.
fn assert_offers_a_copy_of(runner: &GameRunner, card: ObjectId) -> ObjectId {
    let WaitingFor::CastOffer {
        player: P0,
        kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
    } = runner.state().waiting_for
    else {
        panic!("expected the offer: {:?}", runner.state().waiting_for);
    };
    let objects = &runner.state().objects;
    let copy = &objects[&hit_card];
    assert_ne!(hit_card, card);
    assert!(copy.is_copy);
    assert_eq!(
        (copy.zone, &copy.name),
        (Zone::Exile, &objects[&card].name),
        "the copy is in exile"
    );
    hit_card
}

const BLACK: ManaType = ManaType::Black;
const BLUE: ManaType = ManaType::Blue;

struct Board {
    runner: GameRunner,
    kaervek: ObjectId,
    card: ObjectId,
    /// P1's Grizzly Bears, if the board has one.
    bears: Option<ObjectId>,
    /// P1's answer in hand, if the board has one.
    response: Option<ObjectId>,
}

struct Setup<'a> {
    card: &'a str,
    black_mana: usize,
    bears: bool,
    response: Option<(&'a str, usize)>,
    active: PlayerId,
}

const PLAIN: Setup<'static> = Setup {
    card: "Vampire Nighthawk",
    black_mana: 3,
    bears: false,
    response: None,
    active: P0,
};

/// P0 controls Kaervek, has `card` in the graveyard, and has just cast Lightning Bolt at P1: a
/// crime, so Kaervek's ability triggers.
fn crime(setup: Setup) -> Board {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Swamp", Zone::Library, db);
        }
    }
    let kaervek = scenario.add_real_card(P0, "Kaervek, the Punisher", Zone::Battlefield, db);
    let card = scenario.add_real_card(P0, setup.card, Zone::Graveyard, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let bears = setup
        .bears
        .then(|| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let response = setup
        .response
        .map(|(name, _)| scenario.add_real_card(P1, name, Zone::Hand, db));
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().active_player = setup.active;
    add_mana(&mut runner, P0, &[ManaType::Red]);
    add_mana(&mut runner, P0, &vec![BLACK; setup.black_mana]);
    if let Some((_, mana)) = setup.response {
        add_mana(&mut runner, P1, &vec![BLACK; mana]);
    }
    cast(&mut runner, bolt, TargetRef::Player(P1));
    Board {
        runner,
        kaervek,
        card,
        bears,
        response,
    }
}

/// CR 707.12 + CR 608.2g: the copy of Vampire Nighthawk ({1}{B}{B}) is cast from exile for its
/// mana cost while the ability resolves, above Lightning Bolt, and becomes a token.
#[test]
fn kaervek_casts_the_copy_of_a_creature_card() {
    let Board {
        mut runner, card, ..
    } = crime(PLAIN);
    let answers = Answers::new(Some(card), Offer::Cast);
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, at_offer);
    assert_eq!(seen.yes_or_no_prompts, 0, "the offer is the only question");
    let copy = assert_offers_a_copy_of(&runner, card);
    assert_eq!((runner.life(P0), mana_left(&runner)), (20, 3));

    seen.run(&mut runner, &answers, copy_was_cast);
    let stack: Vec<_> = runner.state().stack.iter().map(|entry| entry.id).collect();
    assert_eq!((stack.len(), stack.last()), (2, Some(&copy)));
    assert_eq!((runner.life(P0), mana_left(&runner)), (18, 0));
    let from_exile = |event: &GameEvent| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == copy);
    assert!(seen.events.iter().any(from_exile));
    assert_eq!(
        runner.state().objects[&copy].cast_from_zone,
        Some(Zone::Exile)
    );

    seen.run(&mut runner, &answers, |_| false);
    assert_nighthawk_token_and_card(&runner, card);
}

/// The end of a game in which P0 cast the copy of Vampire Nighthawk.
fn assert_nighthawk_token_and_card(runner: &GameRunner, card: ObjectId) {
    let state = runner.state();
    let tokens = state.battlefield.iter().filter(|id| {
        let object = &state.objects[id];
        object.name == "Vampire Nighthawk" && object.is_token
    });
    assert_eq!(tokens.count(), 1, "one Nighthawk token");
    assert_eq!((runner.life(P0), runner.life(P1)), (18, 17));
    assert_eq!(copies(runner), []);
    assert_stays_exiled(runner, card, &[BLACK; 3]);
}

/// CR 704.5e: an uncast copy ceases to exist. Nothing is paid, and the card stays exiled.
#[test]
fn a_declined_copy_ceases_to_exist() {
    let Board {
        mut runner, card, ..
    } = crime(PLAIN);
    let answers = Answers::new(Some(card), Offer::Decline);
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, at_offer);
    assert_offers_a_copy_of(&runner, card);
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 17));
    assert_eq!(mana_left(&runner), 3);
    assert_eq!(copies(&runner), []);
    assert_stays_exiled(&runner, card, &[]);
}

/// CR 608.2b: P1's Cremate ("Exile target card from a graveyard. Draw a card.") exiles the card
/// in response. It is another object in exile, so the ability has no legal target.
#[test]
fn a_card_that_left_the_graveyard_is_not_copied() {
    let Board {
        mut runner,
        card,
        response,
        ..
    } = crime(Setup {
        response: Some(("Cremate", 1)),
        ..PLAIN
    });
    let answers = Answers::new(Some(card), Offer::Cast);
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, p1_has_priority);
    let state = runner.state();
    let trigger = state.stack.last().and_then(|entry| entry.ability());
    let targets = &trigger.expect("Kaervek's ability").targets;
    assert_eq!(*targets, [TargetRef::Object(card)]);
    cast(&mut runner, response.unwrap(), TargetRef::Object(card));
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!((seen.offered.len(), seen.yes_or_no_prompts), (0, 0));
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 17));
    assert_eq!(copies(&runner), []);
    assert_stays_exiled(&runner, card, &[]);
}

fn p1_has_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player: P1 })
}

/// "If you do" is the cast (CR 601.2i). Without the mana, or after taking the cast back, P0 loses
/// no life.
#[test]
fn a_cast_that_is_not_completed_costs_no_life() {
    for black_mana in [0, 3] {
        let Board {
            mut runner, card, ..
        } = crime(Setup {
            black_mana,
            ..PLAIN
        });
        let seen = settle(
            &mut runner,
            &Answers::new(Some(card), Offer::CancelAtPayment),
        );
        assert!(seen.cancelled, "the payment was asked for");
        assert_eq!(seen.offered.len(), 1);
        assert_eq!((runner.life(P0), runner.life(P1)), (20, 17));
        assert_eq!(mana_left(&runner), black_mana);
        assert_eq!(copies(&runner), []);
        assert_stays_exiled(&runner, card, &[BLACK; 3]);
    }
}

/// Bone Splinters ({B}): "As an additional cost to cast this spell, sacrifice a creature."
#[test]
fn a_mandatory_additional_cost_is_paid_for_the_copy() {
    let board = |response| {
        crime(Setup {
            card: "Bone Splinters",
            black_mana: 1,
            bears: true,
            response,
            ..PLAIN
        })
    };
    // P0 sacrifices Kaervek, the only creature P0 controls. The ability still resolves.
    let Board {
        mut runner,
        kaervek,
        card,
        bears,
        ..
    } = board(None);
    let bears = bears.unwrap();
    let mut answers = Answers::new(Some(card), Offer::Cast).targeting(TargetRef::Object(bears));
    answers.sacrifice = vec![kaervek];
    let seen = settle(&mut runner, &answers);
    assert_eq!(seen.offered.len(), 1);
    for id in [kaervek, bears] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!((runner.life(P0), mana_left(&runner)), (18, 0));
    assert_stays_exiled(&runner, card, &[BLACK]);

    // P1's Murder destroys Kaervek in response: P0 has nothing to sacrifice.
    let Board {
        mut runner,
        kaervek,
        card,
        bears,
        response,
    } = board(Some(("Murder", 3)));
    let bears = bears.unwrap();
    let answers = Answers::new(Some(card), Offer::Cast).targeting(TargetRef::Object(bears));
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, p1_has_priority);
    cast(&mut runner, response.unwrap(), TargetRef::Object(kaervek));
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!(runner.state().objects[&kaervek].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!((runner.life(P0), mana_left(&runner)), (20, 1));
    assert_eq!(copies(&runner), []);
    assert_stays_exiled(&runner, card, &[]);
}

/// "Because you're paying the spell's costs, if the spell has {X} in its mana cost, you may choose
/// its value as normal." Exsanguinate ({X}{B}{B}): "Each opponent loses X life. You gain life
/// equal to the life lost this way."
#[test]
fn x_is_chosen_for_the_copy() {
    let Board {
        mut runner, card, ..
    } = crime(Setup {
        card: "Exsanguinate",
        black_mana: 4,
        ..PLAIN
    });
    let mut answers = Answers::new(Some(card), Offer::Cast);
    answers.x = 2;
    let seen = settle(&mut runner, &answers);
    assert_eq!(seen.x_prompts, 1);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 15));
    assert_eq!(mana_left(&runner), 0);
    assert_stays_exiled(&runner, card, &[BLACK; 4]);
}

/// CR 601.2c: the copy's target is chosen during the cast. P0 loses 2 life once it is cast.
#[test]
fn life_is_lost_after_a_targeted_copy_is_cast() {
    let Board {
        mut runner,
        card,
        bears,
        ..
    } = crime(Setup {
        card: "Murder",
        bears: true,
        ..PLAIN
    });
    let bears = bears.unwrap();
    let answers = Answers::new(Some(card), Offer::Cast).targeting(TargetRef::Object(bears));
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, at_target);
    assert!(at_target(runner.state()));
    assert_eq!(runner.life(P0), 20);
    seen.run(&mut runner, &answers, |state| {
        copy_was_cast(state) && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert!(copy_was_cast(runner.state()));
    assert_eq!(runner.life(P0), 18);
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_stays_exiled(&runner, card, &[BLACK; 3]);
}

/// Doom Blade: "Destroy target nonblack creature." Kaervek is the only creature, so the copy can't
/// be cast.
#[test]
fn a_copy_without_a_legal_target_is_not_cast() {
    let Board {
        mut runner, card, ..
    } = crime(Setup {
        card: "Doom Blade",
        ..PLAIN
    });
    let seen = settle(&mut runner, &Answers::new(Some(card), Offer::Cast));
    assert_eq!((seen.exile_prompts, seen.offered.len()), (1, 0));
    assert_eq!((runner.life(P0), mana_left(&runner)), (20, 3));
    assert_eq!(copies(&runner), []);
    assert_stays_exiled(&runner, card, &[]);
}

/// "If you exile a card as the triggered ability resolves, that card will remain exiled whether
/// you cast the copy or not." (Demilich) The card is a sorcery, Sign in Blood ({B}{B}): "Target
/// player draws two cards and loses 2 life." Its copy targets P1, which is another crime; the
/// graveyard then holds no black card.
#[test]
fn the_exiled_card_stays_in_exile_and_is_never_castable() {
    for (offer, black_mana) in [
        (Offer::Cast, 2),
        (Offer::Decline, 2),
        (Offer::CancelAtPayment, 0),
    ] {
        let Board {
            mut runner, card, ..
        } = crime(Setup {
            card: "Sign in Blood",
            black_mana,
            ..PLAIN
        });
        let hand_before = hand(&runner, 1);
        let answers = Answers::new(Some(card), offer).targeting(TargetRef::Player(P1));
        let seen = settle(&mut runner, &answers);
        assert_eq!(seen.exile_prompts, 1);
        assert_stays_exiled(&runner, card, &[BLACK; 2]);

        assert_eq!((seen.offered.len(), seen.yes_or_no_prompts), (1, 0));
        assert_ne!(seen.offered[0], card, "the copy is offered");
        assert_eq!(seen.cancelled, offer == Offer::CancelAtPayment);
        let (drawn, life) = match offer {
            Offer::Cast => (2, (18, 15)),
            Offer::Decline | Offer::CancelAtPayment => (0, (20, 17)),
        };
        assert_eq!(hand(&runner, 1) - hand_before, drawn);
        assert_eq!((runner.life(P0), runner.life(P1)), life);
        assert_eq!(copies(&runner), []);
    }
}

/// The same with an instant, Murder, in P1's main phase.
#[test]
fn the_exiled_instant_is_not_castable_in_the_opponents_turn() {
    let Board {
        mut runner,
        card,
        bears,
        ..
    } = crime(Setup {
        card: "Murder",
        bears: true,
        active: P1,
        ..PLAIN
    });
    let bears = bears.unwrap();
    let answers = Answers::new(Some(card), Offer::Cast).targeting(TargetRef::Object(bears));
    let seen = settle(&mut runner, &answers);
    assert_eq!(seen.exile_prompts, 1);
    assert!(p1_has_priority(runner.state()), "P1 is the active player");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    // P1's Bears are gone, so Kaervek is the card's legal target.
    assert_stays_exiled(&runner, card, &[BLACK; 3]);
    assert_eq!(seen.offered.len(), 1);
    assert_ne!(seen.offered[0], card);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!((runner.life(P0), runner.life(P1)), (18, 17));
}

/// CR 608.2g: a game saved at `stop` ends like the unsaved one.
fn save_and_load(stop: fn(&GameState) -> bool) {
    let db = shared_card_db().expect("the integration card database");
    let Board {
        mut runner, card, ..
    } = crime(PLAIN);
    let answers = Answers::new(Some(card), Offer::Cast);
    Seen::default().run(&mut runner, &answers, stop);
    assert!(stop(runner.state()), "{:?}", runner.state().waiting_for);

    let saved = serde_json::to_string(runner.state()).expect("save");
    let mut loaded: GameState = serde_json::from_str(&saved).expect("load");
    rehydrate_game_from_card_db(&mut loaded, db);
    assert_eq!(loaded.waiting_for, runner.state().waiting_for);
    let mut loaded = GameRunner::from_state(loaded);

    let unsaved_events = settle(&mut runner, &answers).events;
    assert_eq!(settle(&mut loaded, &answers).events, unsaved_events);
    for runner in [&runner, &loaded] {
        assert_nighthawk_token_and_card(runner, card);
    }
}

#[test]
fn a_game_saved_at_the_offer_ends_like_the_unsaved_one() {
    save_and_load(at_offer);
}

#[test]
fn a_game_saved_at_the_payment_ends_like_the_unsaved_one() {
    save_and_load(at_payment);
}

/// P0 attacks P1, who controls no creature, with `attacker`. Stops at the ability's target prompt.
fn attack(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("attack");
    for _ in 0..8 {
        if let WaitingFor::TriggerTargetSelection { .. } = runner.state().waiting_for {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("no target prompt: {:?}", runner.state().waiting_for);
}

/// Both players pass until P0's next precombat main phase.
fn to_own_main_phase(runner: &mut GameRunner) {
    for _ in 0..40 {
        let state = runner.state();
        if (state.active_player, state.phase) == (P0, Phase::PreCombatMain) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("still in {:?}", runner.state().phase);
}

/// Both players pass until P0 has priority in the postcombat main phase.
fn to_second_main_phase(runner: &mut GameRunner) {
    for _ in 0..12 {
        if runner.state().phase == Phase::PostCombatMain {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("still in {:?}", runner.state().phase);
}

/// `attacker` on P0's battlefield and `graveyard` in P0's graveyard. Both players have cards to
/// draw.
fn attacker_and_graveyard(
    attacker: &str,
    graveyard: &[&str],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..6 {
            scenario.add_real_card(player, "Swamp", Zone::Library, db);
        }
    }
    let attacker = scenario.add_real_card(P0, attacker, Zone::Battlefield, db);
    let cards = graveyard.iter();
    let cards = cards
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
        .collect();
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, attacker, cards)
}

/// CR 115.6: with no target chosen, nothing is exiled, copied, asked or lost.
fn assert_nothing_happens(mut runner: GameRunner, card: ObjectId, p1_life: i32) {
    let seen = settle(&mut runner, &Answers::new(None, Offer::Cast));
    assert_eq!(seen.exile_prompts, 1, "the target was declined");
    assert_eq!((seen.offered.len(), seen.yes_or_no_prompts), (0, 0));
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    assert_eq!(copies(&runner), []);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, p1_life));
    for object in runner.state().objects.values() {
        assert_ne!(object.zone, Zone::Exile, "{}", object.name);
        assert_eq!(object.casting_permissions, [], "{}", object.name);
    }
}

#[test]
fn kaervek_without_a_target_does_nothing() {
    let Board { runner, card, .. } = crime(PLAIN);
    assert_nothing_happens(runner, card, 17);
}

#[test]
fn demilich_without_a_target_does_nothing() {
    let (mut runner, demilich, cards) = attacker_and_graveyard("Demilich", &["Divination"]);
    attack(&mut runner, demilich);
    assert_nothing_happens(runner, cards[0], 20);
}

#[test]
fn jacob_frye_without_a_target_does_nothing() {
    let (mut runner, jacob, cards) = attacker_and_graveyard("Jacob Frye", &["Royal Assassin"]);
    attack(&mut runner, jacob);
    assert_nothing_happens(runner, cards[0], 17);
}

/// Demilich exiles Divination in one attack and Shock in the next. Each attack offers a copy of
/// the card that it exiled, and neither card can be cast. Demilich doesn't record the cards it
/// exiled; [`wizards_spellbook_copies_the_card_of_this_activation`] covers a source that does.
#[test]
fn demilich_copies_the_card_of_this_attack() {
    let (mut runner, demilich, cards) =
        attacker_and_graveyard("Demilich", &["Divination", "Shock"]);
    let [divination, shock] = cards[..] else {
        unreachable!("two cards")
    };
    attack(&mut runner, demilich);
    let mut seen = Seen::default();
    let answers = Answers::new(Some(divination), Offer::Decline);
    seen.run(&mut runner, &answers, at_offer);
    assert_offers_a_copy_of(&runner, divination);
    seen.run(&mut runner, &answers, |_| false);
    to_second_main_phase(&mut runner);
    assert_stays_exiled(&runner, divination, &[BLUE; 3]);

    to_own_main_phase(&mut runner);
    attack(&mut runner, demilich);
    assert_eq!(runner.state().active_player, P0);
    add_mana(&mut runner, P0, &[ManaType::Red]);
    let mut seen = Seen::default();
    let answers = Answers::new(Some(shock), Offer::Cast).targeting(TargetRef::Player(P1));
    seen.run(&mut runner, &answers, at_offer);
    assert_offers_a_copy_of(&runner, shock);
    let life = runner.life(P1);
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!((life - runner.life(P1), mana_left(&runner)), (2, 0));
    to_second_main_phase(&mut runner);
    assert_stays_exiled(&runner, divination, &[BLUE; 3]);
    assert_stays_exiled(&runner, shock, &[ManaType::Red]);
}

/// CR 510.3a: Jacob Frye's ability triggers in the combat damage step. Royal Assassin costs
/// {1}{B}{B}.
#[test]
fn jacob_frye_casts_the_copy_of_an_assassin() {
    let (mut runner, jacob, cards) = attacker_and_graveyard("Jacob Frye", &["Royal Assassin"]);
    attack(&mut runner, jacob);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    add_mana(&mut runner, P0, &[BLACK; 3]);
    let mut seen = Seen::default();
    let answers = Answers::new(Some(cards[0]), Offer::Cast);
    seen.run(&mut runner, &answers, at_offer);
    assert_offers_a_copy_of(&runner, cards[0]);
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!(mana_left(&runner), 0);
    let state = runner.state();
    let tokens = state.battlefield.iter().filter(|id| {
        let object = &state.objects[id];
        object.name == "Royal Assassin" && object.is_token
    });
    assert_eq!(tokens.count(), 1);
    to_second_main_phase(&mut runner);
    assert_stays_exiled(&runner, cards[0], &[BLACK; 3]);
}

/// Founding the Third Path enters with three lore counters (read ahead). P0 pays {1}{U} for it and
/// {2}{U} for the copy of Divination ("Draw two cards.").
#[test]
fn founding_the_third_path_casts_the_copy_for_its_cost() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    let saga = scenario.add_real_card(P0, "Founding the Third Path", Zone::Hand, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    add_mana(&mut runner, P0, &[BLUE; 5]);
    cast(&mut runner, saga, TargetRef::Object(divination));
    for _ in 0..4 {
        if let WaitingFor::NamedChoice { .. } = runner.state().waiting_for {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let chapter = GameAction::ChooseOption {
        choice: "3".to_string(),
    };
    runner.act(chapter).expect("read ahead to chapter III");

    let answers = Answers::new(Some(divination), Offer::Cast);
    let mut seen = Seen::default();
    seen.run(&mut runner, &answers, at_offer);
    assert_offers_a_copy_of(&runner, divination);
    assert_eq!((hand(&runner, 0), mana_left(&runner)), (0, 3));
    seen.run(&mut runner, &answers, |_| false);
    assert_eq!((hand(&runner, 0), mana_left(&runner)), (2, 0));
    assert_stays_exiled(&runner, divination, &[BLUE; 3]);
}

/// P0 has activated Wizard's Spellbook for Divination in `owner`'s graveyard and rolled a number
/// in `results`. Returns the game at the next prompt.
fn spellbook(results: RangeInclusive<u8>, owner: PlayerId) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let rolled = (0..400).find_map(|seed| {
        let mut scenario = GameScenario::new_n_player(2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        }
        let book = scenario.add_real_card(P0, "Wizard's Spellbook", Zone::Battlefield, db);
        let divination = scenario.add_real_card(owner, "Divination", Zone::Graveyard, db);
        let mut runner = scenario.build();
        rehydrate_game_from_card_db(runner.state_mut(), db);
        add_mana(&mut runner, P0, &[BLUE; 3]);
        let result = activate_spellbook(&mut runner, book, divination);
        results.contains(&result).then_some((runner, divination))
    });
    rolled.expect("a seed with such a roll")
}

/// P0 activates `book` for `card`. The ability resolves up to its first prompt. Returns the roll.
fn activate_spellbook(runner: &mut GameRunner, book: ObjectId, card: ObjectId) -> u8 {
    let activated = runner.act(GameAction::ActivateAbility {
        source_id: book,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    activated.expect("activate Wizard's Spellbook");
    if at_target(runner.state()) {
        let target = Some(TargetRef::Object(card));
        let chosen = runner.act(GameAction::ChooseTarget { target });
        chosen.expect("target the card");
    }
    let mut events = Vec::new();
    for _ in 0..2 {
        let passed = runner.act(GameAction::PassPriority);
        events.extend(passed.expect("pass priority").events);
    }
    let result = events.iter().find_map(|event| match event {
        GameEvent::DieRolled { result, .. } => *result,
        _ => None,
    });
    result.expect("a d20 is rolled")
}

/// "If your result is 1–9, you must still pay all costs to cast the copy."
#[test]
fn wizards_spellbook_on_a_low_roll_casts_the_copy_for_its_cost() {
    let (mut runner, divination) = spellbook(1..=9, P0);
    assert_offers_a_copy_of(&runner, divination);
    settle(&mut runner, &Answers::new(None, Offer::Cast));
    assert_eq!((hand(&runner, 0), mana_left(&runner)), (2, 0));
    assert_stays_exiled(&runner, divination, &[BLUE; 3]);
}

/// The card of an opponent stays in their exile too. The {1} that this copy should cost is not
/// parsed, so no amount is asserted.
#[test]
fn wizards_spellbook_keeps_the_opponents_card_in_exile() {
    for (offer, drawn) in [(Offer::Cast, 2), (Offer::Decline, 0)] {
        let (mut runner, divination) = spellbook(10..=19, P1);
        let seen = settle(&mut runner, &Answers::new(None, offer));
        assert_stays_exiled(&runner, divination, &[BLUE; 3]);
        assert_eq!(seen.offered.len(), 1);
        assert_ne!(seen.offered[0], divination);
        assert_eq!(hand(&runner, 0), drawn);
        assert_eq!(copies(&runner), []);
    }
}

/// Blue Mage's Cane: the equipped creature's ability exiles a card from the defending player's
/// graveyard. The {3} that the copy should cost is not parsed, so no amount is asserted.
#[test]
fn blue_mages_cane_keeps_the_opponents_card_in_exile() {
    for (offer, drawn) in [(Offer::Cast, 2), (Offer::Decline, 0)] {
        let db = shared_card_db().expect("the integration card database");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let cane = scenario.add_real_card(P0, "Blue Mage's Cane", Zone::Battlefield, db);
        let divination = scenario.add_real_card(P1, "Divination", Zone::Graveyard, db);
        let mut runner = scenario.build();
        rehydrate_game_from_card_db(runner.state_mut(), db);
        add_mana(&mut runner, P0, &[BLUE; 2]);
        runner.activate(cane, 0).target_object(bears).resolve();
        attack(&mut runner, bears);
        add_mana(&mut runner, P0, &[BLUE; 3]);
        let seen = settle(&mut runner, &Answers::new(Some(divination), offer));
        to_second_main_phase(&mut runner);
        assert_stays_exiled(&runner, divination, &[BLUE; 3]);
        assert_eq!(seen.offered.len(), 1);
        assert_ne!(seen.offered[0], divination);
        assert_eq!(hand(&runner, 0), drawn);
        assert_eq!(copies(&runner), []);
    }
}

/// "Copy that card" is the card that this activation exiled, not the first card exiled with
/// Wizard's Spellbook, which records them for its last result ("each card exiled with this
/// artifact"). P0 exiles Divination in one turn and Shock in the next, with a roll of 1–9 each.
#[test]
fn wizards_spellbook_copies_the_card_of_this_activation() {
    let db = shared_card_db().expect("the integration card database");
    let rolled = (0..400).find_map(|seed| {
        let mut scenario = GameScenario::new_n_player(2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            for _ in 0..3 {
                scenario.add_real_card(player, "Swamp", Zone::Library, db);
            }
        }
        let book = scenario.add_real_card(P0, "Wizard's Spellbook", Zone::Battlefield, db);
        let cards = ["Divination", "Shock"]
            .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
        let mut runner = scenario.build();
        rehydrate_game_from_card_db(runner.state_mut(), db);
        if activate_spellbook(&mut runner, book, cards[0]) > 9 {
            return None;
        }
        assert_offers_a_copy_of(&runner, cards[0]);
        settle(&mut runner, &Answers::new(None, Offer::Decline));
        to_second_main_phase(&mut runner);
        to_own_main_phase(&mut runner);
        let roll = activate_spellbook(&mut runner, book, cards[1]);
        (roll <= 9).then_some((runner, book, cards))
    });
    let (mut runner, book, [divination, shock]) = rolled.expect("a seed with two such rolls");

    let links = runner.state().exile_links.iter();
    let exiled_with_book: Vec<_> = links
        .filter(|link| link.source_id == book)
        .map(|link| link.exiled_id)
        .collect();
    assert_eq!(exiled_with_book, [divination, shock]);

    assert_offers_a_copy_of(&runner, shock);
    add_mana(&mut runner, P0, &[ManaType::Red]);
    let life = runner.life(P1);
    let answers = Answers::new(None, Offer::Cast).targeting(TargetRef::Player(P1));
    settle(&mut runner, &answers);
    assert_eq!((life - runner.life(P1), mana_left(&runner)), (2, 0));
    assert_stays_exiled(&runner, divination, &[BLUE; 3]);
    assert_stays_exiled(&runner, shock, &[ManaType::Red]);
}
