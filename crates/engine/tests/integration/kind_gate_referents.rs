//! "If it's a [kind]" gates on Howlpack Piper, Tamiyo, Seasoned Scholar and Kaya,
//! Intangible Slayer (phase-rs/phase#12767, phase-rs/phase#11955).

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCondition, AbilityCost, AbilityKind};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const HOWLPACK_PIPER: &str = "This spell can't be countered.\n{1}{G}, {T}: You may put a creature card from your hand onto the battlefield. If it's a Wolf or Werewolf, untap this creature. Activate only as a sorcery.\nDaybound (If a player casts no spells during their own turn, it becomes night next turn.)";
const TAMIYO: &str = "[+2]: Until your next turn, whenever a creature attacks you or a planeswalker you control, it gets -1/-0 until end of turn.\n[\u{2212}3]: Return target instant or sorcery card from your graveyard to your hand. If it's a green card, add one mana of any color.\n[\u{2212}7]: Draw cards equal to half the number of cards in your library, rounded up. You get an emblem with \"You have no maximum hand size.\"";
const KAYA: &str = "Hexproof\n[+2]: Each opponent loses 3 life and you gain 3 life.\n[0]: You draw two cards. Then each opponent may scry 1.\n[\u{2212}3]: Exile target creature or enchantment. If it wasn't an Aura, create a token that's a copy of it, except it's a 1/1 white Spirit creature with flying in addition to its other types.";

const P2: PlayerId = PlayerId(2);

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn pool_total(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

/// The resolution finished: the stack is empty and a player has priority.
fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "back to priority: {:?}",
        runner.state().waiting_for
    );
}

/// CR 205.3m: the creature-type catalog. `GameScenario` leaves it empty.
fn seed_creature_types(runner: &mut GameRunner) {
    runner.state_mut().all_creature_types = ["Bear", "Spirit", "Wolf", "Werewolf", "Nymph"]
        .into_iter()
        .map(String::from)
        .collect();
}

struct Piper {
    runner: GameRunner,
    piper: ObjectId,
    ability: usize,
    young_wolf: ObjectId,
    werewolf: ObjectId,
    bears: ObjectId,
    xenograft: Option<ObjectId>,
}

/// Howlpack Piper with a Wolf, a Werewolf and a Bear in hand.
fn piper_board(seed: u64, with_xenograft: bool) -> Option<Piper> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new_n_player(3, seed);
    scenario.at_phase(Phase::PreCombatMain);
    let piper = scenario
        .add_creature_from_oracle(P0, "Howlpack Piper", 2, 2, HOWLPACK_PIPER)
        .with_subtypes(vec!["Human", "Werewolf"])
        .id();
    let young_wolf = scenario.add_real_card(P0, "Young Wolf", Zone::Hand, db);
    let werewolf = scenario.add_real_card(P0, "Werewolf Pack Leader", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let xenograft = with_xenograft.then(|| scenario.add_real_card(P0, "Xenograft", Zone::Hand, db));
    scenario.with_mana_pool(
        P0,
        if with_xenograft {
            mana(ManaType::Blue, 5)
        } else {
            mana(ManaType::Green, 2)
        },
    );
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    let ability = runner.state().objects[&piper]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("Howlpack Piper has an activated ability");
    Some(Piper {
        runner,
        piper,
        ability,
        young_wolf,
        werewolf,
        bears,
        xenograft,
    })
}

/// Activate the Piper and stop at "You may put a creature card ...".
fn activate_piper(board: &mut Piper) {
    board
        .runner
        .activate(board.piper, board.ability)
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "the put is offered: {:?}",
        board.runner.state().waiting_for
    );
    // Reach guard: the costs were paid.
    assert!(board.runner.state().objects[&board.piper].tapped);
    assert_eq!(pool_total(&board.runner), 0);
}

fn put_from_hand(board: &mut Piper, card: ObjectId) {
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the put");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "a creature card is chosen: {:?}",
        board.runner.state().waiting_for
    );
    board
        .runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("choose the card");
    board.runner.advance_until_stack_empty();
    assert_resolved(&board.runner);
    assert_eq!(board.runner.state().objects[&card].zone, Zone::Battlefield);
}

/// CR 400.7j + CR 608.2c: "it" is the Wolf just put onto the battlefield.
#[test]
fn howlpack_piper_untaps_after_putting_a_wolf() {
    let Some(mut board) = piper_board(1, false) else {
        return;
    };
    activate_piper(&mut board);
    let card = board.young_wolf;
    put_from_hand(&mut board, card);
    assert!(!board.runner.state().objects[&board.piper].tapped);
}

#[test]
fn howlpack_piper_untaps_after_putting_a_werewolf() {
    let Some(mut board) = piper_board(2, false) else {
        return;
    };
    activate_piper(&mut board);
    let card = board.werewolf;
    put_from_hand(&mut board, card);
    assert!(!board.runner.state().objects[&board.piper].tapped);
}

#[test]
fn howlpack_piper_stays_tapped_after_putting_a_bear() {
    let Some(mut board) = piper_board(3, false) else {
        return;
    };
    let gate = board.runner.state().objects[&board.piper].abilities[board.ability]
        .sub_ability
        .as_deref()
        .and_then(|untap| untap.condition.as_ref())
        .cloned();
    assert!(
        matches!(
            gate,
            Some(AbilityCondition::ZoneChangedThisWay {
                destination: Some(Zone::Battlefield),
                ..
            })
        ),
        "the untap reads the permanent put in: {gate:?}"
    );
    activate_piper(&mut board);
    let card = board.bears;
    put_from_hand(&mut board, card);
    assert!(board.runner.state().objects[&board.piper].tapped);
}

/// CR 608.2c: nothing was put in, so there is no "it".
#[test]
fn howlpack_piper_stays_tapped_when_the_put_is_declined() {
    let Some(mut board) = piper_board(4, false) else {
        return;
    };
    activate_piper(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the put");
    board.runner.advance_until_stack_empty();
    assert_resolved(&board.runner);
    assert_eq!(
        board.runner.state().objects[&board.young_wolf].zone,
        Zone::Hand
    );
    assert!(board.runner.state().objects[&board.piper].tapped);
}

/// CR 611.3c + CR 613.1: the entrant is judged with Xenograft applied, not as
/// the card in hand.
#[test]
fn howlpack_piper_reads_the_type_the_entrant_has_on_the_battlefield() {
    let Some(mut board) = piper_board(5, true) else {
        return;
    };
    let xenograft = board.xenograft.expect("Xenograft is in hand");
    board.runner.cast(xenograft).choose_option("Wolf").resolve();
    assert_resolved(&board.runner);
    assert_eq!(
        board.runner.state().objects[&xenograft].zone,
        Zone::Battlefield
    );
    for unit in mana(ManaType::Green, 2) {
        board.runner.state_mut().add_mana_to_pool(P0, unit);
    }
    activate_piper(&mut board);
    let card = board.bears;
    put_from_hand(&mut board, card);
    assert!(board.runner.state().objects[&card]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Wolf"));
    assert!(!board.runner.state().objects[&board.piper].tapped);
}

fn loyalty_ability(runner: &GameRunner, source: ObjectId, amount: i32) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount }))
        .expect("the loyalty ability")
}

/// Activate Tamiyo's [-3] on the named instant in the graveyard and return the
/// mana then in the pool.
fn tamiyo_returns(seed: u64, name: &str) -> Option<usize> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new_n_player(3, seed);
    scenario.at_phase(Phase::PreCombatMain);
    let tamiyo = scenario
        .add_planeswalker_from_oracle(P0, "Tamiyo, Seasoned Scholar", "Tamiyo", 4, TAMIYO)
        .id();
    let card = scenario.add_real_card(P0, name, Zone::Graveyard, db);
    let mut runner = scenario.build();
    let minus_three = loyalty_ability(&runner, tamiyo, -3);
    runner
        .activate(tamiyo, minus_three)
        .target_objects(&[card])
        .resolve();
    assert_resolved(&runner);
    assert_eq!(
        runner.state().objects[&tamiyo].loyalty(Reader::Outside),
        Some(1)
    );
    assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
    Some(pool_total(&runner))
}

/// CR 608.2h + CR 105.2: the returned card was green, so one mana is added.
#[test]
fn tamiyo_adds_mana_for_a_green_card() {
    let Some(mana_added) = tamiyo_returns(6, "Giant Growth") else {
        return;
    };
    assert_eq!(mana_added, 1);
}

#[test]
fn tamiyo_adds_no_mana_for_a_blue_card() {
    let Some(mana_added) = tamiyo_returns(7, "Opt") else {
        return;
    };
    assert_eq!(mana_added, 0);
}

fn add_kaya(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Kaya, Intangible Slayer", "Kaya", 6, KAYA)
        .id()
}

fn kaya_exiles(runner: &mut GameRunner, kaya: ObjectId, target: ObjectId) -> Outcome {
    let minus_three = loyalty_ability(runner, kaya, -3);
    let outcome = runner
        .activate(kaya, minus_three)
        .target_objects(&[target])
        .resolve();
    assert_resolved(runner);
    assert_eq!(runner.state().objects[&target].zone, Zone::Exile);
    outcome
}

fn tokens_created(outcome: &Outcome) -> usize {
    outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::TokenCreated { .. }))
        .count()
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

/// CR 608.2h: an Aura is not copied.
#[test]
fn kaya_creates_no_token_for_an_aura() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 8);
    scenario.at_phase(Phase::PreCombatMain);
    let kaya = add_kaya(&mut scenario);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Battlefield, db);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    attach_to(runner.state_mut(), pacifism, bears);
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(bears))
    );
    let outcome = kaya_exiles(&mut runner, kaya, pacifism);
    assert_eq!(tokens_created(&outcome), 0);
    assert!(tokens(&runner).is_empty());
}

/// CR 702.103b + CR 608.2h: a bestowed Nimbus Naiad was an Aura on the
/// battlefield, though the card in exile is not one.
#[test]
fn kaya_creates_no_token_for_a_bestowed_aura() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 9);
    scenario.at_phase(Phase::PreCombatMain);
    let kaya = add_kaya(&mut scenario);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let naiad = scenario.add_real_card(P0, "Nimbus Naiad", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 5));
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    runner
        .cast(naiad)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_objects(&[bears])
        .resolve();
    assert_resolved(&runner);
    let aura = &runner.state().objects[&naiad];
    assert!(aura.bestow_form.is_some(), "cast bestowed");
    assert_eq!(aura.attached_to, Some(AttachTarget::Object(bears)));
    let outcome = kaya_exiles(&mut runner, kaya, naiad);
    assert_eq!(tokens_created(&outcome), 0);
    assert!(tokens(&runner).is_empty());
}

/// CR 707.9a + CR 707.9b: a creature that was not an Aura is copied.
#[test]
fn kaya_copies_a_creature_that_was_not_an_aura() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 10);
    scenario.at_phase(Phase::PreCombatMain);
    let kaya = add_kaya(&mut scenario);
    let bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    let outcome = kaya_exiles(&mut runner, kaya, bears);
    assert_eq!(tokens_created(&outcome), 1);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert_eq!(token.color, vec![ManaColor::White]);
    let mut subtypes = token.card_types.subtypes.clone();
    subtypes.sort();
    assert_eq!(subtypes, vec!["Bear".to_string(), "Spirit".to_string()]);
    assert!(token.has_keyword(&Keyword::Flying));
}
