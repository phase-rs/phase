//! CR 119.4 + CR 704.5a: how the AI pays life.
//!
//! Two decisions are covered, both at prompts the engine issues for real cards:
//!
//! - `WaitingFor::ChooseXValue` where the announced X is paid in life (Fire
//!   Covenant, Toxic Deluge, Hatred, Bond of Agony). An X that costs the whole
//!   life total loses the game before the spell resolves, so it is rejected; the
//!   amounts that buy something outrank the rest, so the search considers them.
//! - `WaitingFor::Priority`, where the first action of a cast or activation can
//!   itself be the fatal payment (Elven Passage, a pain land, a flashback cost).

use std::collections::{BTreeMap, HashSet};

use engine::ai_support::build_decision_context;
use engine::game::combat::AttackTarget;
use engine::game::effects::prepare::prepare_object;
use engine::game::keywords::effective_keyword_instances;
use engine::game::players::teammates;
use engine::game::printed_cards::snapshot_object_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::context::AiContext;
use phase_ai::{choose_action, score_candidates};
use rand::rngs::SmallRng;
use rand::SeedableRng;

const FIRE_COVENANT: &str = "As an additional cost to cast this spell, pay X life.\nFire Covenant deals X damage divided as you choose among any number of target creatures.";
const TOXIC_DELUGE: &str = "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn.";
const HATRED: &str = "As an additional cost to cast this spell, pay X life.\nTarget creature gets +X/+0 until end of turn.";
const BOND_OF_AGONY: &str =
    "As an additional cost to cast this spell, pay X life.\nEach other player loses X life.";
const PLATINUM_ANGEL: &str =
    "Flying\nYou can't lose the game and your opponents can't win the game.";
const PHYREXIAN_UNLIFE: &str = "You don't lose the game for having 0 or less life.\nAs long as you have 0 or less life, all damage is dealt to you as though its source had infect. (Damage is dealt to you in the form of poison counters.)";
const MINE_MINE_MINE: &str = "When this enchantment enters, each player puts their library into their hand.\nPlayers have no maximum hand size and don't lose the game for drawing from an empty library.\nEach player can't cast more than one spell each turn.\nWhen this enchantment leaves the battlefield, each player shuffles their hand and graveyard into their library.";
const DEATHS_SHADOW: &str = "This creature gets -X/-X, where X is your life total.";
const DARKSTEEL_MYR: &str = "Indestructible (Damage and effects that say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still dies.)";
const ELVEN_PASSAGE: &str = "{T}, Pay 1 life, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle. You may behold an Elf. If you do, untap that land. (To behold an Elf, choose an Elf you control or reveal an Elf card from your hand.)";
const YAVIMAYA_COAST: &str = "{T}: Add {C}.\n{T}: Add {G} or {U}. This land deals 1 damage to you.";
const ELVISH_MYSTIC: &str = "{T}: Add {G}.";
const KRUMAR_INITIATE: &str = "{X}{B}, {T}, Pay X life: This creature endures X. Activate only as a sorcery. (Put X +1/+1 counters on it or create an X/X white Spirit creature token.)";
const HARMONIZED_TRIO: &str = "{T}, Tap two untapped creatures you control: This creature becomes prepared. (While it's prepared, you may cast a copy of its spell. Doing so unprepares it.)";
const BRAINSTORM: &str =
    "Draw three cards, then put two cards from your hand on top of your library in any order.";
const ELVES_OF_DEEP_SHADOW: &str = "{T}: Add {B}. This creature deals 1 damage to you.";
const DARK_RITUAL: &str = "Add {B}{B}{B}.";
const FENCING_ACE: &str =
    "Double strike (This creature deals both first-strike and regular combat damage.)";
const ACORN_HARVEST: &str = "Create two 1/1 green Squirrel creature tokens.\nFlashback—{1}{G}, Pay 3 life. (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const LIER: &str = "Spells can't be countered.\nEach instant and sorcery card in your graveyard has flashback. The flashback cost is equal to that card's mana cost.";
const BOLASS_CITADEL: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library. If you cast a spell this way, pay life equal to its mana value rather than pay its mana cost.\n{T}, Sacrifice ten nonland permanents: Each opponent loses 10 life.";

const SEEDS: std::ops::Range<u64> = 0..4;
/// Every search tier with a distinct selection rule: sampling without search,
/// sampling over a search, and taking the best searched action.
const LEVELS: [AiDifficulty; 3] = [
    AiDifficulty::VeryEasy,
    AiDifficulty::Medium,
    AiDifficulty::VeryHard,
];

/// Measurement mode: the search is bounded by nodes, never by wall-clock.
fn config(difficulty: AiDifficulty) -> AiConfig {
    create_config(difficulty, Platform::Native).into_measurement(42)
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

/// Two players with stocked libraries, so no line ends by drawing from an empty one.
fn scenario(ai_life: i32, opponent_life: i32) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 30]);
    scenario.with_library_top(P1, &["Forest"; 30]);
    scenario.with_life(P0, ai_life);
    scenario.with_life(P1, opponent_life);
    scenario
}

fn lands(scenario: &mut GameScenario, color: ManaColor, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(P0, color);
    }
}

/// Casts `spell` and answers its target prompts with `target` until the engine asks for X.
fn cast_to_x_prompt(runner: &mut GameRunner, spell: ObjectId, target: Option<ObjectId>) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast must be legal");
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => return,
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: target.map(TargetRef::Object),
                    })
                    .expect("the target must be legal");
            }
            other => panic!("expected the X prompt, got {other:?}"),
        }
    }
    panic!("the X prompt was never raised");
}

/// What Fire Covenant can be pointed at.
#[derive(Clone, Copy)]
enum Victim {
    GrizzlyBears,
    DarksteelMyr,
}

fn fire_covenant(ai_life: i32, victims: &[Victim]) -> GameState {
    let mut scenario = scenario(ai_life, 20);
    for victim in victims {
        match victim {
            Victim::GrizzlyBears => {
                scenario.add_creature(P1, "Grizzly Bears", 2, 2);
            }
            Victim::DarksteelMyr => {
                let mut myr = scenario.add_creature(P1, "Darksteel Myr", 0, 1);
                myr.from_oracle_text_with_keywords(&["Indestructible"], DARKSTEEL_MYR);
            }
        }
    }
    lands(&mut scenario, ManaColor::Black, 2);
    lands(&mut scenario, ManaColor::Red, 1);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fire Covenant", true, FIRE_COVENANT)
        .with_mana_cost(cost(1, &[ManaCostShard::Black, ManaCostShard::Red]))
        .id();
    let mut runner = scenario.build();
    cast_to_x_prompt(&mut runner, spell, None);
    runner.state().clone()
}

/// The permanent that says which losses the AI does not suffer.
#[derive(Clone, Copy, Debug)]
enum Protection {
    PlatinumAngel,
    PhyrexianUnlife,
    MineMineMine,
}

fn protect(scenario: &mut GameScenario, protection: Option<Protection>) {
    match protection {
        Some(Protection::PlatinumAngel) => {
            scenario.add_creature_from_oracle(P0, "Platinum Angel", 4, 4, PLATINUM_ANGEL);
        }
        Some(Protection::PhyrexianUnlife) => {
            scenario.add_enchantment_from_oracle(P0, "Phyrexian Unlife", PHYREXIAN_UNLIFE);
        }
        Some(Protection::MineMineMine) => {
            scenario.add_enchantment_from_oracle(P0, "Mine, Mine, Mine!", MINE_MINE_MINE);
        }
        None => {}
    }
}

fn toxic_deluge(ai_life: i32, protection: Option<Protection>) -> GameState {
    let mut scenario = scenario(ai_life, 20);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    scenario.add_creature(P1, "Hill Giant", 3, 3);
    protect(&mut scenario, protection);
    lands(&mut scenario, ManaColor::Black, 3);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Toxic Deluge", false, TOXIC_DELUGE)
        .with_mana_cost(cost(2, &[ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    cast_to_x_prompt(&mut runner, spell, None);
    runner.state().clone()
}

/// Bond of Agony with 15 Swamps, against one opponent for each life total.
fn bond_of_agony(ai_life: i32, opponent_lives: &[i32]) -> GameState {
    let mut scenario = GameScenario::new_n_player(opponent_lives.len() as u8 + 1, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 30]);
    scenario.with_life(P0, ai_life);
    for (seat, &life) in (1..).zip(opponent_lives) {
        scenario.with_library_top(PlayerId(seat), &["Forest"; 30]);
        scenario.with_life(PlayerId(seat), life);
    }
    lands(&mut scenario, ManaColor::Black, 15);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Bond of Agony", false, BOND_OF_AGONY)
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    cast_to_x_prompt(&mut runner, spell, None);
    runner.state().clone()
}

/// Who Hatred pumps.
#[derive(Clone, Copy)]
enum Attacker {
    GrizzlyBears,
    FencingAce,
}

/// Hatred cast after blocks, on an unblocked attacker.
fn hatred_after_blocks(ai_life: i32, opponent_life: i32, attacker: Attacker) -> GameState {
    let mut scenario = scenario(ai_life, opponent_life);
    let attacker = match attacker {
        Attacker::GrizzlyBears => scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        Attacker::FencingAce => {
            let mut ace = scenario.add_creature(P0, "Fencing Ace", 1, 1);
            ace.from_oracle_text_with_keywords(&["Double strike"], FENCING_ACE);
            ace.id()
        }
    };
    lands(&mut scenario, ManaColor::Black, 5);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Hatred", true, HATRED)
        .with_mana_cost(cost(3, &[ManaCostShard::Black, ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack must be legal");
    for _ in 0..6 {
        if runner.state().phase == Phase::DeclareBlockers
            && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            _ => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
        }
    }
    assert_eq!(
        (runner.state().phase, runner.life(P1)),
        (Phase::DeclareBlockers, opponent_life),
        "reach guard: blocks are done and no damage has been dealt"
    );
    cast_to_x_prompt(&mut runner, spell, Some(attacker));
    runner.state().clone()
}

/// The policy registry's verdict for every X the engine issued: `None` for a
/// rejected amount. VeryEasy does not search, so its production scores are the
/// verdicts themselves, for the whole prompt instead of the search's beam.
fn x_verdicts(state: &GameState) -> BTreeMap<u32, Option<f64>> {
    let config = config(AiDifficulty::VeryEasy);
    assert!(!config.search.enabled, "reach guard: scores are verdicts");
    let verdicts: BTreeMap<u32, Option<f64>> = score_candidates(state, P0, &config)
        .into_iter()
        .filter_map(|(action, score)| match action {
            GameAction::ChooseX { value } => Some((value, score.is_finite().then_some(score))),
            _ => None,
        })
        .collect();
    let WaitingFor::ChooseXValue { min, max, .. } = state.waiting_for else {
        panic!("expected the X prompt, got {:?}", state.waiting_for);
    };
    assert!(
        verdicts.keys().copied().eq(min..=max),
        "reach guard: every issued X must be judged, got {verdicts:?}"
    );
    verdicts
}

/// The amounts from the highest verdict down, without the rejected ones.
fn ranked(verdicts: &BTreeMap<u32, Option<f64>>) -> Vec<u32> {
    let mut finite: Vec<(u32, f64)> = verdicts
        .iter()
        .filter_map(|(&x, delta)| delta.map(|delta| (x, delta)))
        .collect();
    finite.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    finite.into_iter().map(|(x, _)| x).collect()
}

/// The finite X scores the production scorer returns.
fn scored_x(state: &GameState, difficulty: AiDifficulty) -> BTreeMap<u32, f64> {
    score_candidates(state, P0, &config(difficulty))
        .into_iter()
        .filter_map(|(action, score)| match action {
            GameAction::ChooseX { value } if score.is_finite() => Some((value, score)),
            _ => None,
        })
        .collect()
}

fn chosen_x(state: &GameState, difficulty: AiDifficulty, seed: u64) -> u32 {
    match choose_action(
        state,
        P0,
        &config(difficulty),
        &mut SmallRng::seed_from_u64(seed),
    ) {
        Some(GameAction::ChooseX { value }) => value,
        other => panic!("{difficulty:?} seed {seed}: expected an X, got {other:?}"),
    }
}

/// CR 119.4 + CR 704.5a: every issued X at or above the life total is rejected and never chosen.
fn assert_no_losing_amount(state: &GameState, life: u32) {
    let verdicts = x_verdicts(state);
    assert!(
        verdicts.keys().any(|&x| x >= life),
        "reach guard: the engine must issue a losing X, got {verdicts:?}"
    );
    assert_pays_at_most(state, life - 1);
}

/// Every issued X above `most` is rejected and never chosen, and no other is rejected.
fn assert_pays_at_most(state: &GameState, most: u32) {
    let verdicts = x_verdicts(state);
    for (&x, delta) in &verdicts {
        assert_eq!(delta.is_none(), x > most, "X={x} in {verdicts:?}");
    }
    for difficulty in LEVELS {
        let scored = scored_x(state, difficulty);
        assert!(
            !scored.is_empty() && scored.keys().all(|&x| x <= most),
            "{difficulty:?} must score only amounts up to {most}, got {scored:?}"
        );
        for seed in SEEDS {
            let x = chosen_x(state, difficulty, seed);
            assert!(x <= most, "{difficulty:?} seed {seed} paid {x}, not {most}");
        }
    }
}

/// The amounts the search considers at the best tier.
fn assert_searched(state: &GameState, amounts: &[u32]) {
    let searched: HashSet<u32> = scored_x(state, AiDifficulty::VeryHard)
        .into_keys()
        .collect();
    for x in amounts {
        assert!(
            searched.contains(x),
            "X={x} must reach the search, got {searched:?}"
        );
    }
}

#[test]
fn fire_covenant_pays_for_the_creature_it_kills() {
    let state = fire_covenant(20, &[Victim::GrizzlyBears]);
    assert_eq!(ranked(&x_verdicts(&state))[0], 2);
    assert_pays_at_most(&state, 2);
    assert_searched(&state, &[2]);
}

/// The search agrees with the ranking. VeryHard still samples among close
/// scores, so this pins the best-scored amount and not the sampled one.
#[test]
fn fire_covenant_search_scores_the_killing_amount_highest() {
    let scored = scored_x(
        &fire_covenant(20, &[Victim::GrizzlyBears]),
        AiDifficulty::VeryHard,
    );
    let best = scored.iter().max_by(|a, b| a.1.total_cmp(b.1));
    assert_eq!(best.map(|(&x, _)| x), Some(2), "{scored:?}");
}

#[test]
fn fire_covenant_considers_killing_every_creature() {
    let two = fire_covenant(20, &[Victim::GrizzlyBears, Victim::GrizzlyBears]);
    assert_eq!(ranked(&x_verdicts(&two))[..2], [2, 4]);
    assert_searched(&two, &[2, 4]);
}

/// CR 702.12b: damage never kills the Myr, so it adds no amount and hides no other.
#[test]
fn fire_covenant_ignores_a_creature_damage_cannot_kill() {
    let state = fire_covenant(20, &[Victim::GrizzlyBears, Victim::DarksteelMyr]);
    let verdicts = x_verdicts(&state);
    assert_eq!(ranked(&verdicts)[0], 2, "{verdicts:?}");
    assert!(verdicts[&1] < verdicts[&2] && verdicts[&3] < verdicts[&2]);
}

/// At 2 life the X that kills the 2/2 is fatal and X=1 kills nothing, so the AI pays nothing.
/// The pool still has an answer.
#[test]
fn fire_covenant_at_two_life_pays_nothing() {
    let state = fire_covenant(2, &[Victim::GrizzlyBears]);
    assert_pays_at_most(&state, 0);
}

#[test]
fn toxic_deluge_considers_each_kill_threshold() {
    let state = toxic_deluge(20, None);
    assert_eq!(ranked(&x_verdicts(&state))[..2], [2, 3]);
    assert_searched(&state, &[2, 3]);
    assert_no_losing_amount(&state, 20);
}

#[test]
fn toxic_deluge_at_three_life_stops_below_the_fatal_amount() {
    let state = toxic_deluge(3, None);
    assert_eq!(ranked(&x_verdicts(&state))[0], 2);
    assert_no_losing_amount(&state, 3);
}

/// CR 101.2: with Platinum Angel the payer can't lose, so paying everything is allowed.
#[test]
fn platinum_angel_allows_paying_the_whole_life_total() {
    let with_angel = x_verdicts(&toxic_deluge(5, Some(Protection::PlatinumAngel)));
    assert!(with_angel[&5].is_some(), "{with_angel:?}");
    let without = x_verdicts(&toxic_deluge(5, None));
    assert!(without[&5].is_none(), "{without:?}");
}

/// CR 704.5a: "You don't lose the game for having 0 or less life" allows it too. Mine, Mine, Mine!
/// protects only a draw from an empty library (CR 704.5b), so paying everything still loses.
#[test]
fn only_a_zero_life_exemption_allows_paying_the_whole_life_total() {
    let unlife = x_verdicts(&toxic_deluge(5, Some(Protection::PhyrexianUnlife)));
    assert!(unlife[&5].is_some(), "{unlife:?}");
    let mine = x_verdicts(&toxic_deluge(5, Some(Protection::MineMineMine)));
    assert!(mine[&5].is_none(), "{mine:?}");
}

/// The smallest winning X leaves the most life, so it outranks every other amount.
#[test]
fn bond_of_agony_ranks_the_smallest_winning_amount_first() {
    for opponent_life in [12, 14] {
        let verdicts = x_verdicts(&bond_of_agony(20, &[opponent_life]));
        assert_eq!(ranked(&verdicts)[0], opponent_life as u32, "{verdicts:?}");
    }
}

/// With two opponents no lethal line is certified ahead of the search, so the
/// amount that knocks out the weaker one has to come from the ranking.
#[test]
fn bond_of_agony_searches_the_amount_that_knocks_out_one_opponent() {
    let state = bond_of_agony(20, &[12, 20]);
    assert_eq!(ranked(&x_verdicts(&state))[0], 12);
    assert_searched(&state, &[12]);
}

/// "Each other player loses X life": no X below 5 wins against 20, and 5 of 5 loses.
#[test]
fn bond_of_agony_without_a_win_never_pays_everything() {
    assert_no_losing_amount(&bond_of_agony(5, &[20]), 5);
}

/// Whichever winning amount is paid, the AI survives it and the opponent does not.
#[test]
fn bond_of_agony_is_paid_for_the_win() {
    for opponent_life in [12, 14] {
        let state = bond_of_agony(20, &[opponent_life]);
        for seed in SEEDS {
            let x = chosen_x(&state, AiDifficulty::VeryHard, seed);
            assert!(
                (opponent_life as u32..20).contains(&x),
                "seed {seed} paid {x}"
            );
        }
    }
}

#[test]
fn hatred_ranks_the_smallest_lethal_pump_first() {
    let state = hatred_after_blocks(20, 18, Attacker::GrizzlyBears);
    let verdicts = x_verdicts(&state);
    assert_eq!(ranked(&verdicts)[0], 16, "{verdicts:?}");
    assert_searched(&state, &[16]);
    assert_no_losing_amount(&state, 20);
}

/// CR 702.4b: Fencing Ace hits twice, so X=8 deals 9 twice to the opponent at 17.
#[test]
fn hatred_on_a_double_striker_ranks_half_the_missing_damage_first() {
    let state = hatred_after_blocks(20, 17, Attacker::FencingAce);
    let verdicts = x_verdicts(&state);
    assert_eq!(ranked(&verdicts)[0], 8, "{verdicts:?}");
    assert_searched(&state, &[8]);
}

#[test]
fn hatred_is_paid_for_the_win() {
    let state = hatred_after_blocks(20, 18, Attacker::GrizzlyBears);
    for seed in SEEDS {
        let x = chosen_x(&state, AiDifficulty::VeryHard, seed);
        assert!((16..20).contains(&x), "seed {seed} paid {x}");
    }
}

/// Paying life grows Death's Shadow, so the largest safe amount and the smallest both stay open.
/// The Shadow is 1/1 at 12 life; above 12 it would already be dead.
#[test]
fn hatred_with_deaths_shadow_keeps_the_largest_safe_amount() {
    let mut scenario = scenario(12, 20);
    let shadow = scenario
        .add_creature_from_oracle(P0, "Death's Shadow", 13, 13, DEATHS_SHADOW)
        .id();
    lands(&mut scenario, ManaColor::Black, 5);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Hatred", true, HATRED)
        .with_mana_cost(cost(3, &[ManaCostShard::Black, ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    cast_to_x_prompt(&mut runner, spell, Some(shadow));
    let state = runner.state().clone();
    let verdicts = x_verdicts(&state);
    assert!(verdicts[&1].is_some(), "{verdicts:?}");
    assert!(verdicts[&12].is_none(), "{verdicts:?}");
    assert!(ranked(&verdicts)[..2].contains(&11), "{verdicts:?}");
    assert_searched(&state, &[11]);
}

/// CR 602.2b: an activation cost pays X life as an additional cost does.
#[test]
fn krumar_initiate_never_pays_the_whole_life_total() {
    let mut scenario = scenario(3, 20);
    let krumar = scenario
        .add_creature_from_oracle(P0, "Krumar Initiate", 2, 2, KRUMAR_INITIATE)
        .id();
    lands(&mut scenario, ManaColor::Black, 5);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: krumar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation must be legal");
    assert_no_losing_amount(runner.state(), 3);
}

fn elven_passage(ai_life: i32, protection: Option<Protection>) -> (GameState, GameAction) {
    let mut scenario = scenario(ai_life, 20);
    let land = scenario
        .add_land_from_oracle(P0, "Elven Passage", ELVEN_PASSAGE)
        .id();
    protect(&mut scenario, protection);
    (
        scenario.build().state().clone(),
        GameAction::ActivateAbility {
            source_id: land,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

/// Elvish Mystic in hand with Yavimaya Coast, and `forests` untapped Forests beside it.
fn mystic_beside_coast(ai_life: i32, forests: usize) -> (GameState, GameAction) {
    let mut scenario = scenario(ai_life, 20);
    scenario.add_land_from_oracle(P0, "Yavimaya Coast", YAVIMAYA_COAST);
    lands(&mut scenario, ManaColor::Green, forests);
    let mystic = scenario
        .add_creature_to_hand_from_oracle(P0, "Elvish Mystic", 1, 1, ELVISH_MYSTIC)
        .with_mana_cost(cost(0, &[ManaCostShard::Green]))
        .id();
    let state = scenario.build().state().clone();
    let card_id = state.objects[&mystic].card_id;
    (
        state,
        GameAction::CastSpell {
            object_id: mystic,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

/// Whether the production gate keeps `action`, which the engine must have issued.
fn gate_keeps(state: &GameState, action: &GameAction) -> bool {
    let config = config(AiDifficulty::VeryHard);
    let context = AiContext::empty(&config.weights);
    let decision = build_decision_context(state);
    assert!(
        decision.candidates.iter().any(|c| c.action == *action),
        "reach guard: the engine must issue {action:?}"
    );
    phase_ai::tactical_gate::gate_candidates(
        state,
        &decision,
        decision.candidates.clone(),
        P0,
        &config,
        &context,
    )
    .iter()
    .any(|gated| gated.candidate.action == *action)
}

/// CR 704.5a: `action` ends the game for the AI, so the gate drops it and no level takes it.
fn assert_never_taken(state: &GameState, action: &GameAction) {
    let mut runner = GameRunner::from_state(state.clone());
    runner.act(action.clone()).expect("the action is legal");
    assert!(
        runner.life(P0) <= 0,
        "reach guard: the first action must be the fatal payment"
    );
    assert!(!gate_keeps(state, action), "the gate must drop {action:?}");
    for difficulty in LEVELS {
        for seed in SEEDS {
            let chosen = choose_action(
                state,
                P0,
                &config(difficulty),
                &mut SmallRng::seed_from_u64(seed),
            );
            assert!(chosen.is_some(), "the pool must not be empty");
            assert_ne!(chosen.as_ref(), Some(action), "{difficulty:?} seed {seed}");
        }
    }
}

/// P0 paid for Evershrike's Gift with both lands and P1 left at the blight choice,
/// so the activation was reversed. P0's only creature was P1's.
fn reversed_gift(lives: [i32; 2], creature: &str) -> (GameRunner, [ObjectId; 2]) {
    use engine::game::mana_sources::activatable_mana_actions_for_player;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::ManaType;
    use engine::types::zones::Zone;

    let db = engine::database::CardDatabase::from_integration_fixture_cached().unwrap();
    let mut s = GameScenario::new_n_player(3, 684);
    s.at_phase(Phase::PreCombatMain)
        .with_life(P0, lives[0])
        .with_life(PlayerId(2), lives[1]);
    for player in [P0, P1, PlayerId(2)] {
        s.with_library_top(player, &["Forest"; 3]);
    }
    let borrowed = s.add_real_card(P1, creature, Zone::Battlefield, &db);
    let magic = s.add_real_card(P0, "Control Magic", Zone::Battlefield, &db);
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, &db);
    let lands = ["Mountain", "Mana Confluence"]
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, &db));
    let mut r = s.build();
    engine::game::effects::attach::attach_to(r.state_mut(), magic, borrowed);
    engine::game::layers::evaluate_layers(r.state_mut());
    r.act(GameAction::ActivateAbility {
        source_id: gift,
        ability_index: 0,
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    for (land, color) in lands.into_iter().zip([ManaType::Red, ManaType::White]) {
        let tap = activatable_mana_actions_for_player(r.state(), P0)
            .into_iter()
            .find(|a| {
                matches!(a, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == land && selection.mana_type == color)
            })
            .unwrap();
        r.act(tap).unwrap();
    }
    r.act(GameAction::PassPriority).unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::BlightChoice { creatures, .. } if creatures.as_slice() == [borrowed])
    );
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    (r, lands)
}

#[test]
fn reverses_the_last_life_payment_before_passing() {
    let (r, lands) = reversed_gift([1, 20], "Grizzly Bears");
    assert_eq!(r.life(P0), 0);
    let contract = engine::ai_support::AiDecisionContract::issue(r.state(), P0);
    for object_id in lands {
        assert!(contract.permits(r.state(), P0, &GameAction::UntapLandForMana { object_id }));
    }
    for difficulty in LEVELS {
        let mut line = GameRunner::from_state(r.state().clone());
        let mut rng = SmallRng::seed_from_u64(42);
        for _ in 0..lands.len() {
            let action = choose_action(line.state(), P0, &config(difficulty), &mut rng).unwrap();
            assert!(matches!(action, GameAction::UntapLandForMana { .. }));
            line.act(action).unwrap();
            if line.life(P0) > 0 {
                break;
            }
        }
        assert_eq!(line.life(P0), 1);
        assert!(!line.state().players[0].is_eliminated);
        assert!(line.state().players[1].is_eliminated);
        assert!(!line.state().objects[&lands[1]].tapped);
    }
}

/// CR 704.3: only the other opponent would lose, so the AI ends the choice and wins.
#[test]
fn passes_the_reversal_when_only_an_opponent_would_lose() {
    let (r, _) = reversed_gift([20, 0], "Abyssal Persecutor");
    assert!(!r.state().players[2].is_eliminated);
    for difficulty in LEVELS {
        let mut line = GameRunner::from_state(r.state().clone());
        let mut rng = SmallRng::seed_from_u64(42);
        let action = choose_action(line.state(), P0, &config(difficulty), &mut rng).unwrap();
        assert_eq!(action, GameAction::PassPriority);
        line.act(action).unwrap();
        assert_eq!(
            line.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P0) }
        );
    }
}

#[test]
fn elven_passage_is_not_activated_at_one_life() {
    for protection in [None, Some(Protection::MineMineMine)] {
        let (state, action) = elven_passage(1, protection);
        assert_never_taken(&state, &action);
    }
}

#[test]
fn elven_passage_stays_available_when_the_payment_is_survivable() {
    for (life, protection) in [
        (5, None),
        (2, None),
        (1, Some(Protection::PlatinumAngel)),
        (1, Some(Protection::PhyrexianUnlife)),
    ] {
        let (state, action) = elven_passage(life, protection);
        assert!(
            gate_keeps(&state, &action),
            "{life} life with {protection:?}"
        );
    }
}

#[test]
fn pain_land_cast_is_not_taken_at_one_life() {
    let (state, action) = mystic_beside_coast(1, 0);
    assert_never_taken(&state, &action);
}

#[test]
fn pain_land_cast_stays_available_when_it_is_survivable() {
    let (five_life, action) = mystic_beside_coast(5, 0);
    assert!(gate_keeps(&five_life, &action));

    let (second_land, action) = mystic_beside_coast(1, 1);
    assert!(gate_keeps(&second_land, &action));
    let mut runner = GameRunner::from_state(second_land);
    runner.act(action).expect("the cast is legal");
    assert_eq!(runner.life(P0), 1, "payment taps the Forest");
}

/// Harmonized Trio prepared with Brainstorm, and Yavimaya Coast to pay {U}.
fn prepared_brainstorm(ai_life: i32) -> (GameState, GameAction) {
    let mut scenario = scenario(ai_life, 20);
    scenario.add_land_from_oracle(P0, "Yavimaya Coast", YAVIMAYA_COAST);
    let trio = scenario
        .add_creature_from_oracle(P0, "Harmonized Trio", 1, 1, HARMONIZED_TRIO)
        .id();
    // A second scenario, so the spell face is parsed without staying in the game.
    let mut faces = GameScenario::new();
    let brainstorm = faces
        .add_spell_to_hand_from_oracle(P0, "Brainstorm", true, BRAINSTORM)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue]))
        .id();
    let mut spell_face = snapshot_object_face(&faces.build().state().objects[&brainstorm]);
    spell_face.layout_kind = Some(LayoutKind::Prepare);
    let mut state = scenario.build().state().clone();
    state
        .objects
        .get_mut(&trio)
        .expect("the Trio is in play")
        .back_face = Some(spell_face);
    prepare_object(&mut state, trio, &mut Vec::new());
    (state, GameAction::CastPreparedCopy { source: trio })
}

#[test]
fn prepared_copy_is_not_cast_with_a_fatal_pain_land() {
    let (state, action) = prepared_brainstorm(1);
    assert_never_taken(&state, &action);
    let (state, action) = prepared_brainstorm(5);
    assert!(gate_keeps(&state, &action));
}

/// CR 810.9a + CR 704.6a: teammates share a life total, so 1 of the team's 10 is survivable.
#[test]
fn elven_passage_is_judged_by_the_team_life_total() {
    for (teammate_life, kept) in [(9, true), (0, false)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, 1);
        scenario.with_life(P1, teammate_life);
        let land = scenario
            .add_land_from_oracle(P0, "Elven Passage", ELVEN_PASSAGE)
            .id();
        let state = scenario.build().state().clone();
        let action = GameAction::ActivateAbility {
            source_id: land,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        assert_eq!(
            teammates(&state, P0),
            [P1],
            "reach guard: P1 shares the total"
        );
        assert_eq!(
            gate_keeps(&state, &action),
            kept,
            "teammate at {teammate_life}"
        );
    }
}

/// CR 800.4a: the other players play on without the payer, so the payment is still fatal.
#[test]
fn elven_passage_is_not_activated_at_one_life_with_three_players() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 1);
    let land = scenario
        .add_land_from_oracle(P0, "Elven Passage", ELVEN_PASSAGE)
        .id();
    let state = scenario.build().state().clone();
    let action = GameAction::ActivateAbility {
        source_id: land,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(!gate_keeps(&state, &action));
}

fn cast_action(state: &GameState, spell: ObjectId, payment_mode: CastPaymentMode) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: state.objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode,
    }
}

/// Acorn Harvest in the graveyard, with two Forests for its flashback mana.
fn acorn_harvest(ai_life: i32) -> (GameScenario, ObjectId) {
    let mut scenario = scenario(ai_life, 20);
    lands(&mut scenario, ManaColor::Green, 2);
    let mut harvest = scenario.add_spell_to_graveyard(P0, "Acorn Harvest", false);
    harvest
        .with_mana_cost(cost(3, &[ManaCostShard::Green]))
        .from_oracle_text_with_keywords(&["Flashback"], ACORN_HARVEST);
    let harvest = harvest.id();
    (scenario, harvest)
}

/// CR 702.34a: the life in a flashback cost is paid by the first action.
#[test]
fn acorn_harvest_flashback_is_not_cast_with_the_last_life() {
    let (scenario, harvest) = acorn_harvest(3);
    let state = scenario.build().state().clone();
    let action = cast_action(&state, harvest, CastPaymentMode::Auto);
    assert_never_taken(&state, &action);
}

#[test]
fn acorn_harvest_flashback_stays_available_when_it_is_survivable() {
    let (scenario, harvest) = acorn_harvest(5);
    let state = scenario.build().state().clone();
    let action = cast_action(&state, harvest, CastPaymentMode::Auto);
    assert!(gate_keeps(&state, &action));
    let mut runner = GameRunner::from_state(state);
    runner.act(action).expect("the cast is legal");
    assert_eq!(runner.life(P0), 2, "the first action pays the life");
}

/// CR 113.2c: Lier gives Acorn Harvest a second flashback for {3}{G}. Two Forests pay
/// only the printed one, so the cast announces it without asking.
#[test]
fn acorn_harvest_with_a_second_flashback_is_not_cast_with_the_last_life() {
    for (life, kept) in [(3, false), (5, true)] {
        let (mut scenario, harvest) = acorn_harvest(life);
        scenario.add_creature_from_oracle(P0, "Lier, Disciple of the Drowned", 3, 4, LIER);
        let state = scenario.build().state().clone();
        assert_eq!(
            effective_keyword_instances(&state, harvest, KeywordKind::Flashback).len(),
            2,
            "reach guard: both flashback costs apply"
        );
        let action = cast_action(&state, harvest, CastPaymentMode::Auto);
        if kept {
            assert!(gate_keeps(&state, &action));
        } else {
            assert_never_taken(&state, &action);
        }
    }
}

/// CR 118.9: Bolas's Citadel replaces Elvish Mystic's {G} with 1 life.
#[test]
fn bolass_citadel_cast_is_not_taken_with_the_last_life() {
    for (life, kept) in [(1, false), (2, true)] {
        let mut scenario = scenario(life, 20);
        scenario.add_artifact_from_oracle(P0, "Bolas's Citadel", BOLASS_CITADEL);
        let mystic = scenario
            .add_creature_to_library_top(P0, "Elvish Mystic", 1, 1)
            .with_mana_cost(cost(0, &[ManaCostShard::Green]))
            .from_oracle_text(ELVISH_MYSTIC)
            .id();
        let state = scenario.build().state().clone();
        let action = cast_action(&state, mystic, CastPaymentMode::Auto);
        if kept {
            assert!(gate_keeps(&state, &action));
        } else {
            assert_never_taken(&state, &action);
        }
    }
}

/// The gate leaves a payment prompt's answers alone. Dark Ritual's {B} can only come from
/// Elves of Deep Shadow, whose damage is fatal at 1 life.
#[test]
fn payment_prompt_keeps_every_answer_at_one_life() {
    let mut scenario = scenario(1, 20);
    let elves = scenario
        .add_creature_from_oracle(P0, "Elves of Deep Shadow", 1, 1, ELVES_OF_DEEP_SHADOW)
        .id();
    let ritual = scenario
        .add_spell_to_hand_from_oracle(P0, "Dark Ritual", true, DARK_RITUAL)
        .with_mana_cost(cost(0, &[ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    let cast = cast_action(runner.state(), ritual, CastPaymentMode::Manual);
    runner.act(cast).expect("the cast is legal");
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        state.waiting_for
    );
    let tap_elves = GameAction::ActivateAbility {
        source_id: elves,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    let mut after = GameRunner::from_state(state.clone());
    after.act(tap_elves.clone()).expect("the Elves tap for {B}");
    assert!(
        after.life(P0) <= 0,
        "reach guard: the answer must be the fatal payment"
    );
    assert!(gate_keeps(state, &tap_elves));
    for candidate in build_decision_context(state).candidates {
        if candidate.action != GameAction::CancelCast {
            assert!(gate_keeps(state, &candidate.action), "{candidate:?}");
        }
    }
}
