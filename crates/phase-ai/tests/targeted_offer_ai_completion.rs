//! phase-rs/phase#9812: once the legal-action offer certifies a targeted Auto
//! cast that needs a mana ability the Auto payer doesn't activate (Treasonous
//! Ogre's "Pay 3 life: Add {R}", Skirge Familiar's "Discard a card: Add
//! {B}"), the AI that chose the offered action must be able to finish it.
//!
//! The offer's certificate is discarded; the AI pays through its own planner
//! (`prepare_payment_candidates` over the same reducer-backed payment
//! witness). Each row drives `choose_action` from the offered announcement and
//! requires the spell to be cast (CR 601.2i) within a bounded number of
//! decisions, without cancelling.
//!
//! Oracle text verbatim from Scryfall `cards/named`.

use engine::ai_support::{
    legal_actions, legal_actions_full, settling_spell_costs, witness_payment_continuation,
    PaymentContinuationRoot,
};
use engine::database::CardDatabase;
use engine::game::engine::apply_as_current_for_simulation;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, ManaChoice, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::search::choose_action;
use rand::rngs::SmallRng;
use rand::SeedableRng;

const NYX_LOTUS: &str = "Nyx Lotus enters tapped.\n{T}: Choose a color. Add an amount of mana of that color equal to your devotion to that color. (Your devotion to a color is the number of mana symbols of that color in the mana costs of permanents you control.)";
const TREASONOUS_OGRE: &str = "Dethrone (Whenever this creature attacks the player with the most life or tied for most life, put a +1/+1 counter on it.)\nPay 3 life: Add {R}.";
const SKIRGE_FAMILIAR: &str = "Flying\nDiscard a card: Add {B}.";
const UNSUBSTANTIATE: &str = "Return target spell or creature to its owner's hand.";
const DISFIGURE: &str = "Target creature gets -2/-2 until end of turn.";
const PUTRID_IMP: &str = "Discard a card: This creature gains flying until end of turn.\nThreshold — As long as there are seven or more cards in your graveyard, this creature gets +1/+1 and can't block.";
const DARK_WITHERING: &str = "Destroy target nonblack creature.\nMadness {B} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const BANISHING_STROKE: &str = "Put target artifact, creature, or enchantment on the bottom of its owner's library.\nMiracle {W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const KOPALA: &str = "Spells your opponents cast that target a Merfolk you control cost {2} more to cast.\nAbilities your opponents activate that target a Merfolk you control cost {2} more to activate.";

/// Correct play needs a target, one or two mana activations (with a discard
/// choice for the Familiar) and the payment pass.
const MAX_DECISIONS: usize = 20;

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

#[derive(Clone, Copy, Debug)]
enum Board {
    IslandOgre,
    NyxLotusOgre,
    SkirgeFamiliar,
}

/// The issue's boards; returns the state and the targeted spell.
fn board(board: Board) -> (GameState, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_creature(P1, "Grizzly Bears", 2, 2);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    let spell = match board {
        Board::IslandOgre | Board::NyxLotusOgre => {
            if let Board::NyxLotusOgre = board {
                let mut lotus = sc.add_artifact_from_oracle(P0, "Nyx Lotus", NYX_LOTUS);
                lotus.as_legendary().with_mana_cost(cost(vec![], 4));
            } else {
                sc.add_basic_land(P0, ManaColor::Blue);
            }
            sc.add_creature(P0, "Merfolk of the Pearl Trident", 1, 1)
                .with_mana_cost(cost(vec![ManaCostShard::Blue], 0));
            sc.add_creature(P0, "Treasonous Ogre", 2, 3)
                .from_oracle_text_with_keywords(&["Dethrone"], TREASONOUS_OGRE)
                .with_mana_cost(cost(vec![ManaCostShard::Red], 3));
            sc.add_spell_to_hand_from_oracle(P0, "Unsubstantiate", true, UNSUBSTANTIATE)
                .with_mana_cost(cost(vec![ManaCostShard::Blue], 1))
                .id()
        }
        Board::SkirgeFamiliar => {
            sc.add_creature(P0, "Skirge Familiar", 3, 2)
                .from_oracle_text_with_keywords(&["Flying"], SKIRGE_FAMILIAR)
                .with_mana_cost(cost(vec![ManaCostShard::Black], 4));
            sc.add_spell_to_hand_from_oracle(P0, "Other Card", true, "Draw a card.")
                .with_mana_cost(cost(vec![ManaCostShard::Red, ManaCostShard::Red], 5));
            sc.add_spell_to_hand_from_oracle(P0, "Disfigure", true, DISFIGURE)
                .with_mana_cost(cost(vec![ManaCostShard::Black], 0))
                .id()
        }
    };
    (sc.build().state().clone(), spell)
}

#[test]
fn ai_finishes_the_offered_targeted_cast_on_each_issue_board() {
    for which in [
        Board::IslandOgre,
        Board::NyxLotusOgre,
        Board::SkirgeFamiliar,
    ] {
        let (mut state, spell) = board(which);
        let action = GameAction::CastSpell {
            object_id: spell,
            card_id: state.objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(
            legal_actions(&state).contains(&action),
            "{which:?}: reach: the targeted cast is offered"
        );
        apply_as_current_for_simulation(&mut state, action).expect("the offered cast announces");

        let config = AiConfig::default();
        let mut rng = SmallRng::seed_from_u64(42);
        let mut decisions = Vec::new();
        let cast = (0..MAX_DECISIONS).any(|_| {
            if state.stack.iter().any(|entry| entry.id == spell)
                && state.pending_cast.is_none()
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                return true;
            }
            let Some(chosen) = choose_action(&state, P0, &config, &mut rng) else {
                return false;
            };
            assert_ne!(
                chosen,
                GameAction::CancelCast,
                "{which:?}: the AI abandoned a certified cast after {decisions:?}"
            );
            decisions.push(format!("{chosen:?}"));
            apply_as_current_for_simulation(&mut state, chosen).expect("the AI's choice is legal");
            false
        });
        eprintln!("[{which:?}] cast={cast} decisions={decisions:?}");
        assert!(
            cast,
            "{which:?}: CR 601.2i: the AI finishes the offered cast within {MAX_DECISIONS} decisions; it took {decisions:?}, now at {:?}",
            state.waiting_for
        );
        assert_ne!(state.objects[&spell].zone, Zone::Hand);
    }
}

/// Passes priority until P0 is offered the cast of `card`, which it discards or reveals on the way.
fn play_to_offer(state: &mut GameState, card: ObjectId) {
    for _ in 0..MAX_DECISIONS {
        let action = match &state.waiting_for {
            WaitingFor::CastOffer { .. } => return,
            WaitingFor::PayCost { .. } => GameAction::SelectCards { cards: vec![card] },
            WaitingFor::MiracleReveal { .. } => GameAction::CastSpellAsMiracle {
                object_id: card,
                card_id: state.objects[&card].card_id,
                payment_mode: CastPaymentMode::Auto,
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            prompt => panic!("no offer, but {prompt:?}"),
        };
        apply_as_current_for_simulation(state, action).expect("play on to the offer");
    }
    panic!("no offer: {:?}", state.waiting_for);
}

/// The AI's answer to P0's prompt, at the CEDH level.
fn decide(state: &GameState) -> GameAction {
    let config = create_config(AiDifficulty::CEDH, Platform::Native).into_measurement(42);
    choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(42))
        .expect("the AI answers its own prompt")
}

fn assert_only_the_guard_stops(cast: &GameAction, state: &GameState) {
    assert!(
        legal_actions(state).contains(cast),
        "a person may still try the cast again"
    );
    let mut unguarded = state.clone();
    unguarded.cancelled_casts.clear();
    assert_eq!(
        decide(&unguarded),
        *cast,
        "only the loop guard stops the AI from casting again"
    );
}

/// phase-rs/phase#12145: {B} is payable, but Kopala taxes every target, so the AI has to cancel.
/// The offer it returns to still lists the cast, and the AI must decline instead of announcing
/// the same cast again.
///
/// The AI picks at random, weighted by score, so most levels decline about half the time even
/// without the guard. The test uses the CEDH level, where the AI would keep repeating the cast.
#[test]
fn ai_declines_a_madness_offer_it_cancelled() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_basic_land(P0, ManaColor::Black);
    let imp = sc
        .add_creature(P0, "Putrid Imp", 1, 1)
        .from_oracle_text(PUTRID_IMP)
        .with_mana_cost(cost(vec![ManaCostShard::Black], 0))
        .id();
    let card = sc
        .add_spell_to_hand_from_oracle(P0, "Dark Withering", true, DARK_WITHERING)
        .with_mana_cost(cost(vec![ManaCostShard::Black, ManaCostShard::Black], 4))
        .id();
    sc.add_creature(P1, "Merfolk of the Pearl Trident", 1, 1)
        .with_subtypes(vec!["Merfolk"])
        .with_mana_cost(cost(vec![ManaCostShard::Blue], 0));
    sc.add_creature(P1, "Kopala, Warden of Waves", 2, 2)
        .with_subtypes(vec!["Merfolk", "Wizard"])
        .from_oracle_text(KOPALA)
        .as_legendary()
        .with_mana_cost(cost(vec![ManaCostShard::Blue, ManaCostShard::Blue], 1));
    let mut state = sc.build().state().clone();

    let discard = GameAction::ActivateAbility {
        source_id: imp,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    apply_as_current_for_simulation(&mut state, discard).expect("activate Putrid Imp");
    play_to_offer(&mut state, card);
    let offer = WaitingFor::CastOffer {
        player: P0,
        kind: CastOfferKind::Madness {
            object_id: card,
            cost: cost(vec![ManaCostShard::Black], 0),
        },
    };
    assert_eq!(state.waiting_for, offer);
    let cast = GameAction::CastSpellAsMadness {
        object_id: card,
        card_id: state.objects[&card].card_id,
        payment_mode: CastPaymentMode::Auto,
    };

    let mut decisions = Vec::new();
    while !matches!(state.waiting_for, WaitingFor::Priority { .. })
        && decisions.len() < MAX_DECISIONS
    {
        if state.waiting_for == offer {
            assert_only_the_guard_stops(&cast, &state);
        }
        let chosen = decide(&state);
        decisions.push(chosen.clone());
        apply_as_current_for_simulation(&mut state, chosen).expect("the AI's choice is legal");
    }
    assert_eq!(
        state.objects[&card].zone,
        Zone::Graveyard,
        "the AI must not strand the card; it chose {decisions:?}"
    );
    assert_eq!(
        decisions,
        [
            cast,
            GameAction::CancelCast,
            GameAction::DecideOptionalEffect { accept: false },
        ]
    );
}

/// The guard covers miracle too. The AI has no reason to cancel this cast, which it can pay for, so
/// the test casts and cancels in its place.
#[test]
fn ai_declines_a_cancelled_miracle_offer() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::Upkeep);
    sc.add_basic_land(P0, ManaColor::White);
    // Two legal targets, so the cast stops at the choice between them.
    sc.add_creature(P1, "Grizzly Bears", 2, 2);
    sc.add_creature(P1, "Runeclaw Bear", 2, 2);
    let card = sc
        .add_spell_to_library_top(P0, "Banishing Stroke", true)
        .from_oracle_text(BANISHING_STROKE)
        .with_mana_cost(cost(vec![ManaCostShard::White], 5))
        .id();
    let mut state = sc.build().state().clone();

    play_to_offer(&mut state, card);
    let offer = WaitingFor::CastOffer {
        player: P0,
        kind: CastOfferKind::Miracle {
            object_id: card,
            cost: cost(vec![ManaCostShard::White], 0),
        },
    };
    assert_eq!(state.waiting_for, offer);
    let cast = GameAction::CastSpellAsMiracle {
        object_id: card,
        card_id: state.objects[&card].card_id,
        payment_mode: CastPaymentMode::Auto,
    };
    for action in [cast.clone(), GameAction::CancelCast] {
        apply_as_current_for_simulation(&mut state, action).expect("cast, then cancel");
    }

    assert_eq!(state.waiting_for, offer);
    assert_only_the_guard_stops(&cast, &state);
    assert_eq!(
        decide(&state),
        GameAction::DecideOptionalEffect { accept: false }
    );
}

/// CR 601.2g-h: the spell's own cost prompt comes after its mana is spent. The AI's payment search
/// follows it, so a cast that needs a Phyrexian or convoke choice first is still finished.
/// Underworld Breach's escape exiles exactly three other cards, here from a graveyard large enough
/// that listing the smaller selections first would crowd out every legal one.
#[test]
fn ai_finishes_an_escape_whose_exile_follows_a_mana_choice() {
    let db = &CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for name in ["Gitaxian Probe", "Venerated Loxodon"] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
        sc.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
        let spell = sc.add_real_card(P0, name, Zone::Graveyard, db);
        let fuel = [(); 12].map(|_| sc.add_real_card(P0, "Island", Zone::Graveyard, db));
        if name == "Gitaxian Probe" {
            sc.add_basic_land(P0, ManaColor::Blue);
        } else {
            for _ in 0..2 {
                sc.add_real_card(P0, "Memnite", Zone::Battlefield, db);
            }
            for _ in 0..3 {
                sc.add_basic_land(P0, ManaColor::White);
            }
        }
        let mut state = sc.build().state().clone();
        let action = GameAction::CastSpell {
            object_id: spell,
            card_id: state.objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(legal_actions(&state).contains(&action), "{name}: offered");
        apply_as_current_for_simulation(&mut state, action).expect("the offered cast announces");
        let config = AiConfig::default();
        let mut rng = SmallRng::seed_from_u64(42);
        let mut prompts = Vec::new();
        for _ in 0..MAX_DECISIONS {
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            prompts.push(state.waiting_for.variant_name().to_string());
            let chosen = choose_action(&state, P0, &config, &mut rng).expect("the AI decides");
            assert_ne!(chosen, GameAction::CancelCast, "{name}: {prompts:?}");
            apply_as_current_for_simulation(&mut state, chosen).expect("the AI's choice is legal");
        }
        assert_eq!(
            prompts.last().map(String::as_str),
            Some("PayCost"),
            "{name}: {prompts:?}"
        );
        assert!(
            prompts.len() > 1,
            "{name}: reach: a mana choice came first: {prompts:?}"
        );
        assert!(
            state.stack.iter().any(|entry| entry.id == spell),
            "{name}: {prompts:?}"
        );
        let exiled = fuel
            .iter()
            .filter(|id| state.objects[*id].zone == Zone::Exile);
        assert_eq!(exiled.count(), 3, "{name}");
    }
}

fn announce_manual(sc: GameScenario, spell: ObjectId) -> GameRunner {
    let mut r = sc.build();
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    r
}

fn tap_land(r: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = legal_actions_full(r.state());
    let tap = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .unwrap();
    r.act(tap.clone()).unwrap();
}

fn ai_completes_payment(r: &mut GameRunner, spell: ObjectId, prompts: &[&str]) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    witness_payment_continuation(r.state(), &GameAction::PassPriority)
        .expect("payment search can finish this funded spell");
    let pass = decide(r.state());
    assert_eq!(pass, GameAction::PassPriority);
    r.act(pass).unwrap();
    for &prompt in prompts {
        assert_eq!(r.waiting_for_kind(), prompt);
        let root = PaymentContinuationRoot::Spell {
            object_id: spell,
            card_id: r.state().objects[&spell].card_id,
            payer: P0,
        };
        assert!(
            settling_spell_costs(r.state(), &root),
            "{prompt} belongs to the prepaid spell"
        );
        let action = decide(r.state());
        assert_ne!(action, GameAction::CancelCast);
        r.act(action).unwrap();
    }
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, spell);
}

#[test]
fn ai_finishes_a_discard_paused_for_replacement() {
    let db = &CardDatabase::from_integration_fixture_cached().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let spell = sc.add_real_card(P0, "Thrill of Possibility", Zone::Hand, db);
    let colossus = sc.add_real_card(P0, "Darksteel Colossus", Zone::Hand, db);
    let lands = [(); 2].map(|_| sc.add_real_card(P0, "Mountain", Zone::Battlefield, db));
    let mut r = announce_manual(sc, spell);
    for land in lands {
        tap_land(&mut r, land);
    }
    // The only discard is forced. The AI chooses which replacement applies.
    ai_completes_payment(&mut r, spell, &["ReplacementChoice"]);
    assert!(matches!(
        r.state().objects[&colossus].zone,
        Zone::Exile | Zone::Library
    ));
}

#[test]
fn ai_finishes_a_sacrifice_paused_for_replacement() {
    let db = &CardDatabase::from_integration_fixture_cached().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    sc.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    for _ in 0..3 {
        sc.add_real_card(P0, "Island", Zone::Graveyard, db);
    }
    let spell = sc.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let colossus = sc.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let swamp = sc.add_basic_land(P0, ManaColor::Black);
    let mut r = announce_manual(sc, spell);
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    tap_land(&mut r, swamp);
    ai_completes_payment(&mut r, spell, &["PayCost", "ReplacementChoice"]);
}

#[test]
fn ai_finishes_an_escape_funded_by_sacrifice() {
    let db = &CardDatabase::from_integration_fixture_cached().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = sc.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let bears = sc.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let tender = sc.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let fuel = [(); 3].map(|_| sc.add_real_card(P0, "Island", Zone::Graveyard, db));
    let mut r = announce_manual(sc, spell);
    r.act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    r.act(GameAction::ActivateAbility {
        source_id: tender,
        ability_index: 1,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectCards {
        cards: vec![fuel[0]],
    })
    .unwrap();
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Black),
        count: 1,
    })
    .unwrap();
    assert_eq!(r.state().objects[&fuel[0]].zone, Zone::Exile);
    ai_completes_payment(&mut r, spell, &["PayCost"]);
    for id in [bears, fuel[1], fuel[2]] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}
