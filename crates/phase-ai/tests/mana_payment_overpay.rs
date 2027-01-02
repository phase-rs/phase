//! phase-rs/phase#10488: at a spell's `WaitingFor::ManaPayment` step the AI
//! kept activating a costed mana ability (pay life, discard a card) after
//! passing would already pay the cost.
//!
//! CR 601.2: casting a spell — announcing it, activating mana abilities
//! (CR 601.2g) and paying the total cost (CR 601.2h) — is one process, and the
//! caster gets priority only once the spell becomes cast (CR 601.2i). The
//! search used to charge a ply for every payment step, so another activation
//! pushed the opponent's reply to the cast past its horizon. A targeted bounce
//! (which hands the opponent a card) therefore stalled at the payment step, the
//! AI paying 3 life at a time from 20 down to 8.
//!
//! The rows drive the cast through the AI's own ranking (`score_candidates` at
//! the default difficulty, top-ranked action at each decision), so they read
//! what the search prefers, not one draw of the chooser's softmax. The test
//! fixes the target (the opponent's creature): the payment is under test. The
//! last test keeps a payment-sensitive line (Slaying Fire's adamant) open to
//! the search.
//!
//! phase-rs/phase#10922: once passing already pays, a further self-cost mana
//! activation the engine certifies as surplus (`surplus_mana_activation`) is
//! rejected, so the sampled chooser pays exactly what the spell needs at every
//! difficulty.
//!
//! Oracle text verbatim from Scryfall `cards/named`. "Card A".."Card F" are
//! textless library placeholders, so the draw spells' resolution inside the
//! search doesn't deck anyone.

use engine::ai_support::{
    activates_mana_ability, classify_payment_continuation, surplus_mana_activation,
    witness_payment_continuations, PaymentContinuationRoot, PaymentContinuationState,
    PaymentContinuationStep, SurplusManaActivation, SurplusNotCertified,
};
use engine::database::CardDatabase;
use engine::game::engine::apply_as_current_for_simulation;
use engine::game::mana_sources::activatable_mana_actions_for_player;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::search::{choose_action, score_candidates, select_safe_action_index_from_scores};
use rand::rngs::SmallRng;
use rand::SeedableRng;

const TREASONOUS_OGRE: &str = "Dethrone (Whenever this creature attacks the player with the most life or tied for most life, put a +1/+1 counter on it.)\nPay 3 life: Add {R}.";
const SKIRGE_FAMILIAR: &str = "Flying\nDiscard a card: Add {B}.";
const UNSUBSTANTIATE: &str = "Return target spell or creature to its owner's hand.";
const WORDS_OF_WISDOM: &str = "You draw two cards, then each other player draws a card.";
const DIVINATION: &str = "Draw two cards.";
const DISFIGURE: &str = "Target creature gets -2/-2 until end of turn.";
const SLAYING_FIRE: &str = "Slaying Fire deals 3 damage to any target.\nAdamant — If at least three red mana was spent to cast this spell, it deals 4 damage instead.";
const WASTES: &str = "{T}: Add {C}.";

const MAX_DECISIONS: usize = 20;
const SWEEP_SEEDS: u64 = 10;

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

/// What the AI spent to cast the spell.
#[derive(Debug, PartialEq, Eq)]
struct Paid {
    life: i32,
    mana_activations: usize,
    cards_in_hand: usize,
}

/// The spell under test and the costed mana source that can help pay for it.
#[derive(Clone, Copy)]
enum Board {
    /// An Island and `ogres` Treasonous Ogres; `spell` costs `generic` plus {U}.
    IslandOgre {
        spell: &'static str,
        text: &'static str,
        is_instant: bool,
        generic: u32,
        ogres: usize,
    },
    /// Skirge Familiar, Disfigure and three Divinations in hand (off-color
    /// discard fodder).
    SkirgeFamiliar,
}

const UNSUBSTANTIATE_BOARD: Board = Board::IslandOgre {
    spell: "Unsubstantiate",
    text: UNSUBSTANTIATE,
    is_instant: true,
    generic: 1,
    ogres: 1,
};
const WORDS_OF_WISDOM_BOARD: Board = Board::IslandOgre {
    spell: "Words of Wisdom",
    text: WORDS_OF_WISDOM,
    is_instant: true,
    generic: 1,
    ogres: 1,
};

/// How the AI's decision is taken from its scoring.
#[derive(Clone, Copy)]
enum Pick {
    /// The top-ranked action of `score_candidates`.
    TopRanked,
    /// `choose_action`'s softmax draw from this seed.
    Sampled(u64),
}

fn ai_pays(board: Board, pick: Pick) -> Paid {
    ai_pays_with(board, pick, &AiConfig::default())
}

fn ai_pays_with(board: Board, pick: Pick, config: &AiConfig) -> Paid {
    let mut state = announced(board);
    let (sources, spell, bears) = board_ids(&state, board);
    let mut rng = SmallRng::seed_from_u64(match pick {
        Pick::TopRanked => 0,
        Pick::Sampled(seed) => seed,
    });
    let mut mana_activations = 0;
    let mut reached_payment = false;
    for _ in 0..MAX_DECISIONS {
        if state.stack.iter().any(|entry| entry.id == spell)
            && state.pending_cast.is_none()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert!(
                reached_payment,
                "reach: the cast waited at the mana-payment step for the AI"
            );
            return Paid {
                life: state.players[0].life,
                mana_activations,
                cards_in_hand: state.players[0].hand.len(),
            };
        }
        reached_payment |= matches!(state.waiting_for, WaitingFor::ManaPayment { .. });
        let action = if matches!(state.waiting_for, WaitingFor::TargetSelection { .. }) {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            }
        } else {
            match pick {
                Pick::TopRanked => top_ranked(&state, config),
                Pick::Sampled(_) => {
                    choose_action(&state, P0, config, &mut rng).expect("the AI decides")
                }
            }
        };
        assert_ne!(
            action,
            GameAction::CancelCast,
            "the AI abandoned the cast at {:?}",
            state.waiting_for
        );
        if matches!(action, GameAction::ActivateAbility { source_id, .. } if sources.contains(&source_id))
        {
            mana_activations += 1;
        }
        apply_as_current_for_simulation(&mut state, action).expect("the AI's choice is legal");
    }
    panic!("the AI didn't finish the cast within {MAX_DECISIONS} decisions")
}

/// The board's costed mana sources, its spell, and P1's Grizzly Bears.
fn board_ids(state: &GameState, board: Board) -> (Vec<ObjectId>, ObjectId, ObjectId) {
    let named = |name: &str| -> Vec<ObjectId> {
        let mut ids: Vec<_> = state
            .objects
            .values()
            .filter(|object| object.name == name)
            .map(|object| object.id)
            .collect();
        ids.sort();
        ids
    };
    let (source, spell) = match board {
        Board::IslandOgre { spell, .. } => ("Treasonous Ogre", spell),
        Board::SkirgeFamiliar => ("Skirge Familiar", "Disfigure"),
    };
    (named(source), named(spell)[0], named("Grizzly Bears")[0])
}

/// The board with its spell announced (Auto payment).
fn announced(board: Board) -> GameState {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    sc.add_creature(P1, "Grizzly Bears", 2, 2);
    let spell: ObjectId = match board {
        Board::IslandOgre {
            spell,
            text,
            is_instant,
            generic,
            ogres,
        } => {
            sc.add_basic_land(P0, ManaColor::Blue);
            for _ in 0..ogres {
                sc.add_creature(P0, "Treasonous Ogre", 2, 3)
                    .from_oracle_text_with_keywords(&["Dethrone"], TREASONOUS_OGRE)
                    .with_mana_cost(cost(vec![ManaCostShard::Red], 3));
            }
            sc.add_spell_to_hand_from_oracle(P0, spell, is_instant, text)
                .with_mana_cost(cost(vec![ManaCostShard::Blue], generic))
                .id()
        }
        Board::SkirgeFamiliar => {
            sc.add_creature(P0, "Skirge Familiar", 3, 2)
                .from_oracle_text_with_keywords(&["Flying"], SKIRGE_FAMILIAR)
                .with_mana_cost(cost(vec![ManaCostShard::Black], 4));
            for _ in 0..3 {
                sc.add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
                    .with_mana_cost(cost(vec![ManaCostShard::Blue], 2));
            }
            sc.add_spell_to_hand_from_oracle(P0, "Disfigure", true, DISFIGURE)
                .with_mana_cost(cost(vec![ManaCostShard::Black], 0))
                .id()
        }
    };
    let mut state = sc.build().state().clone();
    let card_id = state.objects[&spell].card_id;
    apply_as_current_for_simulation(
        &mut state,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the Auto cast announces");
    state
}

/// The first of the highest-scored actions, in the scorer's stable order.
fn top_ranked(state: &GameState, config: &AiConfig) -> GameAction {
    score_candidates(state, P0, config)
        .into_iter()
        .fold(
            None,
            |best: Option<(GameAction, f64)>, (action, score)| match best {
                Some((_, best_score)) if best_score >= score => best,
                _ => Some((action, score)),
            },
        )
        .map(|(action, _)| action)
        .expect("the AI scores at least one action")
}

#[test]
fn untargeted_cast_pays_one_life_activation() {
    assert_eq!(
        ai_pays(WORDS_OF_WISDOM_BOARD, Pick::TopRanked),
        Paid {
            life: 17,
            mana_activations: 1,
            cards_in_hand: 0,
        },
        "control: the Island and one Ogre activation pay {{1}}{{U}}"
    );
}

#[test]
fn targeted_cast_pays_one_life_activation() {
    assert_eq!(
        ai_pays(UNSUBSTANTIATE_BOARD, Pick::TopRanked),
        Paid {
            life: 17,
            mana_activations: 1,
            cards_in_hand: 0,
        },
        "CR 601.2: the AI ranks passing above another Ogre activation once the \
         Island and one activation pay {{1}}{{U}}"
    );
}

#[test]
fn cast_pays_with_two_life_activations_when_it_needs_them() {
    assert_eq!(
        ai_pays(
            Board::IslandOgre {
                spell: "Divination",
                text: DIVINATION,
                is_instant: false,
                generic: 2,
                ogres: 2,
            },
            Pick::TopRanked
        ),
        Paid {
            life: 14,
            mana_activations: 2,
            cards_in_hand: 0,
        },
        "{{2}}{{U}} with an Island and two Ogres: two activations, then the pass"
    );
}

#[test]
fn targeted_cast_discards_one_card_for_its_one_mana() {
    assert_eq!(
        ai_pays(Board::SkirgeFamiliar, Pick::TopRanked),
        Paid {
            life: 20,
            mana_activations: 1,
            cards_in_hand: 2,
        },
        "{{B}} with Skirge Familiar: one activation, one discard, then the pass"
    );
}

/// CR 601.2g–h + CR 605.3a: at every difficulty the sampled chooser pays
/// exactly what the spell needs — the surplus Ogre activation is rejected
/// (`SelfCostValuePolicy`'s payment arm), so no softmax draw (Medium/Hard) or
/// tactical ranking (Easy, search off) can select it. phase-rs/phase#10922.
#[test]
fn sampled_cast_pays_exactly_what_it_needs_at_every_difficulty() {
    let divination = Board::IslandOgre {
        spell: "Divination",
        text: DIVINATION,
        is_instant: false,
        generic: 2,
        ogres: 2,
    };
    for difficulty in [AiDifficulty::Easy, AiDifficulty::Medium, AiDifficulty::Hard] {
        let config = create_config(difficulty, Platform::Native);
        for (name, board, needed) in [
            ("Unsubstantiate", UNSUBSTANTIATE_BOARD, 1),
            ("Words of Wisdom", WORDS_OF_WISDOM_BOARD, 1),
            ("Divination", divination, 2),
        ] {
            let paid: Vec<_> = (0..SWEEP_SEEDS)
                .map(|seed| ai_pays_with(board, Pick::Sampled(seed), &config))
                .collect();
            assert!(
                paid.iter().all(|paid| paid
                    == &Paid {
                        life: 20 - 3 * needed as i32,
                        mana_activations: needed,
                        cards_in_hand: 0,
                    }),
                "{difficulty:?} {name}: every seed pays exactly {needed} activation(s): {paid:?}"
            );
        }
    }
}

/// The Unsubstantiate board at its saturated decision: the Island paid {U}
/// and one Ogre activation paid {R}, so passing pays {1}{U}.
fn saturated_unsubstantiate() -> (GameState, GameAction) {
    let mut state = announced(UNSUBSTANTIATE_BOARD);
    let (sources, _, bears) = board_ids(&state, UNSUBSTANTIATE_BOARD);
    apply_as_current_for_simulation(
        &mut state,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
    )
    .expect("the Bears are a legal target");
    let island = state
        .objects
        .values()
        .find(|object| object.name == "Island")
        .map(|object| object.id)
        .expect("the board has an Island");
    let tap_island = activatable_mana_actions_for_player(&state, P0)
        .into_iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { selection, .. } if selection.source.object_id == island))
        .expect("the Island taps for {U}");
    let ogre = GameAction::ActivateAbility {
        source_id: sources[0],
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    for action in [tap_island, ogre.clone()] {
        apply_as_current_for_simulation(&mut state, action).expect("payment step action");
    }
    assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
    assert_eq!(state.players[0].life, 17, "reach: one Ogre activation paid");
    (state, ogre)
}

/// Always draws zero, the uniform draw's lower endpoint.
struct ZeroRng;

impl rand::RngCore for ZeroRng {
    fn next_u32(&mut self) -> u32 {
        0
    }
    fn next_u64(&mut self) -> u64 {
        0
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.fill(0);
    }
}

/// P1: on the real score vector at the saturated decision, under search
/// (Medium) and without (Easy), the surplus Ogre activation is never a finite
/// row, the pass is, and the sampler's zero draw selects a finite row.
#[test]
fn surplus_activation_is_rejected_in_the_real_score_vector() {
    let (state, ogre) = saturated_unsubstantiate();
    assert_eq!(
        surplus_mana_activation(&state, &ogre),
        SurplusManaActivation::Surplus,
        "reach: the engine certifies the Ogre activation as surplus"
    );
    for difficulty in [AiDifficulty::Medium, AiDifficulty::Easy] {
        let config = create_config(difficulty, Platform::Native);
        let scored = score_candidates(&state, P0, &config);
        let score_of = |action: &GameAction| {
            scored
                .iter()
                .find(|(scored, _)| scored == action)
                .map(|(_, score)| *score)
        };
        assert!(
            score_of(&GameAction::PassPriority).is_some_and(f64::is_finite),
            "{difficulty:?}: the pass is a finite row: {scored:?}"
        );
        assert!(
            score_of(&ogre).is_none_or(|score| score == f64::NEG_INFINITY),
            "{difficulty:?}: the surplus Ogre activation is rejected: {scored:?}"
        );
        let picked =
            select_safe_action_index_from_scores(&state, &scored, config.temperature, &mut ZeroRng)
                .expect("the sampler picks a row");
        assert!(
            scored[picked].1.is_finite(),
            "{difficulty:?}: a zero draw selects a finite row, got {:?}",
            scored[picked]
        );
    }
}

/// A Slaying Fire cast at Rumbling Baloth, paid so far with two Wastes and one
/// Ogre activation: {R}{C}{C} pays {2}{R}.
fn slaying_fire_after_one_ogre() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let baloth = sc.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let ogre = sc
        .add_creature(P0, "Treasonous Ogre", 2, 3)
        .from_oracle_text_with_keywords(&["Dethrone"], TREASONOUS_OGRE)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 3))
        .id();
    let wastes: Vec<_> = (0..2)
        .map(|_| sc.add_land_from_oracle(P0, "Wastes", WASTES).id())
        .collect();
    let fire = sc
        .add_spell_to_hand_from_oracle(P0, "Slaying Fire", true, SLAYING_FIRE)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 2))
        .id();
    let mut runner = sc.build();
    let card_id = runner.state().objects[&fire].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: fire,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Auto cast announces");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(baloth)),
        })
        .expect("Rumbling Baloth is a legal target");
    for land in wastes {
        let tap = activatable_mana_actions_for_player(runner.state(), P0)
            .into_iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { selection, .. } if selection.source.object_id == land))
            .expect("each Wastes taps for {C} at the payment step");
        runner.act(tap).expect("the Wastes pays {C}");
    }
    let ogre_activation = GameAction::ActivateAbility {
        source_id: ogre,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    runner
        .act(ogre_activation)
        .expect("the Ogre pays 3 life for {R} while the spell is paid for");
    (runner, fire, ogre, baloth)
}

fn red_in_pool(state: &GameState) -> Vec<engine::types::mana::ManaPipId> {
    state.players[0]
        .mana_pool
        .units()
        .filter(|unit| unit.color == ManaType::Red)
        .map(|unit| unit.pip_id)
        .collect()
}

fn resolve(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("the pass pays the total cost");
    runner.advance_until_stack_empty();
}

/// CR 601.2h + CR 118.3c + CR 207.2c: once {R}{C}{C} floats, passing pays
/// Slaying Fire's {2}{R}; two more Ogre activations would let three red pay it
/// and make the adamant rider deal 4. Both continuations stay open to the AI.
#[test]
fn adamant_continuation_stays_searchable_once_the_pass_pays() {
    let (runner, fire, ogre, baloth) = slaying_fire_after_one_ogre();
    let state = runner.state().clone();
    assert_eq!(state.players[0].life, 17, "reach: one Ogre activation paid");
    assert_eq!(state.players[0].mana_pool.total(), 3);
    assert_eq!(
        red_in_pool(&state).len(),
        1,
        "reach: the pool is {{R}}{{C}}{{C}}"
    );
    assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
    assert!(matches!(
        classify_payment_continuation(&state),
        PaymentContinuationState::Affiliated(PaymentContinuationRoot::Spell { object_id, .. })
            if object_id == fire
    ));
    let ogre_activation = GameAction::ActivateAbility {
        source_id: ogre,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(activates_mana_ability(&state, &ogre_activation));
    let steps: Vec<_> =
        witness_payment_continuations(&state, &[GameAction::PassPriority, ogre_activation.clone()])
            .successors
            .into_iter()
            .map(|accepted| accepted.map(|accepted| accepted.step))
            .collect();
    assert_eq!(
        steps,
        vec![
            Some(PaymentContinuationStep::Finalizes),
            Some(PaymentContinuationStep::Continues),
        ],
        "reach: the pass finalizes and another activation continues the payment"
    );

    let config = AiConfig::default();
    let mut heuristic = config.clone();
    heuristic.search.enabled = false;
    for (label, config) in [("search", &config), ("heuristic", &heuristic)] {
        let scored = score_candidates(&state, P0, config);
        for action in [&GameAction::PassPriority, &ogre_activation] {
            assert!(
                scored.iter().any(|(scored, _)| scored == action),
                "{label}: {action:?} stays a scored payment continuation: {scored:?}"
            );
        }
        assert!(
            scored
                .iter()
                .find(|(scored, _)| scored == &ogre_activation)
                .is_some_and(|(_, score)| score.is_finite()),
            "{label}: the payment-sensitive Ogre activation stays a finite row: {scored:?}"
        );
    }

    // phase-rs/phase#10922: the surplus certificate keeps every activation
    // the adamant line needs open. Capacity for red is 3 ({2}{R}); only once
    // three red already float can a fourth change nothing.
    let mut more = GameRunner::from_state(state.clone());
    for pooled_red in 1..=3 {
        let expected = if pooled_red < 3 {
            SurplusManaActivation::NotCertified(SurplusNotCertified::Unsaturated)
        } else {
            SurplusManaActivation::Surplus
        };
        assert_eq!(
            surplus_mana_activation(more.state(), &ogre_activation),
            expected,
            "with {pooled_red} red pooled"
        );
        if pooled_red < 3 {
            assert!(
                score_candidates(more.state(), P0, &config)
                    .iter()
                    .find(|(scored, _)| scored == &ogre_activation)
                    .is_some_and(|(_, score)| score.is_finite()),
                "with {pooled_red} red pooled the Ogre activation stays searchable"
            );
            more.act(ogre_activation.clone())
                .expect("the Ogre activates again while paying");
        }
    }

    // Semantic controls: what each continuation does.
    let mut now = GameRunner::from_state(state.clone());
    resolve(&mut now);
    assert_eq!(now.state().objects[&baloth].zone, Zone::Battlefield);
    assert_eq!(
        now.state().objects[&baloth].damage_marked(Reader::Outside),
        3,
        "passing now spends one red: 3 damage, the Baloth survives"
    );

    let mut adamant = GameRunner::from_state(state);
    for _ in 0..2 {
        adamant
            .act(ogre_activation.clone())
            .expect("the Ogre activates again while paying");
    }
    assert_eq!(adamant.state().players[0].life, 11);
    for pip_id in red_in_pool(adamant.state()) {
        adamant
            .act(GameAction::SpendPoolMana { pip_id })
            .expect("each red unit can be directed at the cost");
    }
    resolve(&mut adamant);
    assert_eq!(
        adamant.state().objects[&baloth].zone,
        Zone::Graveyard,
        "three red spent: adamant deals 4 and the Baloth dies"
    );
}

fn payment_fixture() -> &'static CardDatabase {
    static DB: std::sync::OnceLock<CardDatabase> = std::sync::OnceLock::new();
    DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap())
}

fn mana_window_board(
    name: &str,
    lands: usize,
    fuel: usize,
    source: Option<&str>,
) -> (GameRunner, ObjectId) {
    let db = payment_fixture();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    sc.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    for _ in 0..lands {
        sc.add_basic_land(P0, ManaColor::Blue);
    }
    for _ in 0..fuel {
        sc.add_real_card(P0, "Island", Zone::Graveyard, db);
    }
    if let Some(source) = source {
        sc.add_real_card(P0, source, Zone::Battlefield, db);
    }
    let spell = sc.add_real_card(P0, name, Zone::Graveyard, db);
    let mut r = sc.build();
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    (r, spell)
}

fn finish_escape(mut r: GameRunner, spell: ObjectId, config: &AiConfig) -> i32 {
    let mut rng = SmallRng::seed_from_u64(0);
    for _ in 0..MAX_DECISIONS {
        let action = choose_action(r.state(), P0, config, &mut rng).unwrap();
        assert_ne!(action, GameAction::CancelCast);
        r.act(action).unwrap();
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            assert!(r.state().stack.iter().any(|e| e.id == spell));
            assert!(r.state().pending_cast.is_none());
            return r.state().players[0].life;
        }
    }
    panic!("escape did not complete");
}

#[test]
fn mana_window_escape_without_delve() {
    let (r, spell) = mana_window_board("Treasure Cruise", 8, 3, None);
    finish_escape(r, spell, &AiConfig::default());
}

#[test]
fn mana_window_escape_with_delve() {
    let (r, spell) = mana_window_board("Treasure Cruise", 4, 7, None);
    finish_escape(r, spell, &AiConfig::default());
}

#[test]
fn mana_window_escape_ogre() {
    for difficulty in [AiDifficulty::Easy, AiDifficulty::Medium, AiDifficulty::Hard] {
        let config = create_config(difficulty, Platform::Native);
        let words = || mana_window_board("Words of Wisdom", 1, 3, Some("Treasonous Ogre"));
        let (mut r, _) = words();
        let actions = activatable_mana_actions_for_player(r.state(), P0);
        let island = actions
            .iter()
            .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
            .unwrap()
            .clone();
        let ogre = actions
            .into_iter()
            .find(|a| matches!(a, GameAction::ActivateAbility { .. }))
            .unwrap();
        r.act(island).unwrap();
        r.act(ogre.clone()).unwrap();
        assert_eq!(r.state().players[0].life, 17);
        assert_eq!(
            surplus_mana_activation(r.state(), &ogre),
            SurplusManaActivation::Surplus
        );
        let scores = score_candidates(r.state(), P0, &config);
        assert!(scores
            .iter()
            .any(|(a, s)| *a == GameAction::PassPriority && s.is_finite()));
        assert!(scores
            .iter()
            .all(|(a, s)| *a != ogre || *s == f64::NEG_INFINITY));
        let (r, spell) = words();
        assert_eq!(finish_escape(r, spell, &config), 17, "{difficulty:?}");
    }
}

#[test]
fn mana_window_final_payment() {
    let db = payment_fixture();
    // Terror of the Peaks taxes 3 more life: 5 + 3 is lethal at 8, and more
    // than the caster has at 7.
    for (life, index, opposing) in [
        (20, 0, "Grizzly Bears"),
        (5, 1, "Grizzly Bears"),
        (20, 0, "Terror of the Peaks"),
        (8, 1, "Terror of the Peaks"),
        (7, 1, "Terror of the Peaks"),
    ] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain).with_life(P0, life);
        for name in [
            "Plains",
            "Swamp",
            "Caetus, Sea Tyrant of Segovia",
            "Memnite",
        ] {
            sc.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let target = sc.add_real_card(P1, opposing, Zone::Battlefield, db);
        let spell = sc.add_real_card(P0, "Final Payment", Zone::Hand, db);
        let mut r = sc.build();
        r.act(GameAction::CastSpell {
            object_id: spell,
            card_id: r.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            r.act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target)],
            })
            .unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ));
        assert_eq!(
            choose_action(
                r.state(),
                P0,
                &AiConfig::default(),
                &mut SmallRng::seed_from_u64(0)
            ),
            Some(GameAction::DecideOptionalCost { index }),
            "at {life} life against {opposing}"
        );
    }
}

/// CR 601.2g-h: Blood Pet sacrificed for mana is one more card escape can exile, so the player can
/// keep Treasure Cruise. The activation changes what pays for the spell and isn't surplus.
#[test]
fn mana_window_escape_fodder_is_not_surplus() {
    // Eleven Islands: more cards than the AI lists selections from.
    for islands in [2, 11] {
        escape_fodder_is_not_surplus(islands);
    }
}

fn escape_fodder_is_not_surplus(islands: usize) {
    let db = payment_fixture();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    sc.add_basic_land(P0, ManaColor::Red);
    sc.add_real_card(P0, "Blood Pet", Zone::Battlefield, db);
    for _ in 0..islands {
        sc.add_real_card(P0, "Island", Zone::Graveyard, db);
    }
    sc.add_real_card(P0, "Treasure Cruise", Zone::Graveyard, db);
    let spell = sc.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
    let mut r = sc.build();
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P1)),
    })
    .unwrap();
    let tap = |r: &GameRunner, land: bool| {
        activatable_mana_actions_for_player(r.state(), P0)
            .into_iter()
            .find(|a| matches!(a, GameAction::TapLandForMana { .. }) == land)
            .unwrap()
    };
    let mountain = tap(&r, true);
    r.act(mountain).unwrap();
    let pet = tap(&r, false);
    assert_eq!(
        surplus_mana_activation(r.state(), &pet),
        SurplusManaActivation::NotCertified(SurplusNotCertified::FinisherDiverges),
        "{islands} Islands"
    );
}
