//! A sacrifice outlet is admitted at the price of its cheapest fodder, but the
//! permanent is chosen at a later prompt. These tests pin that the later choice
//! keeps to what the activation agreed to give up. Every card and token is
//! printed, with its verbatim Oracle text.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rand::rngs::SmallRng;
use rand::SeedableRng;

use engine::ai_support::build_decision_context;
use engine::game::effects::attach::attach_to;
use engine::game::engine::apply_as_current;
use engine::game::scenario::GameScenario;
use engine::game::DeckEntry;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastPaymentMode, CostResume, GameState, PayCostKind, PlayerDeckPool, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

use crate::auto_play::run_ai_actions;
use crate::config::{create_config, AiConfig, AiDifficulty, Platform};
use crate::context::AiContext;
use crate::policies::context::{PolicyContext, SearchDepth};
use crate::policies::registry::{PolicyVerdict, TacticalPolicy};
use crate::policies::self_cost::payoff_reads_cost_paid_object;
use crate::policies::self_cost_value::SelfCostValuePolicy;
use crate::search::{choose_action, score_candidates};
use crate::session::AiSession;

const AI: PlayerId = PlayerId(0);
const OPP: PlayerId = PlayerId(1);

const ZEALOT: &str = "Sacrifice another creature or artifact: Surveil 1. (Look at the top card of your library. You may put it into your graveyard.)";
const BARON: &str = "Whenever one or more tokens you control enter, create a 1/1 black Vampire Rogue creature token with lifelink. This ability triggers only once each turn.\n{1}{B}, Sacrifice another creature or artifact: Draw a card.";
const ATOG: &str = "Sacrifice an artifact: This creature gets +2/+2 until end of turn.";
const SAI: &str = "Whenever you cast an artifact spell, create a 1/1 colorless Thopter artifact creature token with flying.\n{1}{U}, Sacrifice two artifacts: Draw a card.";
const CARRION_FEEDER: &str =
    "This creature can't block.\nSacrifice a creature: Put a +1/+1 counter on this creature.";
const REPURPOSING_BAY: &str = "{2}, {T}, Sacrifice another artifact: Search your library for an artifact card with mana value equal to 1 plus the sacrificed artifact's mana value, put that card onto the battlefield, then shuffle. Activate only as a sorcery.";
const ZULAPORT_CUTTHROAT: &str = "Whenever this creature or another creature you control dies, each opponent loses 1 life and you gain 1 life.";
const ALTAR_OF_DEMENTIA: &str =
    "Sacrifice a creature: Target player mills cards equal to the sacrificed creature's power.";
const EVERETH: &str = "Flying\nSacrifice another creature or artifact: Put a +1/+1 counter on Evereth. If the sacrificed permanent was a Treasure, Evereth gains lifelink until end of turn. Activate only as a sorcery.\nWhen Evereth dies, you may pay {1}{B/R}. When you do, Evereth deals damage equal to its power to each opponent.";
const CLEAVER_SKAAB: &str = "{3}, {T}, Sacrifice another Zombie: Create two tokens that are copies of the sacrificed creature.";
const SANGUINE_PRAETOR: &str = "{B}, Sacrifice a creature: Destroy each creature with the same mana value as the sacrificed creature.";
const KOKUSHO: &str = "Flying\nWhen Kokusho dies, each opponent loses 5 life. You gain life equal to the life lost this way.";
const BUTCHER_GHOUL: &str = "Undying (When this creature dies, if it had no +1/+1 counters on it, return it to the battlefield under its owner's control with a +1/+1 counter on it.)";
const DAEMOGOTH_WOE_EATER: &str = "At the beginning of your upkeep, sacrifice a creature.\nWhen you sacrifice this creature, each opponent discards a card, you draw a card, and you gain 2 life.";
const VELA: &str = "Intimidate (This creature can't be blocked except by artifact creatures and/or creatures that share a color with it.)\nOther creatures you control have intimidate.\nWhenever Vela or another creature you control leaves the battlefield, each opponent loses 1 life.";
const SYR_KONRAD: &str = "Whenever another creature dies, or a creature card is put into a graveyard from anywhere other than the battlefield, or a creature card leaves your graveyard, Syr Konrad deals 1 damage to each opponent.\n{1}{B}: Each player mills a card. (They each put the top card of their library into their graveyard.)";
const VENGEFUL_DEAD: &str =
    "Whenever this creature or another Zombie dies, each opponent loses 1 life.";
const MAYHEM_DEVIL: &str =
    "Whenever a player sacrifices a permanent, this creature deals 1 damage to any target.";
const SKULLCLAMP: &str =
    "Equipped creature gets +1/-1.\nWhenever equipped creature dies, draw two cards.\nEquip {1}";
const MANALITH: &str = "{T}: Add one mana of any color.";
const MOX_RUBY: &str = "{T}: Add {R}.";
const CLUE: &str = "{2}, Sacrifice this token: Draw a card.";
const TREASURE: &str = "{T}, Sacrifice this token: Add one mana of any color.";

const ALL_DIFFICULTIES: [AiDifficulty; 6] = [
    AiDifficulty::VeryEasy,
    AiDifficulty::Easy,
    AiDifficulty::Medium,
    AiDifficulty::Hard,
    AiDifficulty::VeryHard,
    AiDifficulty::CEDH,
];

struct Board {
    scenario: GameScenario,
    tokens: Vec<ObjectId>,
}

impl Board {
    fn new() -> Self {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let library = ["Swamp"; 25];
        scenario.with_library_top(AI, &library);
        scenario.with_library_top(OPP, &library);
        Self {
            scenario,
            tokens: Vec::new(),
        }
    }

    fn token(&mut self, name: &str, oracle: &str) {
        let id = self
            .scenario
            .add_artifact_from_oracle(AI, name, oracle)
            .with_subtypes(vec![name])
            .id();
        self.tokens.push(id);
    }

    fn hill_giant(&mut self, player: PlayerId) {
        self.scenario.add_creature(player, "Hill Giant", 3, 3);
    }

    fn grizzly_bears(&mut self) {
        self.scenario.add_creature(AI, "Grizzly Bears", 2, 2);
    }

    fn alpha_myr(&mut self) {
        self.scenario
            .add_creature(AI, "Alpha Myr", 2, 1)
            .as_artifact_creature();
    }

    fn creature(&mut self, name: &str, power: i32, toughness: i32, oracle: &str) -> ObjectId {
        self.scenario
            .add_creature_from_oracle(AI, name, power, toughness, oracle)
            .id()
    }

    fn lands(&mut self, color: ManaColor) {
        for _ in 0..2 {
            self.scenario.add_basic_land(AI, color);
        }
    }

    fn build(self) -> GameState {
        let mut runner = self.scenario.build();
        for id in self.tokens {
            runner.state_mut().objects.get_mut(&id).unwrap().is_token = true;
        }
        runner.state().clone()
    }
}

/// Umbral Collar Zealot beside three bodies and one artifact token.
fn zealot_board(token: Option<(&str, &str)>) -> (GameState, ObjectId) {
    let mut board = Board::new();
    let zealot = board.creature("Umbral Collar Zealot", 3, 2, ZEALOT);
    board.hill_giant(AI);
    board.grizzly_bears();
    board.alpha_myr();
    if let Some((name, oracle)) = token {
        board.token(name, oracle);
    }
    board.hill_giant(OPP);
    board.hill_giant(OPP);
    (board.build(), zealot)
}

/// Activates `outlet` and stops at the prompt that picks what is sacrificed.
fn at_payment(mut state: GameState, outlet: ObjectId) -> GameState {
    let ability_index = state.objects[&outlet]
        .abilities
        .iter()
        .position(|ability| ability.cost.is_some())
        .expect("the outlet has an activated ability");
    apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: outlet,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the outlet can be activated");
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        resume: CostResume::Spell { spell },
        count,
        min_count,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a sacrifice prompt, got {:?}", state.waiting_for);
    };
    assert_eq!(spell.object_id, outlet);
    assert_eq!(spell.activation_ability_index, Some(ability_index));
    assert_eq!(count, min_count);
    state
}

fn names(state: &GameState, action: &GameAction) -> Vec<String> {
    let GameAction::SelectCards { cards } = action else {
        panic!("expected a sacrifice selection, got {action:?}");
    };
    let mut names: Vec<_> = cards
        .iter()
        .map(|id| state.objects[id].name.clone())
        .collect();
    names.sort();
    names
}

fn payment_scores(state: &GameState, config: &AiConfig) -> Vec<(Vec<String>, f64)> {
    score_candidates(state, AI, config)
        .into_iter()
        .map(|(action, score)| (names(state, &action), score))
        .collect()
}

/// Asserts that every offered selection is in `kept` (finite score) or in
/// `refused` (never sampled), and that all of them are offered.
fn assert_payment(
    state: &GameState,
    difficulties: &[AiDifficulty],
    kept: &[&[&str]],
    refused: &[&[&str]],
) {
    for &difficulty in difficulties {
        let scores = payment_scores(state, &create_config(difficulty, Platform::Native));
        for selection in kept.iter().chain(refused) {
            assert!(
                scores.iter().any(|(names, _)| names == selection),
                "{difficulty:?}: {selection:?} is not offered in {scores:?}"
            );
        }
        for (names, score) in &scores {
            let expect_kept = kept.iter().any(|selection| names == selection);
            assert!(
                expect_kept || refused.iter().any(|selection| names == selection),
                "{difficulty:?}: unexpected selection {names:?}"
            );
            if expect_kept {
                assert!(
                    score.is_finite(),
                    "{difficulty:?}: {names:?} must stay selectable: {scores:?}"
                );
            } else {
                assert_eq!(
                    *score,
                    f64::NEG_INFINITY,
                    "{difficulty:?}: {names:?} must never be sampled: {scores:?}"
                );
            }
        }
    }
}

/// `SelfCostValuePolicy`'s verdict for each offered selection.
fn payment_verdicts(state: &GameState) -> Vec<(Vec<String>, PolicyVerdict)> {
    let config = create_config(AiDifficulty::Medium, Platform::Native);
    let context = AiContext::empty(&config.weights);
    let decision = build_decision_context(state);
    decision
        .candidates
        .iter()
        .filter(|candidate| matches!(candidate.action, GameAction::SelectCards { .. }))
        .map(|candidate| {
            let verdict = SelfCostValuePolicy.verdict(&PolicyContext {
                state,
                decision: &decision,
                candidate,
                ai_player: AI,
                config: &config,
                context: &context,
                cast_facts: None,
                search_depth: SearchDepth::Root,
            });
            (names(state, &candidate.action), verdict)
        })
        .collect()
}

#[test]
fn ai_feeds_the_token_and_never_a_creature_to_the_zealot() {
    let mut fed_creatures = Vec::new();
    for difficulty in [AiDifficulty::VeryEasy, AiDifficulty::Easy] {
        let config = create_config(difficulty, Platform::Native);
        let mut clues_fed = 0;
        // Each difficulty fed a creature in these games before the payment was judged.
        for seed in 5..=10 {
            let (mut state, zealot) = zealot_board(Some(("Clue", CLUE)));
            let players = HashSet::from([AI, OPP]);
            let configs = HashMap::from([(AI, config.clone()), (OPP, config.clone())]);
            let session = AiSession::arc_from_game(&state);
            let mut rng = SmallRng::seed_from_u64(seed);
            let mut before = state.clone();
            let run = run_ai_actions(&mut state, &players, &configs, &mut rng, &session);
            for step in run.results {
                if let (
                    WaitingFor::PayCost {
                        resume: CostResume::Spell { spell },
                        ..
                    },
                    GameAction::SelectCards { cards },
                ) = (&before.waiting_for, &step.action)
                {
                    for id in cards.iter().filter(|_| spell.object_id == zealot) {
                        let object = &before.objects[id];
                        if object.card_types.core_types.contains(&CoreType::Creature) {
                            fed_creatures.push((difficulty, seed, object.name.clone()));
                        } else if object.name == "Clue" {
                            clues_fed += 1;
                        }
                    }
                }
                before = step.state;
            }
        }
        assert!(
            clues_fed > 0,
            "{difficulty:?}: a Clue must still be worth a surveil"
        );
    }
    assert!(
        fed_creatures.is_empty(),
        "creatures sacrificed for surveil 1: {fed_creatures:?}"
    );
}

#[test]
fn only_the_clue_can_pay_for_a_surveil() {
    let (state, zealot) = zealot_board(Some(("Clue", CLUE)));
    assert_payment(
        &at_payment(state, zealot),
        &ALL_DIFFICULTIES,
        &[&["Clue"]],
        &[&["Alpha Myr"], &["Grizzly Bears"], &["Hill Giant"]],
    );
}

/// The draw is priced only while the AI has priority, which it no longer has at
/// the prompt.
#[test]
fn a_draw_worth_one_clue_does_not_buy_a_body() {
    let mut board = Board::new();
    let baron = board.creature("Baron Bertram Graywater", 3, 4, BARON);
    board.lands(ManaColor::Black);
    board.hill_giant(AI);
    board.grizzly_bears();
    board.token("Clue", CLUE);
    let state = at_payment(board.build(), baron);

    for (names, verdict) in payment_verdicts(&state) {
        if names == ["Clue"] {
            assert!(matches!(verdict, PolicyVerdict::Score { .. }));
            continue;
        }
        let PolicyVerdict::Reject { reason } = &verdict else {
            panic!("{names:?} must be refused, got {verdict:?}");
        };
        assert_eq!(reason.kind, "self_cost_payment_over_payoff");
    }
    assert_payment(
        &state,
        &ALL_DIFFICULTIES,
        &[&["Clue"]],
        &[&["Grizzly Bears"], &["Hill Giant"]],
    );
}

const CLASS_DIFFICULTIES: [AiDifficulty; 2] = [AiDifficulty::Easy, AiDifficulty::Medium];

#[test]
fn atog_eats_the_clue_and_not_the_myr() {
    let mut board = Board::new();
    let atog = board.creature("Atog", 1, 2, ATOG);
    board.token("Clue", CLUE);
    board.alpha_myr();
    assert_payment(
        &at_payment(board.build(), atog),
        &CLASS_DIFFICULTIES,
        &[&["Clue"]],
        &[&["Alpha Myr"]],
    );
}

#[test]
fn sai_judges_the_whole_pair() {
    let mut board = Board::new();
    let sai = board.creature("Sai, Master Thopterist", 1, 4, SAI);
    board.lands(ManaColor::Blue);
    board.token("Clue", CLUE);
    board.token("Clue", CLUE);
    board.alpha_myr();
    assert_payment(
        &at_payment(board.build(), sai),
        &CLASS_DIFFICULTIES,
        &[&["Clue", "Clue"]],
        &[&["Alpha Myr", "Clue"]],
    );
}

#[test]
fn a_dearer_artifact_below_the_real_cost_floor_stays_selectable() {
    let mut board = Board::new();
    let zealot = board.creature("Umbral Collar Zealot", 3, 2, ZEALOT);
    board
        .scenario
        .add_artifact_from_oracle(AI, "Mox Ruby", MOX_RUBY)
        .with_mana_cost(ManaCost::zero());
    board.token("Clue", CLUE);
    board.grizzly_bears();
    assert_payment(
        &at_payment(board.build(), zealot),
        &CLASS_DIFFICULTIES,
        &[&["Mox Ruby"], &["Clue"]],
        &[&["Grizzly Bears"]],
    );
}

/// The AI refuses this activation, so the test makes it. One body must stay
/// selectable or the AI could not answer the prompt.
#[test]
fn the_cheapest_body_can_always_pay() {
    let (state, zealot) = zealot_board(None);
    assert_payment(
        &at_payment(state, zealot),
        &CLASS_DIFFICULTIES,
        &[&["Alpha Myr"]],
        &[&["Grizzly Bears"], &["Hill Giant"]],
    );
}

#[test]
fn an_unpriced_payoff_keeps_every_body_selectable() {
    let mut board = Board::new();
    let feeder = board.creature("Carrion Feeder", 1, 1, CARRION_FEEDER);
    board.grizzly_bears();
    board.hill_giant(AI);
    assert_payment(
        &at_payment(board.build(), feeder),
        &CLASS_DIFFICULTIES,
        &[&["Carrion Feeder"], &["Grizzly Bears"], &["Hill Giant"]],
        &[],
    );
}

/// The dearer artifact finds the better card, so the ability's worth depends on
/// the choice.
#[test]
fn a_payoff_that_reads_the_sacrificed_permanent_keeps_every_choice() {
    let mut board = Board::new();
    let bay = board
        .scenario
        .add_artifact_from_oracle(AI, "Repurposing Bay", REPURPOSING_BAY)
        .id();
    board.lands(ManaColor::Black);
    board.token("Clue", CLUE);
    board
        .scenario
        .add_artifact_from_oracle(AI, "Manalith", MANALITH)
        .with_mana_cost(ManaCost::generic(3));
    let state = at_payment(board.build(), bay);

    assert_payment(&state, &ALL_DIFFICULTIES, &[&["Clue"], &["Manalith"]], &[]);
    for (names, verdict) in payment_verdicts(&state) {
        let PolicyVerdict::Score { delta, reason } = &verdict else {
            panic!("{names:?} must not be refused, got {verdict:?}");
        };
        assert_eq!(
            (*delta, reason.kind),
            (0.0, "self_cost_payoff_reads_fodder")
        );
    }
}

/// Each true row reaches a different part of the predicate: an amount, a
/// condition, a copied object, a mass population and a search filter.
#[test]
fn payoffs_that_read_the_sacrificed_permanent() {
    for (name, oracle, core_type, reads) in [
        (
            "Altar of Dementia",
            ALTAR_OF_DEMENTIA,
            CoreType::Artifact,
            true,
        ),
        (
            "Evereth, Viceroy of Plunder",
            EVERETH,
            CoreType::Creature,
            true,
        ),
        ("Cleaver Skaab", CLEAVER_SKAAB, CoreType::Creature, true),
        (
            "Sanguine Praetor",
            SANGUINE_PRAETOR,
            CoreType::Creature,
            true,
        ),
        ("Repurposing Bay", REPURPOSING_BAY, CoreType::Artifact, true),
        ("Umbral Collar Zealot", ZEALOT, CoreType::Creature, false),
        ("Baron Bertram Graywater", BARON, CoreType::Creature, false),
    ] {
        let mut board = Board::new();
        let id = match core_type {
            CoreType::Creature => board.creature(name, 1, 1, oracle),
            _ => board
                .scenario
                .add_artifact_from_oracle(AI, name, oracle)
                .id(),
        };
        let state = board.build();
        let outlets: Vec<_> = state.objects[&id]
            .abilities
            .iter()
            .filter(|ability| ability.cost.is_some())
            .collect();
        assert_eq!(outlets.len(), 1, "{name}: one activated ability");
        assert_eq!(payoff_reads_cost_paid_object(outlets[0]), reads, "{name}");
    }
}

fn score_of(scores: &[(Vec<String>, f64)], name: &str) -> f64 {
    scores
        .iter()
        .find(|(names, _)| names == &[name])
        .unwrap_or_else(|| panic!("{name} is not offered in {scores:?}"))
        .1
}

/// Submits the AI's own answer to the prompt and resolves what it triggers.
fn assert_chosen_payment_wins(state: &GameState, config: &AiConfig) {
    let action = choose_action(state, AI, config, &mut SmallRng::seed_from_u64(0))
        .expect("the AI answers the prompt");
    let mut won = state.clone();
    apply_as_current(&mut won, action).expect("the payment is legal");
    for _ in 0..8 {
        if !matches!(won.waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        apply_as_current(&mut won, GameAction::PassPriority).expect("priority can pass");
    }
    assert!(
        matches!(won.waiting_for, WaitingFor::GameOver { winner: Some(AI) }),
        "{:?}: the drain must win, got {:?}",
        config.difficulty,
        won.waiting_for
    );
}

/// Either creature's death wins through Zulaport Cutthroat, which also sees its
/// own, though the Treasure is the cheaper payment for the surveil itself.
#[test]
fn a_death_payoff_keeps_the_winning_creatures_selectable() {
    let mut board = Board::new();
    let zealot = board.creature("Umbral Collar Zealot", 3, 2, ZEALOT);
    let cutthroat = board.creature("Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT);
    let bears = board.scenario.add_creature(AI, "Grizzly Bears", 2, 2).id();
    board.token("Treasure", TREASURE);
    board.scenario.with_life(OPP, 1);
    let mut state = board.build();
    // The session learns the payoff the way a game does, from the AI's deck.
    let deck = [zealot, cutthroat, bears].map(|id| {
        let object = &state.objects[&id];
        DeckEntry {
            card: CardFace {
                name: object.name.clone(),
                card_type: object.card_types.clone(),
                abilities: object.base_abilities.to_vec(),
                triggers: object.base_trigger_definitions.to_vec(),
                ..Default::default()
            },
            count: 4,
        }
    });
    state.deck_pools.push(PlayerDeckPool {
        player: AI,
        current_main: Arc::new(deck.to_vec()),
        ..Default::default()
    });
    assert_eq!(
        AiSession::from_game(&state).features[&AI]
            .aristocrats
            .death_trigger_names,
        ["Zulaport Cutthroat"]
    );
    let state = at_payment(state, zealot);

    for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
        let config = create_config(difficulty, Platform::Native).into_measurement(42);
        let scores = payment_scores(&state, &config);
        let score_of = |name| score_of(&scores, name);
        for creature in ["Grizzly Bears", "Zulaport Cutthroat"] {
            assert!(
                score_of(creature).is_finite() && score_of(creature) > score_of("Treasure"),
                "{difficulty:?}: {creature} must beat the Treasure: {scores:?}"
            );
        }
        assert_chosen_payment_wins(&state, &config);
    }
}

/// Kokusho's own death wins the game. The Bears' death does nothing, so they
/// stay refused beside the Treasure.
#[test]
fn a_creature_whose_own_death_wins_can_pay() {
    let mut board = Board::new();
    let zealot = board.creature("Umbral Collar Zealot", 3, 2, ZEALOT);
    board.creature("Kokusho, the Evening Star", 5, 5, KOKUSHO);
    board.grizzly_bears();
    board.token("Treasure", TREASURE);
    board.scenario.with_life(OPP, 5);
    let state = at_payment(board.build(), zealot);

    for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
        let config = create_config(difficulty, Platform::Native).into_measurement(42);
        let scores = payment_scores(&state, &config);
        let kokusho = score_of(&scores, "Kokusho, the Evening Star");
        assert!(
            kokusho.is_finite() && kokusho > score_of(&scores, "Treasure"),
            "{difficulty:?}: Kokusho must be the best payment: {scores:?}"
        );
        assert_eq!(
            score_of(&scores, "Grizzly Bears"),
            f64::NEG_INFINITY,
            "{difficulty:?}: {scores:?}"
        );
        assert_chosen_payment_wins(&state, &config);
    }
}

/// The deck census is empty here, so each creature is spared only by a trigger
/// that its sacrifice fires and the Treasure's would not.
#[test]
fn a_trigger_the_treasure_would_not_fire_spares_the_creature() {
    for (name, subtype, oracle, spared) in [
        (
            "Kokusho, the Evening Star",
            "Dragon",
            KOKUSHO,
            &["Kokusho, the Evening Star"][..],
        ),
        ("Butcher Ghoul", "Zombie", BUTCHER_GHOUL, &["Butcher Ghoul"]),
        (
            "Daemogoth Woe-Eater",
            "Demon",
            DAEMOGOTH_WOE_EATER,
            &["Daemogoth Woe-Eater"],
        ),
        (
            "Vela the Night-Clad",
            "Human",
            VELA,
            &["Grizzly Bears", "Hill Giant", "Vela the Night-Clad"],
        ),
        (
            "Syr Konrad, the Grim",
            "Human",
            SYR_KONRAD,
            &["Grizzly Bears", "Hill Giant"],
        ),
        ("Vengeful Dead", "Zombie", VENGEFUL_DEAD, &["Vengeful Dead"]),
        ("Mayhem Devil", "Devil", MAYHEM_DEVIL, &[]),
        ("Skullclamp", "Equipment", SKULLCLAMP, &["Grizzly Bears"]),
    ] {
        let mut board = Board::new();
        let zealot = board.creature("Umbral Collar Zealot", 3, 2, ZEALOT);
        let bears = board.scenario.add_creature(AI, "Grizzly Bears", 2, 2).id();
        board.hill_giant(AI);
        board.token("Treasure", TREASURE);
        let state = if name == "Skullclamp" {
            let clamp = board
                .scenario
                .add_artifact_from_oracle(AI, name, oracle)
                .with_subtypes(vec![subtype])
                .id();
            let mut state = board.build();
            attach_to(&mut state, clamp, bears);
            state
        } else {
            board
                .scenario
                .add_creature_from_oracle(AI, name, 3, 3, oracle)
                .with_subtypes(vec![subtype]);
            board.build()
        };

        let mut kept = Vec::new();
        for (names, verdict) in payment_verdicts(&at_payment(state, zealot)) {
            match &verdict {
                PolicyVerdict::Score { reason, .. }
                    if reason.kind == "self_cost_payment_fires_trigger" =>
                {
                    kept.extend(names);
                }
                PolicyVerdict::Score { .. } => {
                    assert!(
                        names == ["Treasure"] || names == ["Skullclamp"],
                        "{name}: {names:?}"
                    );
                }
                PolicyVerdict::Reject { .. } => {}
            }
        }
        kept.sort();
        assert_eq!(kept, spared, "{name}");
    }
}
